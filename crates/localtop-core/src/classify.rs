use crate::model::{
    AgentKind, CollapsedNode, GpuSnapshot, KpiSummary, NodeRole, PortBinding, ProcessState,
    ProtectedSummary, ProtectionReason, RawProcess, ReapConfig, Snapshot, SCHEMA_VERSION,
};
use crate::process;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Normalize an executable name to lowercase basename without trailing `.exe`.
pub(crate) fn normalize_exe_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

fn has_headless_mcp_signature(cmdline_lower: &str) -> bool {
    cmdline_lower.contains("mcp")
        || cmdline_lower.contains("playwright")
        || cmdline_lower.contains("puppeteer")
        || (cmdline_lower.contains("remote-debugging-port")
            && (cmdline_lower.contains("automation") || cmdline_lower.contains("agent")))
}

/// Check whether a process belongs to the immutable exclusion list that must never be reaped.
/// Returns `Some(category_reason)` when protected, `None` when eligible for further classification.
pub fn is_immutable_exclusion(name: &str, cmdline: Option<&str>) -> Option<String> {
    if crate::inference::detect(name, cmdline).is_some() {
        return Some("inference_server".into());
    }
    let norm = normalize_exe_name(name);
    let cmd_lower = cmdline.unwrap_or("").to_ascii_lowercase();

    // Special case: `chrome-headless-shell` may be reaped ONLY when it carries an explicit
    // MCP/playwright/puppeteer/agent signature (dead-ancestor check happens in `build_snapshot`).
    if norm == "chrome-headless-shell" {
        if has_headless_mcp_signature(&cmd_lower) {
            return None;
        }
        return Some("browser".to_string());
    }

    if let Some(kind) = crate::adapters::adapter(name, cmdline) {
        return Some(
            match kind {
                AgentKind::LmStudio => "infra_or_daemon",
                AgentKind::GeminiCli => "agent_session",
                _ => "editor_or_terminal",
            }
            .into(),
        );
    }
    let reason = match norm.as_str() {
        // Core OS / system services
        "svchost" | "services" | "lsass" | "wininit" | "csrss" | "explorer" | "systemd"
        | "launchd" | "init" | "smss" | "winlogon" | "dwm" | "fontdrvhost" | "registry"
        | "system" | "memory compression" => Some("system"),

        // WSL2 VM and host services
        "vmmem" | "vmmemwsl" | "wslservice" | "wslhost" | "wsl" => Some("wsl_vm"),

        // Agent sandbox services (system-level, never user orphans)
        "codex-windows-sandbox-service" | "codex-windows-sandbox" => Some("sandbox_service"),

        // Interactive editors & terminals
        "windsurf" | "cascade" | "code" | "code-insiders" | "wt" | "windowsterminal" | "tmux"
        | "iterm2" | "kitty" | "alacritty" | "wezterm-gui" => Some("editor_or_terminal"),

        // Container runtimes, databases, and local LLM daemons
        "docker"
        | "dockerd"
        | "com.docker.backend"
        | "postgres"
        | "mysqld"
        | "mariadbd"
        | "redis-server"
        | "mongod"
        | "ollama"
        | "ollama_llama_server"
        | "llama-server" => Some("infra_or_daemon"),

        // Interactive browsers (never kill user tabs)
        "chrome" | "google chrome" | "msedge" | "msedgewebview2" | "firefox" | "brave"
        | "safari" | "arc" | "chromium" => Some("browser"),

        _ => None,
    };

    reason.map(str::to_string)
}

fn is_protected_host_ancestor(name: &str) -> bool {
    matches!(
        normalize_exe_name(name).as_str(),
        "windsurf"
            | "cascade"
            | "code"
            | "code-insiders"
            | "wt"
            | "windowsterminal"
            | "tmux"
            | "iterm2"
    )
}

fn is_wrapper_process(proc_info: &RawProcess) -> bool {
    let norm = normalize_exe_name(&proc_info.name);
    if matches!(
        norm.as_str(),
        "cmd" | "npx" | "npm" | "uv" | "uvx" | "sh" | "bash" | "zsh" | "powershell" | "pwsh"
    ) {
        return true;
    }
    if norm == "node" {
        let cmd_lower = proc_info
            .cmdline
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if cmd_lower.contains("npx-cli.js") || cmd_lower.contains("npm-cli.js") {
            return true;
        }
    }
    false
}

fn is_conhost(name: &str) -> bool {
    normalize_exe_name(name) == "conhost"
}

fn is_ollama_runner(proc_info: &RawProcess) -> bool {
    let norm = normalize_exe_name(&proc_info.name);
    if norm == "ollama_llama_server" {
        return true;
    }
    if norm == "ollama" {
        let cmd_lower = proc_info
            .cmdline
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if cmd_lower.contains(" runner") || cmd_lower.contains("runner ") {
            return true;
        }
    }
    false
}

fn is_chatgpt_codex_host(proc_info: &RawProcess) -> bool {
    if normalize_exe_name(&proc_info.name) != "chatgpt" {
        return false;
    }
    let exe_lower = proc_info
        .exe_path
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let cmd_lower = proc_info
        .cmdline
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    exe_lower.contains("openai.codex") || cmd_lower.contains("openai.codex")
}

fn detect_agent(proc_info: &RawProcess) -> AgentKind {
    if let Some(agent) = crate::adapters::identify(proc_info) {
        return agent;
    }
    let norm = normalize_exe_name(&proc_info.name);
    let exe_lower = proc_info
        .exe_path
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let cmd_lower =
        process::launch_prefix(proc_info.cmdline.as_deref().unwrap_or("")).to_ascii_lowercase();

    // Check explicit env markers first.
    for marker in &proc_info.env_markers {
        match marker.as_str() {
            "CLAUDE_CODE_SESSION_ID" | "CLAUDECODE" | "CLAUDE_PROJECT_DIR" => {
                return AgentKind::ClaudeCode;
            }
            "CODEX_SESSION_ID" | "CODEX_THREAD_ID" => return AgentKind::Codex,
            "OPENCODE_SESSION_ID" => return AgentKind::OpenCode,
            _ => {}
        }
    }

    // Claude Code
    if norm == "claude"
        || cmd_lower.contains("@anthropic-ai/claude-code")
        || cmd_lower.contains("claude-code/cli")
        || cmd_lower.contains("claude-code\\cli")
        || exe_lower.contains("claude-code")
    {
        return AgentKind::ClaudeCode;
    }

    // Codex (including ChatGPT.exe packaged in OpenAI.Codex_* and sandbox service)
    if norm == "codex"
        || norm == "codex-computer-use-swift"
        || norm == "codex-windows-sandbox-service"
        || is_chatgpt_codex_host(proc_info)
        || cmd_lower.contains("codex app-server")
        || cmd_lower.contains("codex --oss")
        || cmd_lower.contains("@openai/codex")
        || exe_lower.contains("openai.codex")
    {
        return AgentKind::Codex;
    }

    // Cursor
    if norm == "cursor"
        || norm == "cursor-agent"
        || cmd_lower.contains("cursor-agent")
        || exe_lower.contains("cursor-agent")
        || exe_lower.contains("\\.cursor\\")
        || exe_lower.contains("/.cursor/")
    {
        return AgentKind::Cursor;
    }

    // OpenCode
    if norm == "opencode" || cmd_lower.contains("opencode") || exe_lower.contains("opencode") {
        return AgentKind::OpenCode;
    }

    AgentKind::Unknown
}

fn is_agent_root(proc_info: &RawProcess) -> bool {
    if crate::inference::backend(proc_info).is_some() {
        return true;
    }
    if let Some(agent) = crate::adapters::identify(proc_info) {
        return !matches!(agent, AgentKind::VsCode | AgentKind::Windsurf);
    }
    let norm = normalize_exe_name(&proc_info.name);
    if norm == "codex-windows-sandbox-service" || norm == "codex-windows-sandbox" {
        return false;
    }
    if is_chatgpt_codex_host(proc_info) {
        return true;
    }
    if matches!(
        norm.as_str(),
        "claude" | "codex" | "codex-computer-use-swift" | "cursor" | "cursor-agent" | "opencode"
    ) {
        let cmd_lower = proc_info
            .cmdline
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if cmd_lower.contains("mcp-server") || cmd_lower.contains("mcp server") {
            return false;
        }
        return true;
    }
    if norm == "node" {
        let cmd_lower = proc_info
            .cmdline
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase();
        if cmd_lower.contains("@anthropic-ai/claude-code")
            || cmd_lower.contains("claude-code/cli")
            || cmd_lower.contains("claude-code\\cli")
            || cmd_lower.contains("@openai/codex")
        {
            return true;
        }
    }
    false
}

/// Detect an explicit MCP server or agent-specific worker signature and return a normalized key.
/// Generic `node`, `python`, `vite`, `next`, etc. without an explicit MCP/agent signature return `None`.
pub(crate) fn detect_mcp_signature(proc_info: &RawProcess) -> Option<String> {
    let norm = normalize_exe_name(&proc_info.name);
    let cmd_lower =
        process::launch_prefix(proc_info.cmdline.as_deref().unwrap_or("")).to_ascii_lowercase();

    // Never match excluded non-headless binaries as MCP servers.
    if is_immutable_exclusion(&proc_info.name, proc_info.cmdline.as_deref()).is_some() {
        return None;
    }

    if norm == "chrome-headless-shell" {
        return if has_headless_mcp_signature(&cmd_lower) {
            Some("mcp:chrome-headless".to_string())
        } else {
            None
        };
    }

    // Direct executable matches
    if norm.contains("studiomcp") || norm == "studio-mcp" || norm == "studio_mcp" {
        return Some("mcp:studiomcp".to_string());
    }
    if norm.starts_with("mcp-server-") || norm.starts_with("mcp_server_") {
        return Some(format!(
            "mcp:{}",
            norm.trim_start_matches("mcp-server-")
                .trim_start_matches("mcp_server_")
        ));
    }
    if norm.contains("chrome-devtools-mcp") {
        return Some("mcp:chrome-devtools".to_string());
    }
    if norm.contains("playwright-mcp") {
        return Some("mcp:playwright".to_string());
    }
    if norm.contains("context7-mcp") {
        return Some("mcp:context7".to_string());
    }
    if norm == "fastmcp" || norm == "mcp-proxy" || norm == "mcp_proxy" {
        return Some(format!("mcp:{norm}"));
    }

    // Cmdline package/flag signatures
    let combined = format!("{norm} {cmd_lower}").replace('\\', "/");
    if let Some(sig) = extract_token_after(&combined, "@modelcontextprotocol/server-") {
        return Some(format!("mcp:{sig}"));
    }
    if let Some(sig) = extract_token_after(&combined, "mcp-server-") {
        return Some(format!("mcp:{sig}"));
    }
    if let Some(sig) = extract_token_after(&combined, "mcp_server_") {
        return Some(format!("mcp:{sig}"));
    }
    if combined.contains("chrome-devtools-mcp") {
        return Some("mcp:chrome-devtools".to_string());
    }
    if combined.contains("@playwright/mcp") || combined.contains("playwright-mcp") {
        return Some("mcp:playwright".to_string());
    }
    if combined.contains("@upstash/context7-mcp") || combined.contains("context7-mcp") {
        return Some("mcp:context7".to_string());
    }
    if combined.contains("studiomcp") {
        return Some("mcp:studiomcp".to_string());
    }
    if combined.contains("fastmcp") {
        return Some("mcp:fastmcp".to_string());
    }
    if combined
        .split_ascii_whitespace()
        .any(|arg| arg == "mcp-remote" || arg.ends_with("/mcp-remote/dist/proxy.js"))
    {
        return Some("mcp:remote".into());
    }
    if combined.contains("mcp-proxy") || combined.contains("mcp_proxy") {
        return Some("mcp:proxy".to_string());
    }
    if combined.contains("mcp.bat")
        || combined.contains("mcp.sh")
        || combined.contains("mcp.js")
        || combined.contains("mcp.py")
        || combined.contains("mcp_server.py")
        || combined.contains("mcp-server.js")
    {
        return Some("mcp:script".to_string());
    }

    // Explicit flag `--mcp` or ` mcp ` subcommand
    let tokens: Vec<&str> = cmd_lower.split_ascii_whitespace().collect();
    if tokens
        .iter()
        .any(|t| *t == "--mcp" || *t == "mcp" || *t == "serve-mcp" || *t == "mcp-stdio")
    {
        return Some(format!("mcp:{norm}"));
    }

    None
}

fn extract_token_after(haystack: &str, needle: &str) -> Option<String> {
    let idx = haystack.find(needle)?;
    let rest = &haystack[idx + needle.len()..];
    let end = rest
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .unwrap_or(rest.len());
    let token = &rest[..end];
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn is_valid_parent<'a>(
    child: &RawProcess,
    second_map: &HashMap<u32, &'a RawProcess>,
    systemd_user_pids: &HashSet<u32>,
) -> Option<&'a RawProcess> {
    if child.ppid == 0 || child.ppid == 1 || child.ppid == child.pid {
        return None;
    }
    if systemd_user_pids.contains(&child.ppid) {
        return None;
    }
    let parent = *second_map.get(&child.ppid)?;
    // Recycled PID guard: a real parent cannot have been created AFTER its child.
    if parent.creation_time_raw > 0
        && child.creation_time_raw > 0
        && parent.creation_time_raw > child.creation_time_raw
    {
        return None;
    }
    Some(parent)
}

struct AncestorWalk {
    live_root_pid: Option<u32>,
    live_protected_pid: Option<u32>,
    inherited_agent: AgentKind,
    broken_reason: Option<String>,
}

fn walk_ancestors(
    start: &RawProcess,
    second_map: &HashMap<u32, &RawProcess>,
    root_pids: &HashSet<u32>,
    systemd_user_pids: &HashSet<u32>,
) -> AncestorWalk {
    let mut visited = HashSet::new();
    visited.insert(start.pid);

    let mut cur = start;
    let mut live_root_pid = None;
    let mut live_protected_pid = None;
    let mut inherited_agent = detect_agent(start);
    let broken_reason;

    loop {
        if cur.ppid == 0 {
            broken_reason = Some("parent PID 0 (missing)".to_string());
            break;
        }
        if cur.ppid == 1 {
            broken_reason = Some("reparented to PID 1".to_string());
            break;
        }
        if systemd_user_pids.contains(&cur.ppid) {
            broken_reason = Some(format!("reparented to systemd --user (PID {})", cur.ppid));
            break;
        }
        let Some(&parent) = second_map.get(&cur.ppid) else {
            broken_reason = Some(format!("parent PID {} is dead/missing", cur.ppid));
            break;
        };
        if parent.creation_time_raw > 0
            && cur.creation_time_raw > 0
            && parent.creation_time_raw > cur.creation_time_raw
        {
            broken_reason = Some(format!(
                "parent PID {} recycled (parent newer than child)",
                parent.pid
            ));
            break;
        }
        if !visited.insert(parent.pid) {
            live_protected_pid = Some(parent.pid);
            broken_reason = Some(format!("parent cycle detected at PID {}", parent.pid));
            break;
        }

        if inherited_agent == AgentKind::Unknown {
            let parent_agent = detect_agent(parent);
            if parent_agent != AgentKind::Unknown {
                inherited_agent = parent_agent;
            }
        }

        if root_pids.contains(&parent.pid) {
            // Attach to the nearest live root ancestor for faithful tree nesting.
            // Duplicate detection still resolves the outermost session root via `find_top_session_pid`.
            if live_root_pid.is_none() {
                live_root_pid = Some(parent.pid);
            }
            if live_protected_pid.is_none() {
                live_protected_pid = Some(parent.pid);
            }
        } else if (parent.vm_read_denied
            || parent.creation_time_raw == 0
            || is_protected_host_ancestor(&parent.name))
            && live_protected_pid.is_none()
        {
            live_protected_pid = Some(parent.pid);
        }

        cur = parent;
    }

    AncestorWalk {
        live_root_pid,
        live_protected_pid,
        inherited_agent,
        broken_reason,
    }
}

struct CollapsedWrapperInfo {
    outermost_pid: u32,
    outermost_ppid: u32,
    wrapper_pids: Vec<u32>,
    wrapper_chain: Vec<String>,
    extra_rss: u64,
    extra_swap: u64,
}

fn collapse_wrappers(
    target: &RawProcess,
    second_map: &HashMap<u32, &RawProcess>,
    children_map: &HashMap<u32, Vec<u32>>,
    root_pids: &HashSet<u32>,
    systemd_user_pids: &HashSet<u32>,
    claimed_wrappers: &mut HashSet<u32>,
) -> CollapsedWrapperInfo {
    let mut chain_procs: Vec<&RawProcess> = Vec::new();
    let mut cur = target;
    let mut visited = HashSet::new();
    visited.insert(target.pid);

    while let Some(parent) = is_valid_parent(cur, second_map, systemd_user_pids) {
        if root_pids.contains(&parent.pid)
            || !is_wrapper_process(parent)
            || is_immutable_exclusion(&parent.name, parent.cmdline.as_deref()).is_some()
            || claimed_wrappers.contains(&parent.pid)
            || !visited.insert(parent.pid)
        {
            break;
        }
        chain_procs.push(parent);
        claimed_wrappers.insert(parent.pid);
        cur = parent;
    }

    // Reverse so wrappers are ordered outermost -> innermost.
    chain_procs.reverse();

    let mut wrapper_pids = Vec::new();
    let mut wrapper_chain = Vec::new();
    let mut extra_rss = 0u64;
    let mut extra_swap = 0u64;

    for w in &chain_procs {
        wrapper_pids.push(w.pid);
        wrapper_chain.push(w.name.clone());
        extra_rss = extra_rss.saturating_add(w.rss_bytes);
        extra_swap = extra_swap.saturating_add(w.swap_bytes);

        // Collapse sibling `conhost.exe` children attached to a collapsed `cmd.exe` wrapper.
        if normalize_exe_name(&w.name) == "cmd" {
            if let Some(siblings) = children_map.get(&w.pid) {
                for &sib_pid in siblings {
                    if sib_pid == target.pid || claimed_wrappers.contains(&sib_pid) {
                        continue;
                    }
                    if let Some(&sib) = second_map.get(&sib_pid) {
                        if is_conhost(&sib.name)
                            && is_valid_parent(sib, second_map, systemd_user_pids).is_some()
                        {
                            claimed_wrappers.insert(sib.pid);
                            wrapper_pids.push(sib.pid);
                            wrapper_chain.push(sib.name.clone());
                            extra_rss = extra_rss.saturating_add(sib.rss_bytes);
                            extra_swap = extra_swap.saturating_add(sib.swap_bytes);
                        }
                    }
                }
            }
        }
    }

    wrapper_chain.push(target.name.clone());

    let (outermost_pid, outermost_ppid) = match chain_procs.first() {
        Some(outer) => (outer.pid, outer.ppid),
        None => (target.pid, target.ppid),
    };

    CollapsedWrapperInfo {
        outermost_pid,
        outermost_ppid,
        wrapper_pids,
        wrapper_chain,
        extra_rss,
        extra_swap,
    }
}

fn build_preview(proc_info: &RawProcess) -> String {
    crate::inspect::command(proc_info)
}

fn is_notable_protected(proc_info: &RawProcess) -> Option<ProtectionReason> {
    if crate::inference::backend(proc_info).is_some() {
        return Some(ProtectionReason::ImmutableExclusion(
            "inference_server".into(),
        ));
    }
    if crate::adapters::identify(proc_info).is_some() {
        return Some(ProtectionReason::ImmutableExclusion(
            "protected agent or editor".into(),
        ));
    }
    let norm = normalize_exe_name(&proc_info.name);
    if matches!(
        norm.as_str(),
        "code"
            | "code-insiders"
            | "chrome"
            | "msedge"
            | "firefox"
            | "brave"
            | "docker"
            | "dockerd"
            | "postgres"
            | "mysqld"
            | "redis-server"
            | "ollama"
            | "ollama_llama_server"
            | "llama-server"
            | "vmmem"
            | "vmmemwsl"
            | "codex-windows-sandbox-service"
            | "wt"
            | "windowsterminal"
            | "tmux"
    ) {
        return is_immutable_exclusion(&proc_info.name, proc_info.cmdline.as_deref())
            .map(ProtectionReason::ImmutableExclusion);
    }
    None
}

fn gpu_usage_for_pids(
    pids: &[u32],
    gpu_map: &HashMap<u32, (Option<u64>, Option<u64>, bool)>,
) -> (Option<u64>, Option<u64>, bool) {
    let mut dedicated_sum = 0u64;
    let mut shared_sum = 0u64;
    let mut has_dedicated = false;
    let mut has_shared = false;
    let mut spill = false;

    for pid in pids {
        if let Some(&(ded, shr, wddm_spill)) = gpu_map.get(pid) {
            if let Some(d) = ded {
                has_dedicated = true;
                dedicated_sum = dedicated_sum.saturating_add(d);
            }
            if let Some(s) = shr {
                has_shared = true;
                shared_sum = shared_sum.saturating_add(s);
            }
            if wddm_spill {
                spill = true;
            }
        }
    }

    (
        if has_dedicated {
            Some(dedicated_sum)
        } else {
            None
        },
        if has_shared { Some(shared_sum) } else { None },
        spill,
    )
}

fn ports_for_pids(pids: &[u32], port_map: &HashMap<u32, Vec<u16>>) -> Vec<u16> {
    let mut set = BTreeSet::new();
    for pid in pids {
        if let Some(list) = port_map.get(pid) {
            for &port in list {
                set.insert(port);
            }
        }
    }
    set.into_iter().collect()
}

fn collect_tree_stats(node: &CollapsedNode, kpis: &mut KpiSummary) {
    kpis.total_ai_rss_bytes = kpis.total_ai_rss_bytes.saturating_add(node.rss_bytes);
    kpis.total_ai_swap_bytes = kpis.total_ai_swap_bytes.saturating_add(node.swap_bytes);

    if node.role == NodeRole::McpServer {
        match node.state {
            ProcessState::Active => kpis.active_mcp_count += 1,
            ProcessState::Duplicate => kpis.duplicate_mcp_count += 1,
            ProcessState::Detached => kpis.detached_mcp_count += 1,
            ProcessState::Orphan => kpis.orphan_mcp_count += 1,
        }
    }

    for child in &node.children {
        collect_tree_stats(child, kpis);
    }
}

fn register_node_ownership(
    node: &CollapsedNode,
    pid_owner: &mut HashMap<u32, (ProcessState, AgentKind)>,
) {
    pid_owner.insert(node.pid, (node.state, node.agent));
    for &wpid in &node.wrapper_pids {
        pid_owner.insert(wpid, (node.state, node.agent));
    }
    for child in &node.children {
        register_node_ownership(child, pid_owner);
    }
}

// Ollama can spawn a stock llama-server. Only stable direct children of the
// local API owner belong to this instance. Never infer by binary name alone.
fn ollama_children(
    first: &[RawProcess],
    second: &[RawProcess],
    ports: &[PortBinding],
    gpu: &mut GpuSnapshot,
) -> HashSet<u32> {
    let mut managed = HashSet::new();
    if !gpu.ollama_reachable {
        return managed;
    }
    let owners = ports
        .iter()
        .filter(|b| {
            b.port == 11434
                && b.protocol == "tcp"
                && matches!(b.local_addr.as_str(), "127.0.0.1" | "0.0.0.0")
        })
        .map(|b| b.pid)
        .collect::<HashSet<_>>();
    if owners.len() != 1 {
        return managed;
    }
    let stable = |p: &RawProcess| {
        !p.vm_read_denied
            && p.creation_time_raw != 0
            && first.iter().any(|old| {
                old.pid == p.pid
                    && old.ppid == p.ppid
                    && old.name == p.name
                    && old.creation_time_raw == p.creation_time_raw
                    && !old.vm_read_denied
            })
    };
    let Some(server) = second
        .iter()
        .find(|p| owners.contains(&p.pid) && normalize_exe_name(&p.name) == "ollama" && stable(p))
    else {
        return managed;
    };
    let children: Vec<_> = second
        .iter()
        .filter(|p| {
            p.ppid == server.pid
                && (is_ollama_runner(p)
                    || crate::inference::backend(p) == Some(crate::inference::Backend::Llama))
        })
        .collect();
    managed.extend(
        children
            .iter()
            .filter(|child| child.creation_time_raw >= server.creation_time_raw && stable(child))
            .map(|child| child.pid),
    );
    if let ([child], [model]) = (children.as_slice(), gpu.ollama_models.as_mut_slice()) {
        if model.runner_pid.is_none()
            && managed.contains(&child.pid)
            && ports
                .iter()
                .any(|b| b.pid == child.pid && b.protocol == "tcp" && b.local_addr == "127.0.0.1")
        {
            model.runner_pid = Some(child.pid);
        }
    }
    managed
}

/// Build a classified `Snapshot` from two consecutive process snapshots, listening ports, GPU state, and reap policy.
pub fn build_snapshot(
    first: &[RawProcess],
    second: &[RawProcess],
    ports: &[PortBinding],
    gpu: &GpuSnapshot,
    config: &ReapConfig,
) -> Snapshot {
    let first_identities: HashSet<(u32, u64)> = first
        .iter()
        .filter(|p| !p.vm_read_denied && p.creation_time_raw != 0)
        .map(|p| (p.pid, p.creation_time_raw))
        .collect();
    let second_map: HashMap<u32, &RawProcess> = second.iter().map(|p| (p.pid, p)).collect();
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in second {
        children_map.entry(p.ppid).or_default().push(p.pid);
    }

    let systemd_user_pids: HashSet<u32> = second
        .iter()
        .filter(|p| process::is_systemd_user(&p.name, p.cmdline.as_deref()))
        .map(|p| p.pid)
        .collect();

    let mut gpu = gpu.clone();
    let managed = ollama_children(first, second, ports, &mut gpu);
    let mut root_pids: HashSet<u32> = second
        .iter()
        .filter(|p| !managed.contains(&p.pid) && is_agent_root(p))
        .map(|p| p.pid)
        .collect();

    // Only show editor hosts that actually own an MCP worker, not every renderer.
    for worker in second.iter().filter(|p| detect_mcp_signature(p).is_some()) {
        let mut cur = worker;
        let mut seen = HashSet::new();
        while let Some(parent) = is_valid_parent(cur, &second_map, &systemd_user_pids) {
            if root_pids.contains(&parent.pid) || !seen.insert(parent.pid) {
                break;
            }
            if matches!(
                crate::adapters::identify(parent),
                Some(AgentKind::Windsurf | AgentKind::VsCode)
            ) {
                root_pids.insert(parent.pid);
                break;
            }
            cur = parent;
        }
    }
    // Index ports & GPU usage by PID.
    let mut port_map: HashMap<u32, Vec<u16>> = HashMap::new();
    for pb in ports {
        port_map.entry(pb.pid).or_default().push(pb.port);
    }
    let gpu_map: HashMap<u32, (Option<u64>, Option<u64>, bool)> = gpu
        .per_process
        .iter()
        .map(|g| (g.pid, (g.dedicated_bytes, g.shared_bytes, g.wddm_spill)))
        .collect();

    let mut warnings = Vec::new();
    let mut protected_map: HashMap<u32, ProtectedSummary> = HashMap::new();

    // Record notable system/editor/browser/daemon exclusions.
    for p in second {
        if let Some(reason) = is_notable_protected(p) {
            let p_ports = ports_for_pids(&[p.pid], &port_map);
            protected_map.insert(
                p.pid,
                ProtectedSummary {
                    pid: p.pid,
                    name: p.name.clone(),
                    reason,
                    rss_bytes: p.rss_bytes,
                    ports: p_ports,
                },
            );
        }
    }

    // Track wrapper PIDs already collapsed into a child node so we never double-count RSS/swap.
    let mut claimed_wrappers: HashSet<u32> = HashSet::new();

    // Build agent root nodes (top-level roots stay in `trees`; nested roots like ChatGPT -> codex.exe attach as Subagent).
    let mut root_nodes: HashMap<u32, CollapsedNode> = HashMap::new();
    let mut root_parent_root: HashMap<u32, u32> = HashMap::new();

    let mut sorted_roots: Vec<u32> = root_pids.iter().copied().collect();
    sorted_roots.sort();

    for &rpid in &sorted_roots {
        let p = second_map[&rpid];
        let walk = walk_ancestors(p, &second_map, &root_pids, &systemd_user_pids);
        let backend = crate::inference::backend(p);
        let role = if backend.is_some() {
            NodeRole::InferenceServer
        } else if walk.live_root_pid.is_some() {
            NodeRole::Subagent
        } else {
            NodeRole::AgentRoot
        };
        if let Some(parent_root) = walk.live_root_pid {
            root_parent_root.insert(rpid, parent_root);
        }

        let agent = match detect_agent(p) {
            AgentKind::Unknown => walk.inherited_agent,
            a => a,
        };
        let (gpu_ded, gpu_shr, wddm_spill) = gpu_usage_for_pids(&[p.pid], &gpu_map);
        let node_ports = ports_for_pids(&[p.pid], &port_map);

        let mut evidence = vec![backend.map_or_else(
            || format!("live {agent:?} process"),
            |b| format!("{} server entry point", b.label()),
        )];
        if agent == AgentKind::LmStudio {
            evidence.push("local model server or runner".into());
        }
        if is_chatgpt_codex_host(p) {
            evidence.push("OpenAI.Codex host".to_string());
        }

        root_nodes.insert(
            rpid,
            CollapsedNode {
                pid: p.pid,
                ppid: p.ppid,
                creation_time_raw: p.creation_time_raw,
                display_name: backend.map_or_else(|| p.name.clone(), |b| b.label().into()),
                agent,
                role,
                state: ProcessState::Active,
                protection: is_notable_protected(p).or(Some(ProtectionReason::LiveAncestor)),
                evidence,
                rss_bytes: p.rss_bytes,
                swap_bytes: p.swap_bytes,
                wrapper_pids: Vec::new(),
                wrapper_chain: vec![p.name.clone()],
                age_secs: p.age_secs,
                cmdline_preview: build_preview(p),
                ports: node_ports,
                gpu_dedicated_bytes: gpu_ded,
                gpu_shared_bytes: gpu_shr,
                wddm_spill,
                children: Vec::new(),
            },
        );
    }

    // Track live MCP nodes with their normalized signature and owning session root for duplicate detection.
    struct PendingLiveMcp {
        root_pid: u32,
        node: CollapsedNode,
        sig: String,
    }
    let mut pending_live_mcps: Vec<PendingLiveMcp> = Vec::new();
    let mut orphans: Vec<CollapsedNode> = Vec::new();
    let mut helper_children: Vec<(u32, CollapsedNode)> = Vec::new();

    // Sort candidates deterministically by PID.
    let mut sorted_procs: Vec<&RawProcess> = second.iter().collect();
    sorted_procs.sort_by_key(|p| p.pid);

    for p in sorted_procs {
        if normalize_exe_name(&p.name) == "localtop"
            || root_pids.contains(&p.pid)
            || claimed_wrappers.contains(&p.pid)
        {
            continue;
        }
        // Skip wrapper nodes themselves if they are wrapping an agent/MCP child (they'll be collapsed onto their child).
        if is_wrapper_process(p) {
            continue;
        }
        if is_conhost(&p.name) {
            continue;
        }

        let mcp_sig = detect_mcp_signature(p);
        let has_env_marker = !p.env_markers.is_empty();
        let is_excluded = is_immutable_exclusion(&p.name, p.cmdline.as_deref());
        let walk = walk_ancestors(p, &second_map, &root_pids, &systemd_user_pids);
        let is_direct_live_child = walk.live_root_pid.is_some();
        let is_codex_sandbox = normalize_exe_name(&p.name) == "codex-windows-sandbox-service";

        // Fail-closed: protected AI/MCP or sandbox process with denied VM read.
        if p.vm_read_denied
            && (is_codex_sandbox
                || detect_agent(p) != AgentKind::Unknown
                || walk.inherited_agent != AgentKind::Unknown
                || has_env_marker
                || mcp_sig.is_some())
        {
            let p_ports = ports_for_pids(&[p.pid], &port_map);
            protected_map.entry(p.pid).or_insert(ProtectedSummary {
                pid: p.pid,
                name: p.name.clone(),
                reason: ProtectionReason::AccessDeniedFailClosed,
                rss_bytes: p.rss_bytes,
                ports: p_ports,
            });
            continue;
        }

        // Case A: Explicit MCP server OR headless browser with MCP signature.
        if let Some(sig) = mcp_sig {
            if let Some(reason) = is_excluded {
                let p_ports = ports_for_pids(&[p.pid], &port_map);
                protected_map.entry(p.pid).or_insert(ProtectedSummary {
                    pid: p.pid,
                    name: p.name.clone(),
                    reason: ProtectionReason::ImmutableExclusion(reason),
                    rss_bytes: p.rss_bytes,
                    ports: p_ports,
                });
                continue;
            }

            let wrapped = collapse_wrappers(
                p,
                &second_map,
                &children_map,
                &root_pids,
                &systemd_user_pids,
                &mut claimed_wrappers,
            );
            let mut all_pids = vec![p.pid];
            all_pids.extend(&wrapped.wrapper_pids);
            let (gpu_ded, gpu_shr, wddm_spill) = gpu_usage_for_pids(&all_pids, &gpu_map);
            let node_ports = ports_for_pids(&all_pids, &port_map);

            let agent = match detect_agent(p) {
                AgentKind::Unknown => walk.inherited_agent,
                a => a,
            };

            if let Some(root_pid) = walk.live_root_pid {
                let node = CollapsedNode {
                    pid: p.pid,
                    ppid: wrapped.outermost_ppid,
                    creation_time_raw: p.creation_time_raw,
                    display_name: p.name.clone(),
                    agent,
                    role: NodeRole::McpServer,
                    state: ProcessState::Active,
                    protection: Some(ProtectionReason::LiveAncestor),
                    evidence: vec![
                        format!("live ancestor root PID {root_pid}"),
                        format!("MCP signature: {sig}"),
                    ],
                    rss_bytes: p.rss_bytes.saturating_add(wrapped.extra_rss),
                    swap_bytes: p.swap_bytes.saturating_add(wrapped.extra_swap),
                    wrapper_pids: wrapped.wrapper_pids,
                    wrapper_chain: wrapped.wrapper_chain,
                    age_secs: p.age_secs,
                    cmdline_preview: build_preview(p),
                    ports: node_ports,
                    gpu_dedicated_bytes: gpu_ded,
                    gpu_shared_bytes: gpu_shr,
                    wddm_spill,
                    children: Vec::new(),
                };
                pending_live_mcps.push(PendingLiveMcp {
                    root_pid,
                    node,
                    sig,
                });
                continue;
            }

            if let Some(prot_pid) = walk.live_protected_pid {
                protected_map.entry(p.pid).or_insert(ProtectedSummary {
                    pid: p.pid,
                    name: p.name.clone(),
                    reason: ProtectionReason::LiveAncestor,
                    rss_bytes: p.rss_bytes.saturating_add(wrapped.extra_rss),
                    ports: node_ports,
                });
                let _ = prot_pid;
                continue;
            }

            // No live protected ancestor: evaluate strict orphan qualification rules.
            let confirmed = first_identities.contains(&(p.pid, p.creation_time_raw));
            if p.age_secs < config.min_age_secs {
                protected_map.entry(p.pid).or_insert(ProtectedSummary {
                    pid: p.pid,
                    name: p.name.clone(),
                    reason: ProtectionReason::BelowMinAge,
                    rss_bytes: p.rss_bytes.saturating_add(wrapped.extra_rss),
                    ports: node_ports,
                });
                continue;
            }
            if !confirmed {
                warnings.push(format!(
                    "Skipped PID {} ({}): not stable across double snapshot",
                    p.pid, p.name
                ));
                continue;
            }

            let mut evidence = Vec::new();
            if let Some(reason) = walk.broken_reason {
                evidence.push(reason);
            }
            evidence.push(format!("MCP signature: {sig}"));
            for m in &p.env_markers {
                evidence.push(format!("env marker: {m}"));
            }
            evidence.push(format!("age {}s >= {}s", p.age_secs, config.min_age_secs));
            evidence.push("confirmed across 2 snapshots".to_string());
            if wrapped.outermost_pid != p.pid {
                evidence.push(format!(
                    "wrapper chain collapsed from PID {}",
                    wrapped.outermost_pid
                ));
            }

            orphans.push(CollapsedNode {
                pid: p.pid,
                ppid: wrapped.outermost_ppid,
                creation_time_raw: p.creation_time_raw,
                display_name: p.name.clone(),
                agent,
                role: NodeRole::McpServer,
                state: ProcessState::Orphan,
                protection: None,
                evidence,
                rss_bytes: p.rss_bytes.saturating_add(wrapped.extra_rss),
                swap_bytes: p.swap_bytes.saturating_add(wrapped.extra_swap),
                wrapper_pids: wrapped.wrapper_pids,
                wrapper_chain: wrapped.wrapper_chain,
                age_secs: p.age_secs,
                cmdline_preview: build_preview(p),
                ports: node_ports,
                gpu_dedicated_bytes: gpu_ded,
                gpu_shared_bytes: gpu_shr,
                wddm_spill,
                children: Vec::new(),
            });
            continue;
        }

        // Case B: Helper process belonging to a live agent root (e.g., `node_repl.exe` under `codex.exe`).
        if is_direct_live_child && is_excluded.is_none() {
            if walk
                .live_root_pid
                .and_then(|pid| root_nodes.get(&pid))
                .is_some_and(|n| {
                    matches!(
                        n.agent,
                        AgentKind::VsCode
                            | AgentKind::Cline
                            | AgentKind::RooCode
                            | AgentKind::Windsurf
                            | AgentKind::LmStudio
                    )
                })
            {
                continue;
            }
            let root_pid = walk.live_root_pid.unwrap();
            let norm = normalize_exe_name(&p.name);
            let is_relevant_helper = norm == "node_repl"
                || norm == "node"
                || norm == "python"
                || norm == "python3"
                || has_env_marker
                || detect_agent(p) != AgentKind::Unknown;
            if is_relevant_helper {
                let (gpu_ded, gpu_shr, wddm_spill) = gpu_usage_for_pids(&[p.pid], &gpu_map);
                let node_ports = ports_for_pids(&[p.pid], &port_map);
                let agent = match detect_agent(p) {
                    AgentKind::Unknown => walk.inherited_agent,
                    a => a,
                };
                helper_children.push((
                    root_pid,
                    CollapsedNode {
                        pid: p.pid,
                        ppid: p.ppid,
                        creation_time_raw: p.creation_time_raw,
                        display_name: p.name.clone(),
                        agent,
                        role: NodeRole::Helper,
                        state: ProcessState::Active,
                        protection: Some(ProtectionReason::LiveAncestor),
                        evidence: vec![format!("live ancestor root PID {root_pid}")],
                        rss_bytes: p.rss_bytes,
                        swap_bytes: p.swap_bytes,
                        wrapper_pids: Vec::new(),
                        wrapper_chain: vec![p.name.clone()],
                        age_secs: p.age_secs,
                        cmdline_preview: build_preview(p),
                        ports: node_ports,
                        gpu_dedicated_bytes: gpu_ded,
                        gpu_shared_bytes: gpu_shr,
                        wddm_spill,
                        children: Vec::new(),
                    },
                ));
            }
            continue;
        }

        // A session marker alone is inherited by unrelated tools and cannot justify reaping.
    }

    // Duplicate detection across distinct live sessions.
    let mut sig_sessions: HashMap<String, HashSet<u32>> = HashMap::new();
    for item in &pending_live_mcps {
        let session_id = find_top_session_pid(item.root_pid, &root_parent_root);
        sig_sessions
            .entry(item.sig.clone())
            .or_default()
            .insert(session_id);
    }

    for mut item in pending_live_mcps {
        let session_count = sig_sessions.get(&item.sig).map(|s| s.len()).unwrap_or(1);
        if session_count >= 2 {
            item.node.state = ProcessState::Duplicate;
            item.node.evidence.push(format!(
                "duplicate MCP '{}' across {session_count} live sessions",
                item.sig
            ));
        }
        if let Some(parent_node) = root_nodes.get_mut(&item.root_pid) {
            parent_node.children.push(item.node);
        }
    }

    for (root_pid, child) in helper_children {
        if let Some(parent_node) = root_nodes.get_mut(&root_pid) {
            parent_node.children.push(child);
        }
    }

    // Nest sub-roots (e.g. `ChatGPT.exe` -> `codex.exe`) inside their parent root node.
    let mut nested_order: Vec<(u32, u32)> = root_parent_root
        .iter()
        .map(|(&child, &parent)| (child, parent))
        .collect();
    nested_order.sort_by_key(|&(child, _)| child);

    let mut nested_children: HashSet<u32> = HashSet::new();
    // Process deepest children first by extracting in reverse depth order.
    nested_order.sort_by_key(|&(child, _)| std::cmp::Reverse(root_depth(child, &root_parent_root)));
    for (child_pid, parent_pid) in nested_order {
        if let Some(child_node) = root_nodes.remove(&child_pid) {
            if let Some(parent_node) = root_nodes.get_mut(&parent_pid) {
                parent_node.children.push(child_node);
                nested_children.insert(child_pid);
            } else {
                root_nodes.insert(child_pid, child_node);
            }
        }
    }

    let mut trees: Vec<CollapsedNode> = root_nodes.into_values().collect();
    trees.sort_by_key(|n| n.pid);

    // Visible OllamaRunner nodes correlated with `gpu.ollama_models` and runner processes.
    let mut runner_pids_added: HashSet<u32> = HashSet::new();
    for p in second {
        if !(managed.contains(&p.pid) || is_ollama_runner(p)) || root_pids.contains(&p.pid) {
            continue;
        }
        if !runner_pids_added.insert(p.pid) {
            continue;
        }
        let matching_models: Vec<String> = gpu
            .ollama_models
            .iter()
            .filter(|m| m.runner_pid == Some(p.pid))
            .map(|m| m.name.clone())
            .collect();
        let (gpu_ded, gpu_shr, wddm_spill) = gpu_usage_for_pids(&[p.pid], &gpu_map);
        let node_ports = ports_for_pids(&[p.pid], &port_map);
        let mut evidence = vec!["local LLM runner".to_string()];
        if managed.contains(&p.pid) {
            evidence.push(format!("Stable child of Ollama API owner PID {}", p.ppid));
        }
        if !matching_models.is_empty() {
            evidence.push(format!("models: {}", matching_models.join(", ")));
        }
        trees.push(CollapsedNode {
            pid: p.pid,
            ppid: p.ppid,
            creation_time_raw: p.creation_time_raw,
            display_name: p.name.clone(),
            agent: AgentKind::Unknown,
            role: NodeRole::OllamaRunner,
            state: ProcessState::Active,
            protection: Some(ProtectionReason::ImmutableExclusion(
                "infra_or_daemon".to_string(),
            )),
            evidence,
            rss_bytes: p.rss_bytes,
            swap_bytes: p.swap_bytes,
            wrapper_pids: Vec::new(),
            wrapper_chain: vec![p.name.clone()],
            age_secs: p.age_secs,
            cmdline_preview: build_preview(p),
            ports: node_ports,
            gpu_dedicated_bytes: gpu_ded,
            gpu_shared_bytes: gpu_shr,
            wddm_spill,
            children: Vec::new(),
        });
    }

    // Visible WSL2 `vmmem` / `vmmemwsl` entry when present.
    let mut wsl_vmmem_bytes = 0u64;
    let wsl_procs: Vec<&RawProcess> = second
        .iter()
        .filter(|p| {
            p.is_wsl_vmmem || matches!(normalize_exe_name(&p.name).as_str(), "vmmem" | "vmmemwsl")
        })
        .collect();
    if !wsl_procs.is_empty() {
        let mut wsl_rss = 0u64;
        let mut wsl_swap = 0u64;
        let mut wsl_pids = Vec::new();
        for p in &wsl_procs {
            wsl_rss = wsl_rss.saturating_add(p.rss_bytes);
            wsl_swap = wsl_swap.saturating_add(p.swap_bytes);
            wsl_pids.push(p.pid);
        }
        wsl_vmmem_bytes = wsl_rss.saturating_add(wsl_swap);
        let first_wsl = wsl_procs[0];
        trees.push(CollapsedNode {
            pid: first_wsl.pid,
            ppid: first_wsl.ppid,
            creation_time_raw: first_wsl.creation_time_raw,
            display_name: first_wsl.name.clone(),
            agent: AgentKind::Unknown,
            role: NodeRole::WslVm,
            state: ProcessState::Active,
            protection: Some(ProtectionReason::ImmutableExclusion("wsl_vm".to_string())),
            evidence: vec!["WSL2 VM memory host (not reapable)".to_string()],
            rss_bytes: wsl_rss,
            swap_bytes: wsl_swap,
            wrapper_pids: wsl_pids[1..].to_vec(),
            wrapper_chain: vec![first_wsl.name.clone()],
            age_secs: first_wsl.age_secs,
            cmdline_preview: "WSL2 virtual machine host".to_string(),
            ports: Vec::new(),
            gpu_dedicated_bytes: None,
            gpu_shared_bytes: None,
            wddm_spill: false,
            children: Vec::new(),
        });
    }

    orphans.sort_by_key(|n| n.pid);

    // Map PID -> (ProcessState, AgentKind) to enrich `PortBinding`s accurately.
    let mut pid_owner: HashMap<u32, (ProcessState, AgentKind)> = HashMap::new();
    for node in &trees {
        register_node_ownership(node, &mut pid_owner);
    }
    for node in &orphans {
        register_node_ownership(node, &mut pid_owner);
    }

    let mut enriched_ports: Vec<PortBinding> = ports
        .iter()
        .cloned()
        .map(|mut pb| {
            if let Some(&(state, agent)) = pid_owner.get(&pb.pid) {
                pb.owner_state = state;
                pb.agent = agent;
            }
            pb
        })
        .filter(|pb| {
            if pb.agent != AgentKind::Unknown || pb.owner_state == ProcessState::Orphan {
                return true;
            }
            if pb.pid <= 4 {
                return false;
            }
            let norm = normalize_exe_name(&pb.process_name);
            !matches!(
                norm.as_str(),
                "system"
                    | "svchost"
                    | "lsass"
                    | "wininit"
                    | "services"
                    | "spoolsv"
                    | "csrss"
                    | "smss"
                    | "jhi_service"
                    | "mdnsresponder"
                    | "systemd-resolved"
                    | "rpcbind"
                    | "cupsd"
                    | "launchd"
            )
        })
        .collect();
    enriched_ports.sort_by(|a, b| {
        a.port
            .cmp(&b.port)
            .then_with(|| a.protocol.cmp(&b.protocol))
            .then_with(|| a.local_addr.cmp(&b.local_addr))
            .then_with(|| a.pid.cmp(&b.pid))
    });

    // Compute accurate KPI summary.
    let mut kpis = KpiSummary::default();
    for node in &trees {
        collect_tree_stats(node, &mut kpis);
    }
    for node in &orphans {
        kpis.total_ai_rss_bytes = kpis.total_ai_rss_bytes.saturating_add(node.rss_bytes);
        kpis.total_ai_swap_bytes = kpis.total_ai_swap_bytes.saturating_add(node.swap_bytes);
        kpis.orphan_mcp_count += 1;
        kpis.orphan_reclaimable_bytes = kpis
            .orphan_reclaimable_bytes
            .saturating_add(node.rss_bytes)
            .saturating_add(node.swap_bytes);
    }

    kpis.local_ports_count = enriched_ports.iter().filter(|p| !p.exposed).count();
    kpis.exposed_ports_count = enriched_ports.iter().filter(|p| p.exposed).count();

    if !gpu.devices.is_empty() {
        kpis.vram_total_bytes = gpu
            .devices
            .iter()
            .try_fold(0u64, |sum, d| sum.checked_add(d.total_vram_bytes?));
        kpis.vram_used_bytes = gpu
            .devices
            .iter()
            .try_fold(0u64, |sum, d| sum.checked_add(d.used_vram_bytes?));
    }
    kpis.wddm_spill_bytes = gpu
        .per_process
        .iter()
        .filter(|g| g.wddm_spill)
        .filter_map(|g| g.shared_bytes)
        .sum();
    kpis.wddm_spill_alert = gpu.wddm_spill_count > 0
        || kpis.wddm_spill_bytes > config.wddm_spill_threshold_bytes
        || gpu.per_process.iter().any(|g| g.wddm_spill);
    kpis.stuck_vram_alert =
        gpu.stuck_vram_count > 0 || gpu.ollama_models.iter().any(|m| m.stuck_vram);
    kpis.wsl_vmmem_bytes = wsl_vmmem_bytes;

    // Emit actionable warnings.
    if kpis.wddm_spill_alert {
        warnings.push(format!(
            "SHARED GPU MEM detected: {} MiB of shared GPU memory (possible VRAM pressure)",
            kpis.wddm_spill_bytes / (1024 * 1024)
        ));
    }
    if kpis.stuck_vram_alert {
        warnings.push(
            "STUCK-VRAM detected: Ollama model stuck stopping/expired while holding VRAM"
                .to_string(),
        );
    }
    for pb in enriched_ports.iter().filter(|p| p.exposed) {
        let norm = normalize_exe_name(&pb.process_name);
        let is_ai_or_dev_runtime = pb.agent != AgentKind::Unknown
            || pb.owner_state == ProcessState::Orphan
            || norm.contains("mcp")
            || matches!(
                norm.as_str(),
                "node"
                    | "python"
                    | "python3"
                    | "deno"
                    | "bun"
                    | "uvicorn"
                    | "gunicorn"
                    | "vite"
                    | "next"
                    | "ollama"
                    | "ollama_llama_server"
                    | "llama-server"
                    | "codex"
                    | "claude"
                    | "cursor"
                    | "opencode"
                    | "ruby"
                    | "java"
                    | "go"
                    | "php"
            );
        if is_ai_or_dev_runtime {
            warnings.push(format!(
                "Exposed port {}:{} ({}, PID {})",
                pb.local_addr, pb.port, pb.process_name, pb.pid
            ));
        }
    }

    let mut protected: Vec<ProtectedSummary> = protected_map.into_values().collect();
    protected.sort_by(|a, b| {
        b.rss_bytes
            .cmp(&a.rss_bytes)
            .then_with(|| a.pid.cmp(&b.pid))
    });

    let mut snapshot = Snapshot {
        inference: crate::inference::list(second, ports)
            .into_iter()
            .filter(|s| !managed.contains(&s.pid))
            .collect(),
        system_memory: None,
        details: Default::default(),
        schema_version: SCHEMA_VERSION,
        timestamp_utc: process::utc_now_iso8601(),
        platform: std::env::consts::OS.to_string(),
        mock_mode: false,
        kpis,
        trees,
        orphans,
        protected,
        ports: enriched_ports,
        gpu,
        warnings,
    };
    snapshot.details = crate::inspect::details(&snapshot, &second_map);
    snapshot
}

fn find_top_session_pid(pid: u32, root_parent_root: &HashMap<u32, u32>) -> u32 {
    let mut cur = pid;
    let mut seen = HashSet::new();
    while let Some(&parent) = root_parent_root.get(&cur) {
        if !seen.insert(cur) {
            break;
        }
        cur = parent;
    }
    cur
}

fn root_depth(pid: u32, root_parent_root: &HashMap<u32, u32>) -> usize {
    let mut depth = 0usize;
    let mut cur = pid;
    let mut seen = HashSet::new();
    while let Some(&parent) = root_parent_root.get(&cur) {
        if !seen.insert(cur) {
            break;
        }
        depth += 1;
        cur = parent;
    }
    depth
}

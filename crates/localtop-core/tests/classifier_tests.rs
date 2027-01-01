use localtop_core::classify::{build_snapshot, is_immutable_exclusion};
use localtop_core::model::{
    AgentKind, GpuDeviceInfo, GpuProcessUsage, GpuSnapshot, NodeRole, OllamaModelInfo, PortBinding,
    ProcessIdentity, ProcessState, ProtectionReason, RawProcess, ReapConfig,
};
use localtop_core::process::{
    current_process_identity, is_systemd_user, parse_cmdline_bytes, parse_environ_markers,
    parse_proc_stat, parse_proc_status_kb, sanitize_cmdline_preview,
};
use localtop_core::reap::{execute_reap, plan_reap, terminate_tree_checked};

fn make_proc(
    pid: u32,
    ppid: u32,
    name: &str,
    cmdline: Option<&str>,
    creation_time_raw: u64,
    age_secs: u64,
) -> RawProcess {
    RawProcess {
        pid,
        ppid,
        name: name.to_string(),
        exe_path: None,
        cmdline: cmdline.map(str::to_string),
        cmdline_raw: cmdline.map(str::to_string),
        cwd: None,
        env_markers: Vec::new(),
        start_time_secs: 1_700_000_000,
        creation_time_raw,
        age_secs,
        rss_bytes: 100 * 1024 * 1024,
        swap_bytes: 20 * 1024 * 1024,
        vm_read_denied: false,
        is_wsl_vmmem: false,
    }
}

#[test]
fn recycled_pid_is_detected_as_broken_parent_and_orphan() {
    // Parent PID 100 was created AFTER child PID 200 -> PID 100 was recycled!
    let recycled_parent = make_proc(100, 1, "claude.exe", Some("claude"), 5_000, 10);
    let mut child = make_proc(
        200,
        100,
        "node.exe",
        Some("node C:\\Users\\dev\\mcp\\node_modules\\@modelcontextprotocol\\server-filesystem\\dist\\index.js"),
        1_000,
        300,
    );
    child.env_markers = vec!["CLAUDE_CODE_SESSION_ID".to_string()];

    let procs = vec![recycled_parent, child];
    let snap = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    assert_eq!(snap.orphans.len(), 1);
    assert_eq!(snap.orphans[0].pid, 200);
    assert_eq!(snap.orphans[0].state, ProcessState::Orphan);
    assert_eq!(snap.orphans[0].agent, AgentKind::ClaudeCode);
    assert!(
        snap.orphans[0]
            .evidence
            .iter()
            .any(|e| e.contains("recycled")),
        "expected recycled PID evidence, got {:?}",
        snap.orphans[0].evidence
    );
}

#[test]
fn wrapper_collapse_dead_parent_with_and_without_mcp_signature() {
    // Chain 1: dead parent (999) -> cmd.exe (10) -> conhost.exe (11) -> npx (12) -> node.exe (13, MCP)
    let mut cmd = make_proc(
        10,
        999,
        "cmd.exe",
        Some("cmd.exe /c npx -y @modelcontextprotocol/server-github"),
        100,
        500,
    );
    cmd.rss_bytes = 5 * 1024 * 1024;
    cmd.swap_bytes = 1024 * 1024;

    let mut conhost = make_proc(
        11,
        10,
        "conhost.exe",
        Some("conhost.exe 0xffffffff"),
        105,
        495,
    );
    conhost.rss_bytes = 8 * 1024 * 1024;
    conhost.swap_bytes = 2 * 1024 * 1024;

    let mut npx = make_proc(
        12,
        10,
        "npx",
        Some("npx -y @modelcontextprotocol/server-github"),
        110,
        490,
    );
    npx.rss_bytes = 30 * 1024 * 1024;
    npx.swap_bytes = 5 * 1024 * 1024;

    let mut node_mcp = make_proc(
        13,
        12,
        "node.exe",
        Some("node.exe @modelcontextprotocol/server-github"),
        120,
        480,
    );
    node_mcp.rss_bytes = 120 * 1024 * 1024;
    node_mcp.swap_bytes = 40 * 1024 * 1024;

    // Chain 2: dead parent (888) -> cmd.exe (20) -> node.exe (21, generic Vite dev server - NO MCP sig)
    let cmd_generic = make_proc(20, 888, "cmd.exe", Some("cmd.exe /c npm run dev"), 100, 500);
    let node_generic = make_proc(
        21,
        20,
        "node.exe",
        Some("node.exe vite --port 5173"),
        110,
        490,
    );

    let procs = vec![cmd, conhost, npx, node_mcp, cmd_generic, node_generic];
    let snap = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    assert_eq!(snap.orphans.len(), 1);
    let orphan = &snap.orphans[0];
    assert_eq!(orphan.pid, 13);
    assert_eq!(orphan.wrapper_pids, vec![10, 11, 12]);
    assert_eq!(
        orphan.wrapper_chain,
        vec!["cmd.exe", "conhost.exe", "npx", "node.exe"]
    );
    assert_eq!(orphan.rss_bytes, (5 + 8 + 30 + 120) * 1024 * 1024);
    assert_eq!(orphan.swap_bytes, (1 + 2 + 5 + 40) * 1024 * 1024);
    assert_eq!(
        snap.kpis.orphan_reclaimable_bytes,
        orphan.rss_bytes + orphan.swap_bytes
    );
}

#[test]
fn wrapper_collapse_live_parent_protects_chain() {
    let claude = make_proc(100, 50, "claude.exe", Some("claude.exe"), 10, 600);
    let cmd = make_proc(
        10,
        100,
        "cmd.exe",
        Some("cmd.exe /c npx -y @modelcontextprotocol/server-filesystem"),
        20,
        500,
    );
    let npx = make_proc(
        12,
        10,
        "npx",
        Some("npx -y @modelcontextprotocol/server-filesystem"),
        30,
        490,
    );
    let node_mcp = make_proc(
        13,
        12,
        "node.exe",
        Some("node.exe @modelcontextprotocol/server-filesystem"),
        40,
        480,
    );

    let procs = vec![claude, cmd, npx, node_mcp];
    let snap = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    assert!(
        snap.orphans.is_empty(),
        "live ancestor must protect collapsed MCP chain"
    );
    assert_eq!(snap.kpis.active_mcp_count, 1);
    assert_eq!(snap.trees.len(), 1);
    assert_eq!(snap.trees[0].children.len(), 1);
    assert_eq!(snap.trees[0].children[0].state, ProcessState::Active);
    assert_eq!(snap.trees[0].children[0].wrapper_pids, vec![10, 12]);
}

#[test]
fn real_windows_codex_chatgpt_studiomcp_and_sandbox_are_all_protected() {
    let services = make_proc(700, 0, "services.exe", Some("services.exe"), 1, 9000);
    let mut sandbox = make_proc(701, 700, "codex-windows-sandbox-service.exe", None, 5, 9000);
    sandbox.vm_read_denied = true;

    let mut chatgpt = make_proc(
        1000,
        500,
        "ChatGPT.exe",
        Some("C:\\Program Files\\WindowsApps\\OpenAI.Codex_1.0\\ChatGPT.exe"),
        100,
        1200,
    );
    chatgpt.exe_path =
        Some("C:\\Program Files\\WindowsApps\\OpenAI.Codex_1.0\\ChatGPT.exe".to_string());

    let codex = make_proc(
        1010,
        1000,
        "codex.exe",
        Some("codex.exe app-server"),
        110,
        1190,
    );
    let node_repl = make_proc(
        1020,
        1010,
        "node_repl.exe",
        Some("node_repl.exe"),
        120,
        1180,
    );
    let cmd_mcp = make_proc(
        1030,
        1010,
        "cmd.exe",
        Some("cmd.exe /c C:\\tools\\mcp.bat"),
        130,
        1170,
    );
    let studio_mcp = make_proc(
        1040,
        1030,
        "StudioMCP.exe",
        Some("StudioMCP.exe --port 13469"),
        140,
        1160,
    );

    let ports = vec![PortBinding {
        port: 13469,
        local_addr: "127.0.0.1".to_string(),
        protocol: "tcp".to_string(),
        pid: 1040,
        process_name: "StudioMCP.exe".to_string(),
        exposed: false,
        owner_state: ProcessState::Active,
        agent: AgentKind::Unknown,
    }];

    let procs = vec![
        services, sandbox, chatgpt, codex, node_repl, cmd_mcp, studio_mcp,
    ];
    let snap = build_snapshot(
        &procs,
        &procs,
        &ports,
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    assert!(
        snap.orphans.is_empty(),
        "expected 0 false-positive orphans, got {:?}",
        snap.orphans
    );
    assert!(snap.protected.iter().any(|p| p.pid == 701));
    assert_eq!(snap.kpis.active_mcp_count, 1);
    assert_eq!(snap.ports[0].agent, AgentKind::Codex);
    assert_eq!(snap.ports[0].owner_state, ProcessState::Active);
    assert_eq!(snap.trees.len(), 1);
    assert_eq!(snap.trees[0].display_name, "ChatGPT.exe");
    assert_eq!(snap.trees[0].agent, AgentKind::Codex);
    assert_eq!(snap.trees[0].children.len(), 1);
    assert_eq!(snap.trees[0].children[0].display_name, "codex.exe");
    assert_eq!(snap.trees[0].children[0].role, NodeRole::Subagent);
}

#[test]
fn vm_read_denied_fails_closed_even_with_dead_parent_and_mcp_signature() {
    let mut denied = make_proc(
        300,
        9999,
        "node.exe",
        Some("node.exe @modelcontextprotocol/server-postgres"),
        100,
        600,
    );
    denied.vm_read_denied = true;

    let procs = vec![denied];
    let snap = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    assert!(snap.orphans.is_empty());
    assert!(snap
        .protected
        .iter()
        .any(|p| { p.pid == 300 && p.reason == ProtectionReason::AccessDeniedFailClosed }));
}

#[test]
fn immutable_exclusions_protect_editors_browsers_containers_dbs_and_ollama() {
    let excluded_samples = [
        ("Code.exe", Some("Code.exe --mcp")),
        ("code-insiders", None),
        ("chrome.exe", Some("chrome.exe --type=renderer")),
        ("msedgewebview2.exe", None),
        ("firefox", None),
        ("brave", None),
        ("dockerd", None),
        ("postgres.exe", None),
        ("mysqld", None),
        ("redis-server", None),
        ("ollama.exe", Some("ollama.exe serve")),
        ("ollama_llama_server.exe", None),
        ("llama-server", None),
        ("vmmemwsl", None),
        ("codex-windows-sandbox-service.exe", None),
        ("WindowsTerminal.exe", None),
        ("tmux", None),
    ];

    for (name, cmd) in excluded_samples {
        assert!(
            is_immutable_exclusion(name, cmd).is_some(),
            "expected {name} to be immutably excluded"
        );
    }

    // `chrome-headless-shell` without MCP signature stays excluded; with explicit MCP signature it is allowed.
    assert!(
        is_immutable_exclusion("chrome-headless-shell", Some("chrome-headless-shell")).is_some()
    );
    assert!(is_immutable_exclusion(
        "chrome-headless-shell",
        Some("chrome-headless-shell --remote-debugging-port=9222 playwright-mcp")
    )
    .is_none());

    // Dead-parent chrome-headless-shell WITH MCP signature qualifies as orphan; regular chrome.exe does NOT.
    let chrome = make_proc(400, 9999, "chrome.exe", Some("chrome.exe --mcp"), 100, 600);
    let headless = make_proc(
        401,
        9999,
        "chrome-headless-shell.exe",
        Some("chrome-headless-shell.exe --remote-debugging-port=9222 playwright-mcp"),
        100,
        600,
    );
    let procs = vec![chrome, headless];
    let snap = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    assert_eq!(snap.orphans.len(), 1);
    assert_eq!(snap.orphans[0].pid, 401);
    assert!(snap.protected.iter().any(|p| p.pid == 400));
}

#[test]
fn duplicate_mcp_detected_across_two_distinct_live_sessions() {
    let claude = make_proc(100, 1, "claude.exe", Some("claude"), 10, 500);
    let cursor = make_proc(200, 1, "cursor-agent", Some("cursor-agent"), 20, 480);

    let mcp_a = make_proc(
        101,
        100,
        "node.exe",
        Some("node @modelcontextprotocol/server-filesystem /repo-a"),
        30,
        450,
    );
    let mcp_b = make_proc(
        201,
        200,
        "node.exe",
        Some("node @modelcontextprotocol/server-filesystem /repo-b"),
        40,
        440,
    );

    let procs = vec![claude, cursor, mcp_a, mcp_b];
    let snap = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    assert!(snap.orphans.is_empty());
    assert_eq!(snap.kpis.duplicate_mcp_count, 2);
    assert_eq!(snap.kpis.active_mcp_count, 0);
}

#[test]
fn double_snapshot_drops_disappearing_pid_and_min_age_gate_protects_young_mcp() {
    let young_mcp = make_proc(
        500,
        9999,
        "node.exe",
        Some("node @modelcontextprotocol/server-memory"),
        100,
        89, // < 90s default min_age_secs
    );
    let old_mcp = make_proc(
        501,
        9999,
        "node.exe",
        Some("node @modelcontextprotocol/server-memory"),
        100,
        90, // >= 90s
    );
    let transient_mcp = make_proc(
        502,
        9999,
        "node.exe",
        Some("node @modelcontextprotocol/server-fetch"),
        200,
        500,
    );

    // `transient_mcp` is missing in `first`, present only in `second`!
    let first = vec![young_mcp.clone(), old_mcp.clone()];
    let second = vec![young_mcp, old_mcp, transient_mcp];

    let snap = build_snapshot(
        &first,
        &second,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );
    assert_eq!(snap.orphans.len(), 1);
    assert_eq!(snap.orphans[0].pid, 501);
    assert!(snap
        .protected
        .iter()
        .any(|p| { p.pid == 500 && p.reason == ProtectionReason::BelowMinAge }));
    assert!(snap.warnings.iter().any(|w| w.contains("502")));
}

#[test]
fn linux_proc_parsers_and_systemd_user_detection() {
    let stat_line = "4242 (my (weird) proc) S 1050 4242 4242 0 -1 4194304 100 0 0 0 10 5 0 0 20 0 4 0 987654 12345678 2048 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 1 0 0 0 0 0";
    let parsed = parse_proc_stat(stat_line).expect("should parse stat with parens/spaces");
    assert_eq!(parsed.pid, 4242);
    assert_eq!(parsed.comm, "my (weird) proc");
    assert_eq!(parsed.state, 'S');
    assert_eq!(parsed.ppid, 1050);
    assert_eq!(parsed.starttime_ticks, 987654);

    let status = "Name:\tnode\nVmRSS:\t  123456 kB\nVmSwap:\t   45678 kB\n";
    assert_eq!(parse_proc_status_kb(status, "VmRSS"), Some(123456));
    assert_eq!(parse_proc_status_kb(status, "VmSwap"), Some(45678));
    assert_eq!(parse_proc_status_kb(status, "VmPeak"), None);

    let environ = b"PATH=/usr/bin\0OPENAI_API_KEY=sk-super-secret\0CLAUDE_CODE_SESSION_ID=abc123\0CODEX_THREAD_ID=xyz\0HOME=/home/dev\0";
    let markers = parse_environ_markers(environ);
    assert_eq!(
        markers,
        vec![
            "CLAUDE_CODE_SESSION_ID".to_string(),
            "CODEX_THREAD_ID".to_string()
        ]
    );
    assert!(!markers
        .iter()
        .any(|m| m.contains("secret") || m.contains("abc123")));

    assert_eq!(
        parse_cmdline_bytes(b"/usr/lib/systemd/systemd\0--user\0"),
        Some("/usr/lib/systemd/systemd --user".to_string())
    );
    assert!(is_systemd_user(
        "systemd",
        Some("/lib/systemd/systemd --user")
    ));
    assert!(!is_systemd_user("systemd", Some("/sbin/init")));
    assert!(!is_systemd_user("node", Some("node --user")));

    // Reparented to `systemd --user` PID 1050 should qualify as broken parent.
    let systemd_user = make_proc(
        1050,
        1,
        "systemd",
        Some("/lib/systemd/systemd --user"),
        10,
        5000,
    );
    let mcp = make_proc(
        1051,
        1050,
        "node",
        Some("node @modelcontextprotocol/server-sqlite"),
        50,
        400,
    );
    let procs = vec![systemd_user, mcp];
    let snap = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );
    assert_eq!(snap.orphans.len(), 1);
    assert_eq!(snap.orphans[0].pid, 1051);
    assert!(snap.orphans[0]
        .evidence
        .iter()
        .any(|e| e.contains("systemd --user")));
}

#[test]
fn cmdline_preview_sanitizes_homes_secrets_and_truncates() {
    let win_cmd =
        "node.exe C:\\Users\\developer\\project\\mcp.js --api-key=sk-123456 TOKEN=mysecretvalue";
    let sanitized_win = sanitize_cmdline_preview(win_cmd);
    assert!(sanitized_win.contains("~\\project\\mcp.js"));
    assert!(!sanitized_win.contains("developer"));
    assert!(!sanitized_win.contains("sk-123456"));
    assert!(!sanitized_win.contains("mysecretvalue"));

    let unix_cmd = format!("node /home/dev/tools/mcp-server.js {}", "a".repeat(200));
    let sanitized_unix = sanitize_cmdline_preview(&unix_cmd);
    assert!(sanitized_unix.starts_with("node ~/tools/mcp-server.js "));
    assert!(sanitized_unix.ends_with("..."));
    assert!(sanitized_unix.chars().count() <= 140);
}

#[test]
fn gpu_wddm_spill_ollama_stuck_and_wsl_kpis_populate_accurately() {
    let mut vmmem = make_proc(800, 4, "vmmemWSL", None, 10, 3000);
    vmmem.is_wsl_vmmem = true;
    vmmem.rss_bytes = 2_000_000_000;
    vmmem.swap_bytes = 100_000_000;

    let runner = make_proc(
        900,
        899,
        "ollama_llama_server.exe",
        Some("ollama_llama_server.exe --model qwen3.8:27b"),
        50,
        600,
    );

    let gpu = GpuSnapshot {
        devices: vec![GpuDeviceInfo {
            name: "RTX 5060".to_string(),
            backend: "nvml+pdh-wddm".to_string(),
            total_vram_bytes: Some(8_000_000_000),
            used_vram_bytes: Some(7_000_000_000),
            utilization_pct: Some(80),
            temperature_c: Some(68),
            honesty_note: None,
        }],
        per_process: vec![GpuProcessUsage {
            source: "mock".into(),
            pid: 900,
            dedicated_bytes: Some(6_500_000_000),
            shared_bytes: Some(1_400_000_000),
            wddm_spill: true,
        }],
        ollama_reachable: true,
        ollama_models: vec![OllamaModelInfo {
            context_length: Some(8192),
            name: "qwen3.8:27b".to_string(),
            size_bytes: 7_900_000_000,
            size_vram_bytes: 6_500_000_000,
            size_cpu_bytes: 1_400_000_000,
            gpu_pct: 82.0,
            expires_at: None,
            status: Some("Stopping...".to_string()),
            stuck_vram: true,
            runner_pid: Some(900),
        }],
        wddm_spill_count: 1,
        stuck_vram_count: 1,
    };

    let exposed = PortBinding {
        port: 35535,
        local_addr: "0.0.0.0".to_string(),
        protocol: "tcp".to_string(),
        pid: 900,
        process_name: "ollama_llama_server.exe".to_string(),
        exposed: true,
        owner_state: ProcessState::Active,
        agent: AgentKind::Unknown,
    };

    let procs = vec![vmmem, runner];
    let snap = build_snapshot(&procs, &procs, &[exposed], &gpu, &ReapConfig::default());

    assert_eq!(snap.kpis.wsl_vmmem_bytes, 2_100_000_000);
    assert_eq!(snap.kpis.vram_total_bytes, Some(8_000_000_000));
    assert_eq!(snap.kpis.vram_used_bytes, Some(7_000_000_000));
    assert_eq!(snap.kpis.wddm_spill_bytes, 1_400_000_000);
    assert!(snap.kpis.wddm_spill_alert);
    assert!(snap.kpis.stuck_vram_alert);
    assert_eq!(snap.kpis.exposed_ports_count, 1);
    assert!(snap.trees.iter().any(|n| n.role == NodeRole::WslVm));
    assert!(snap
        .trees
        .iter()
        .any(|n| n.role == NodeRole::OllamaRunner && n.wddm_spill));
}

#[test]
fn plan_reap_dry_run_and_apply_false_never_terminate() {
    let orphan = make_proc(
        999_999,
        888_888,
        "node.exe",
        Some("node @modelcontextprotocol/server-memory"),
        12345,
        300,
    );
    let snap = build_snapshot(
        std::slice::from_ref(&orphan),
        std::slice::from_ref(&orphan),
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );
    let plan = plan_reap(&snap, &ReapConfig::default());
    assert!(plan.dry_run);
    assert_eq!(plan.candidates.len(), 1);
    assert!(plan.terminated.is_empty());

    let exec_dry = execute_reap(&snap, &ReapConfig::default());
    assert!(exec_dry.dry_run);
    assert_eq!(exec_dry.candidates.len(), 1);
    assert!(exec_dry.terminated.is_empty());
}

#[test]
fn current_process_identity_mismatch_and_exclusion_never_signal() {
    // Even if a guard regresses, the lowest-level API refuses to signal self.
    let id = current_process_identity(std::process::id()).unwrap();
    let stale = ProcessIdentity {
        creation_time_raw: id.creation_time_raw.wrapping_add(1),
        ..id
    };
    let outcome = terminate_tree_checked(&[stale], &[]);
    assert_eq!(outcome.skipped_toctou, vec![stale]);
    assert!(outcome.terminated.is_empty());
    let me = localtop_core::process::collect_processes()
        .into_iter()
        .find(|p| p.pid == id.pid)
        .unwrap();
    let outcome = terminate_tree_checked(&[id], &[me.name]);
    assert!(outcome.terminated.is_empty());
    assert_eq!(outcome.protected.len() + outcome.skipped_toctou.len(), 1);
}

#[cfg(windows)]
#[test]
fn live_windows_collect_processes_reads_current_process_peb_and_memory() {
    let self_pid = std::process::id();
    let procs = localtop_core::process::collect_processes();
    let me = procs
        .iter()
        .find(|p| p.pid == self_pid)
        .expect("current test process must appear in Toolhelp snapshot");
    assert!(me.creation_time_raw > 0);
    assert!(me.rss_bytes > 0);
    assert!(!me.vm_read_denied, "self PEB read should succeed");
    assert!(
        me.cmdline_raw
            .as_deref()
            .unwrap_or("")
            .contains("classifier_tests"),
        "expected cmdline to contain test binary name, got {:?}",
        me.cmdline_raw
    );
}

#[test]
fn os_daemon_ports_filtered_and_exposed_warnings_scoped_to_ai_and_dev() {
    let node_orphan = make_proc(
        5001,
        9999,
        "node.exe",
        Some("node @modelcontextprotocol/server-http"),
        1_000,
        300,
    );
    let ports = vec![
        PortBinding {
            port: 135,
            local_addr: "0.0.0.0".to_string(),
            protocol: "tcp".to_string(),
            pid: 1864,
            process_name: "svchost.exe".to_string(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 445,
            local_addr: "0.0.0.0".to_string(),
            protocol: "tcp".to_string(),
            pid: 4,
            process_name: "System".to_string(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 49664,
            local_addr: "::".to_string(),
            protocol: "tcp".to_string(),
            pid: 1524,
            process_name: "lsass.exe".to_string(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 57621,
            local_addr: "0.0.0.0".to_string(),
            protocol: "tcp".to_string(),
            pid: 19228,
            process_name: "Spotify.exe".to_string(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 35535,
            local_addr: "0.0.0.0".to_string(),
            protocol: "tcp".to_string(),
            pid: 5001,
            process_name: "node.exe".to_string(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
        PortBinding {
            port: 3000,
            local_addr: "0.0.0.0".to_string(),
            protocol: "tcp".to_string(),
            pid: 6001,
            process_name: "node.exe".to_string(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        },
    ];

    let snap = build_snapshot(
        std::slice::from_ref(&node_orphan),
        std::slice::from_ref(&node_orphan),
        &ports,
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );

    let port_nums: Vec<u16> = snap.ports.iter().map(|p| p.port).collect();
    assert!(!port_nums.contains(&135), "svchost port must be filtered");
    assert!(!port_nums.contains(&445), "System port must be filtered");
    assert!(!port_nums.contains(&49664), "lsass port must be filtered");
    assert!(
        port_nums.contains(&57621),
        "third-party app port stays visible in ports"
    );
    assert!(port_nums.contains(&35535));
    assert!(port_nums.contains(&3000));

    assert!(
        snap.warnings.iter().all(|w| !w.contains("Spotify")),
        "Spotify must not generate AI exposed-port warnings: {:?}",
        snap.warnings
    );
    assert!(
        snap.warnings.iter().any(|w| w.contains("35535")),
        "exposed orphan MCP port must warn: {:?}",
        snap.warnings
    );
    assert!(
        snap.warnings.iter().any(|w| w.contains("3000")),
        "exposed dev runtime node port must warn: {:?}",
        snap.warnings
    );
}

#[test]
fn inherited_marker_or_missing_identity_cannot_authorize_reap() {
    let mut generic = make_proc(200, 1, "python", Some("python report.py"), 42, 500);
    generic.env_markers.push("CODEX_SESSION_ID".into());
    let unknown = make_proc(201, 1, "node", Some("node mcp-server-filesystem"), 0, 500);
    let procs = vec![generic, unknown];
    let snapshot = build_snapshot(
        &procs,
        &procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );
    assert!(snapshot.orphans.is_empty());
}

fn sample(procs: &[RawProcess]) -> localtop_core::Snapshot {
    build_snapshot(
        procs,
        procs,
        &[],
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    )
}

#[test]
fn adapter_ownership_survives_wrapper_collapse() {
    for (name, cmd, agent) in [
        ("gemini", "gemini", AgentKind::GeminiCli),
        (
            "node.exe",
            r#""C:\Program Files\node.exe" "C:\tools\@google\gemini-cli\dist\index.js""#,
            AgentKind::GeminiCli,
        ),
        ("Windsurf.exe", "Windsurf.exe", AgentKind::Windsurf),
        ("cascade", "cascade", AgentKind::Windsurf),
        ("Code.exe", "Code.exe --mcp", AgentKind::VsCode),
        (
            "node",
            "node /extensions/saoudrizwan.claude-dev-3/dist/extension.js",
            AgentKind::Cline,
        ),
        (
            "node",
            "node /extensions/rooveterinaryinc.roo-cline-5/dist/extension.js",
            AgentKind::RooCode,
        ),
        ("LM Studio.exe", "LM Studio", AgentKind::LmStudio),
    ] {
        let parent = make_proc(100, 1, name, Some(cmd), 100, 600);
        let wrapper = make_proc(101, 100, "npx", Some("npx -y mcp-remote"), 110, 550);
        let worker = make_proc(102, 101, "node", Some("node mcp-remote"), 120, 500);
        let s = sample(&[parent, wrapper, worker]);
        assert!(s.orphans.is_empty(), "{cmd}");
        assert_eq!(s.trees.len(), 1, "{cmd}");
        let root = &s.trees[0];
        assert_eq!(root.agent, agent);
        assert!(is_immutable_exclusion(name, Some(cmd)).is_some());
        assert_eq!(root.children[0].agent, agent);
        assert_eq!(root.children[0].wrapper_pids, [101]);
        assert_eq!(root.children[0].role, NodeRole::McpServer);
        assert!(s.details[&102].lineage.contains("npx (101)"));
        assert_eq!(s.details[&102].ppid, 101);
    }
}

#[test]
fn live_editor_or_agent_name_cannot_override_a_recycled_pid() {
    for name in ["Windsurf.exe", "gemini", "Code.exe"] {
        let parent = make_proc(100, 1, name, Some(name), 500, 20);
        let worker = make_proc(101, 100, "node", Some("node mcp-server-github"), 100, 300);
        let s = sample(&[parent, worker]);
        assert_eq!(s.orphans.len(), 1);
        assert_eq!(s.orphans[0].pid, 101);
        assert!(s.orphans[0].evidence.iter().any(|e| e.contains("recycled")));
        assert!(s.protected.iter().any(|p| p.pid == 100));
    }
}

#[test]
fn desktop_gemini_and_free_text_are_not_agent_or_mcp_launches() {
    let mut desktop = make_proc(100, 1, "Gemini.exe", Some("Gemini.exe"), 1, 200);
    desktop.exe_path = Some("apps/Gemini/app-1.0/Gemini.exe".into());
    let generic = make_proc(
        101,
        1,
        "node",
        Some("node app.js --prompt @google/gemini-cli mcp-server-example"),
        2,
        200,
    );
    let s = sample(&[desktop, generic]);
    assert!(s.trees.is_empty() && s.orphans.is_empty());
}

#[test]
fn private_arguments_and_home_paths_are_absent_from_inspection_and_export() {
    let mut p = make_proc(
        100,
        1,
        "gemini",
        Some("gemini --prompt do-not-show --token private-value"),
        1,
        200,
    );
    p.cwd = Some("/home/private-user/private-project".into());
    let s = sample(&[p]);
    assert_eq!(s.details[&100].cwd, "~/\u{2026}");
    let rendered = format!("{:?} {}", s.details, serde_json::to_string(&s).unwrap());
    for secret in [
        "do-not-show",
        "private-value",
        "private-user",
        "private-project",
    ] {
        assert!(!rendered.contains(secret));
    }
}

#[test]
fn lm_studio_runner_is_not_double_counted_as_ollama() {
    let mut runner = make_proc(120, 1, "llama-server", Some("llama-server"), 1, 500);
    runner.exe_path = Some("/home/demo/.lmstudio/bin/llama-server".into());
    let s = sample(&[runner]);
    assert_eq!(s.trees.len(), 1);
    assert_eq!(s.trees[0].agent, AgentKind::LmStudio);
    assert!(s.orphans.is_empty());
}

#[test]
fn inference_server_owns_only_its_own_listeners() {
    let ps = [make_proc(100, 1, "llama-server", None, 50, 400)];
    let mut ports = localtop_core::collect_mock_snapshot().ports;
    ports.truncate(2);
    ports[0].pid = 100;
    let s = build_snapshot(
        &ps,
        &ps,
        &ports,
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );
    assert_eq!(s.inference[0].ports, vec![ports[0].port]);
    assert_eq!(s.trees[0].role, NodeRole::InferenceServer);
    assert!(s.trees[0].protection.is_some());
    assert_eq!(s.trees.len(), 1);
}

#[test]
fn cyclic_wrapper_chain_is_never_actionable() {
    let ps = [
        make_proc(100, 101, "mcp-server-test", None, 50, 400),
        make_proc(101, 100, "node", None, 50, 400),
    ];
    let cfg = ReapConfig::default();
    let s = build_snapshot(&ps, &ps, &[], &GpuSnapshot::default(), &cfg);
    assert!(plan_reap(&s, &cfg).candidates.is_empty());
    assert!(s.protected.iter().any(|p| p.pid == 100));
}
#[test]
fn unicode_preview_without_controls_or_credentials() {
    let text = sanitize_cmdline_preview("工具 /home/秘密/x --to\u{202e}ken=LEAK \x1b[31m🦀\n");
    assert!(text.contains("工具") && text.contains("🦀"));
    assert!(
        !text.contains("LEAK")
            && !text.contains("秘密")
            && !text.contains('\u{202e}')
            && !text.chars().any(char::is_control)
    );
    assert!(
        localtop_core::gpu::ollama::parse_iso8601_to_unix_secs("2025-01-02T03:04:5🦀").is_none()
    );
}
#[test]
fn schema_two_roundtrip() {
    let s = localtop_core::collect_mock_snapshot();
    let v = serde_json::to_value(&s).unwrap();
    assert_eq!(v["schema_version"], 2);
    assert_eq!(v["kpis"]["detached_mcp_count"], 0);
    assert!(v["gpu"]["ollama_models"][0]["context_length"].is_number());
    assert!(v.get("details").is_none());
    assert_eq!(
        serde_json::from_value::<localtop_core::Snapshot>(v).unwrap(),
        s
    );
}

#[test]
fn ollama_classifies_only_stable_children_and_never_guesses_between_models() {
    let mut ps = vec![
        make_proc(100, 1, "ollama.exe", Some("ollama serve"), 10, 100),
        make_proc(101, 100, "llama-server.exe", None, 20, 90),
        make_proc(102, 1, "llama-server", None, 30, 80),
    ];
    let ports = [(100, 11434), (101, 54276), (102, 8080)].map(|(pid, port)| PortBinding {
        pid,
        port,
        local_addr: "127.0.0.1".into(),
        protocol: "tcp".into(),
        process_name: "test".into(),
        exposed: false,
        owner_state: ProcessState::Active,
        agent: AgentKind::Unknown,
    });
    let mut gpu = localtop_core::collect_mock_snapshot().gpu;
    let classify = |first: &[RawProcess], second: &[RawProcess], gpu: &GpuSnapshot| {
        build_snapshot(first, second, &ports, gpu, &ReapConfig::default())
    };
    for model in &mut gpu.ollama_models {
        model.runner_pid = None;
    }
    assert!(gpu.ollama_models.len() > 1);
    assert!(classify(&ps, &ps, &gpu)
        .gpu
        .ollama_models
        .iter()
        .all(|m| m.runner_pid.is_none()));
    gpu.ollama_models.truncate(1);
    let s = classify(&ps, &ps, &gpu);
    assert_eq!(s.gpu.ollama_models[0].runner_pid, Some(101));
    assert_eq!(s.inference.len(), 1);
    assert_eq!(s.inference[0].pid, 102);
    assert_eq!(
        s.trees
            .iter()
            .filter(|n| n.pid == 101 && n.role == NodeRole::OllamaRunner)
            .count(),
        1
    );
    let mut stale = ps.clone();
    stale[1].creation_time_raw -= 1;
    assert_eq!(
        classify(&stale, &ps, &gpu).gpu.ollama_models[0].runner_pid,
        None
    );
    ps[0].creation_time_raw = 25;
    assert_eq!(
        classify(&ps, &ps, &gpu).gpu.ollama_models[0].runner_pid,
        None
    );
    ps[0].creation_time_raw = 10;
    ps[2].ppid = 100;
    assert_eq!(
        classify(&ps, &ps, &gpu).gpu.ollama_models[0].runner_pid,
        None
    );
}

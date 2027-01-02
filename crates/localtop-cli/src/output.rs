use std::fmt::Write as _;

use localtop_core::{
    AgentKind, CollapsedNode, NodeRole, ProcessState, ProtectionReason, ReapOutcome, Snapshot,
};

/// Format a byte count using binary IEC units (B, KiB, MiB, GiB).
pub fn fmt_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < GIB {
        let mib = b / MIB;
        if mib < 100.0 {
            format!("{mib:.1} MiB")
        } else {
            format!("{mib:.0} MiB")
        }
    } else {
        format!("{:.1} GiB", b / GIB)
    }
}

/// Format an optional byte count, returning `"—"` when unavailable.
/// Never displays `"0 MB"` or `"0 B"` for unknown metrics (e.g., macOS unified memory).
pub fn fmt_opt_bytes(bytes: Option<u64>) -> String {
    match bytes {
        Some(value) => fmt_bytes(value),
        None => "—".to_string(),
    }
}

/// Format a process age in seconds into a compact duration label.
pub fn fmt_age(age_secs: u64) -> String {
    if age_secs < 60 {
        format!("{age_secs}s")
    } else if age_secs < 3600 {
        let m = age_secs / 60;
        let s = age_secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m{s:02}s")
        }
    } else if age_secs < 86_400 {
        let h = age_secs / 3600;
        let m = (age_secs % 3600) / 60;
        format!("{h}h{m:02}m")
    } else {
        let d = age_secs / 86_400;
        let h = (age_secs % 86_400) / 3600;
        format!("{d}d{h:02}h")
    }
}

pub fn agent_label(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::ClaudeCode => "Claude Code",
        AgentKind::Codex => "Codex",
        AgentKind::Cursor => "Cursor",
        AgentKind::OpenCode => "OpenCode",
        AgentKind::GeminiCli => "Gemini CLI",
        AgentKind::Windsurf => "Windsurf / Cascade",
        AgentKind::VsCode => "VS Code",
        AgentKind::Cline => "Cline",
        AgentKind::RooCode => "Roo Code",
        AgentKind::LmStudio => "LM Studio",
        AgentKind::Unknown => "Unknown",
    }
}

pub fn state_label(state: ProcessState) -> &'static str {
    match state {
        ProcessState::Active => "ACTIVE",
        ProcessState::Duplicate => "DUP",
        ProcessState::Orphan => "ORPHAN",
        ProcessState::Detached => "DETACHED",
    }
}

pub fn role_label(role: NodeRole) -> &'static str {
    match role {
        NodeRole::AgentRoot => "root",
        NodeRole::Subagent => "subagent",
        NodeRole::McpServer => "mcp",
        NodeRole::Helper => "helper",
        NodeRole::WslVm => "vmmem",
        NodeRole::InferenceServer => "server",
        NodeRole::OllamaRunner => "ollama",
    }
}

pub fn reason_label(reason: &ProtectionReason) -> String {
    match reason {
        ProtectionReason::Detached => {
            "DETACHED: protected by default. Preview with localtop reap --include-detached. Requires --yes to apply".into()
        }
        ProtectionReason::LiveAncestor => "live ancestor".to_string(),
        ProtectionReason::ImmutableExclusion(rule) => format!("excluded: {rule}"),
        ProtectionReason::AccessDeniedFailClosed => "access denied (fail-closed)".to_string(),
        ProtectionReason::BelowMinAge => "below min age".to_string(),
        ProtectionReason::NoMcpSignature => "no MCP signature".to_string(),
        ProtectionReason::SystemOrElevated => "system/elevated".to_string(),
    }
}

pub fn fmt_wrapper_chain(chain: &[String]) -> String {
    if chain.is_empty() {
        "—".to_string()
    } else {
        chain.join(" -> ")
    }
}

pub fn fmt_ports(ports: &[u16]) -> String {
    if ports.is_empty() {
        "—".to_string()
    } else {
        ports
            .iter()
            .map(|p| format!(":{p}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn escape_md(text: &str) -> String {
    text.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn render_node_rows(out: &mut String, node: &CollapsedNode, depth: usize) {
    let indent = if depth == 0 {
        String::new()
    } else {
        format!("{}└─ ", "  ".repeat(depth.saturating_sub(1)))
    };

    let mut flags = Vec::new();
    if node.role == NodeRole::WslVm {
        flags.push("WSL2 vmmem".to_string());
    }
    if node.wddm_spill {
        let shared = fmt_opt_bytes(node.gpu_shared_bytes);
        flags.push(format!("SHARED GPU MEM ({shared})"));
    }
    if let Some(reason) = &node.protection {
        flags.push(reason_label(reason));
    }
    if !node.wrapper_chain.is_empty() {
        flags.push(format!("wrap: {}", fmt_wrapper_chain(&node.wrapper_chain)));
    }
    let notes = if flags.is_empty() {
        "—".to_string()
    } else {
        flags.join("; ")
    };

    let ram = format!(
        "{} + {}",
        fmt_bytes(node.rss_bytes),
        fmt_bytes(node.swap_bytes)
    );
    let _ = writeln!(
        out,
        "| {} | {} | {} | {}{} | {} | {} | {} | {} | {} |",
        node.pid,
        agent_label(node.agent),
        role_label(node.role),
        indent,
        escape_md(&node.display_name),
        state_label(node.state),
        ram,
        fmt_age(node.age_secs),
        fmt_ports(&node.ports),
        escape_md(&notes),
    );

    for child in &node.children {
        render_node_rows(out, child, depth + 1);
    }
}

/// Render a full snapshot as a clean, pasteable Markdown/text summary for GitHub issues.
pub fn render_once_table(snapshot: &Snapshot) -> String {
    let mut out = String::new();
    let mode = if snapshot.mock_mode { "MOCK" } else { "LIVE" };
    let _ = writeln!(
        out,
        "## localtop snapshot ({mode}) — {} @ {} (schema v{})",
        snapshot.platform, snapshot.timestamp_utc, snapshot.schema_version
    );
    out.push('\n');

    // KPIs
    let k = &snapshot.kpis;
    let total_ai = k.total_ai_rss_bytes.saturating_add(k.total_ai_swap_bytes);
    let vram_pair = match (k.vram_used_bytes, k.vram_total_bytes) {
        (Some(used), Some(total)) => format!("{} / {}", fmt_bytes(used), fmt_bytes(total)),
        (Some(used), None) => format!("{} / —", fmt_bytes(used)),
        (None, Some(total)) => format!("— / {}", fmt_bytes(total)),
        (None, None) => "—".to_string(),
    };
    let mut gpu_flags = Vec::new();
    if k.wddm_spill_alert {
        gpu_flags.push(format!(
            "SHARED GPU MEM ({})",
            fmt_bytes(k.wddm_spill_bytes)
        ));
    }
    if k.stuck_vram_alert {
        gpu_flags.push("STUCK-VRAM".to_string());
    }
    let gpu_status = if gpu_flags.is_empty() {
        "ok".to_string()
    } else {
        gpu_flags.join(", ")
    };

    out.push_str("### KPIs\n\n");
    out.push_str("| Metric | Value |\n| --- | --- |\n");
    if !snapshot.mock_mode && snapshot.platform != "linux" {
        let _ = writeln!(
            out,
            "| AI RAM (RSS) | {} (per-process swap unavailable) |",
            fmt_bytes(k.total_ai_rss_bytes)
        );
    } else {
        let _ = writeln!(
            out,
            "| AI RAM + Swap | {} (RSS {} + Swap {}) |",
            fmt_bytes(total_ai),
            fmt_bytes(k.total_ai_rss_bytes),
            fmt_bytes(k.total_ai_swap_bytes)
        );
    }
    let _ = writeln!(
        out,
        "| MCP Active / Duplicate / Orphans / Detached | {} / {} / {} / {} |",
        k.active_mcp_count, k.duplicate_mcp_count, k.orphan_mcp_count, k.detached_mcp_count
    );
    let _ = writeln!(
        out,
        "| Orphan Reclaimable | {} |",
        fmt_bytes(k.orphan_reclaimable_bytes)
    );
    let _ = writeln!(
        out,
        "| Ports Local / Exposed | {} / {} |",
        k.local_ports_count, k.exposed_ports_count
    );
    let _ = writeln!(out, "| GPU VRAM | {vram_pair} ({gpu_status}) |");
    let _ = writeln!(
        out,
        "| WSL2 vmmem | {} |",
        if k.wsl_vmmem_bytes > 0 {
            fmt_bytes(k.wsl_vmmem_bytes)
        } else {
            "—".to_string()
        }
    );
    out.push('\n');

    // Agent/MCP Tree
    out.push_str("### Agent & MCP Tree\n\n");
    if snapshot.trees.is_empty() {
        out.push_str("_No active agent or WSL2 VM trees detected._\n\n");
    } else {
        out.push_str(
            "| PID | Agent | Role | Process | State | RAM + Swap | Age | Ports | Notes |\n",
        );
        out.push_str("| ---: | --- | --- | --- | --- | ---: | ---: | --- | --- |\n");
        for root in &snapshot.trees {
            render_node_rows(&mut out, root, 0);
        }
        out.push('\n');
    }

    // Orphans
    out.push_str("### Verified Orphans (Reap Candidates)\n\n");
    if snapshot.orphans.is_empty() {
        out.push_str("_No verified orphan MCP processes._\n\n");
    } else {
        out.push_str(
            "| PID | Agent | Process | Wrapper Chain | RAM + Swap | Age | Ports | Evidence |\n",
        );
        out.push_str("| ---: | --- | --- | --- | ---: | ---: | --- | --- |\n");
        for node in &snapshot.orphans {
            let ram = format!(
                "{} + {}",
                fmt_bytes(node.rss_bytes),
                fmt_bytes(node.swap_bytes)
            );
            let evidence = if node.evidence.is_empty() {
                "—".to_string()
            } else {
                node.evidence.join("; ")
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                node.pid,
                agent_label(node.agent),
                escape_md(&node.display_name),
                escape_md(&fmt_wrapper_chain(&node.wrapper_chain)),
                ram,
                fmt_age(node.age_secs),
                fmt_ports(&node.ports),
                escape_md(&evidence),
            );
        }
        out.push('\n');
    }

    // Ports
    out.push_str("### Listening Ports\n\n");
    if snapshot.ports.is_empty() {
        out.push_str("_No AI/dev listening ports detected._\n\n");
    } else {
        out.push_str("| Proto | Address | Port | PID | Process | Agent | State | Flag |\n");
        out.push_str("| --- | --- | ---: | ---: | --- | --- | --- | --- |\n");
        for port in &snapshot.ports {
            let flag = if port.exposed { "EXPOSED" } else { "local" };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                port.protocol,
                port.local_addr,
                port.port,
                port.pid,
                escape_md(&port.process_name),
                agent_label(port.agent),
                state_label(port.owner_state),
                flag,
            );
        }
        out.push('\n');
    }

    if let Some(mem) = &snapshot.system_memory {
        let _ = writeln!(out, "- {}", mem.summary());
    }
    for s in &snapshot.inference {
        let _ = writeln!(out, "- {}", s.summary());
    }
    // GPU & Ollama
    out.push_str("### GPU & Ollama\n\n");
    if snapshot.gpu.devices.is_empty() {
        out.push_str("_No GPU device telemetry reported (VRAM: —)._\n\n");
    } else {
        out.push_str("| Device | Backend | VRAM Used / Total | Util | Temp | Honesty Note |\n");
        out.push_str("| --- | --- | ---: | ---: | ---: | --- |\n");
        for dev in &snapshot.gpu.devices {
            let vram = format!(
                "{} / {}",
                fmt_opt_bytes(dev.used_vram_bytes),
                fmt_opt_bytes(dev.total_vram_bytes)
            );
            let util = dev
                .utilization_pct
                .map_or_else(|| "—".to_string(), |u| format!("{u}%"));
            let temp = dev
                .temperature_c
                .map_or_else(|| "—".to_string(), |t| format!("{t}°C"));
            let note = dev.honesty_note.as_deref().unwrap_or("—");
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} |",
                escape_md(&dev.name),
                escape_md(&dev.backend),
                vram,
                util,
                temp,
                escape_md(note),
            );
        }
        out.push('\n');
    }

    let spill_procs: Vec<_> = snapshot
        .gpu
        .per_process
        .iter()
        .filter(|p| p.wddm_spill)
        .collect();
    if !spill_procs.is_empty() {
        out.push_str("WDDM shared GPU memory (possible VRAM pressure):\n");
        for proc_gpu in spill_procs {
            let _ = writeln!(
                out,
                "- PID {}: dedicated {} | shared {} | **SHARED GPU MEM**",
                proc_gpu.pid,
                fmt_opt_bytes(proc_gpu.dedicated_bytes),
                fmt_opt_bytes(proc_gpu.shared_bytes),
            );
        }
        out.push('\n');
    }

    if !snapshot.gpu.ollama_reachable {
        out.push_str("Ollama: unreachable (http://127.0.0.1:11434/api/ps)\n\n");
    } else if snapshot.gpu.ollama_models.is_empty() {
        out.push_str("Ollama: reachable, no models loaded.\n\n");
    } else {
        out.push_str(
            "| Model | Size | VRAM | CPU | GPU % | Context | Runner PID | Status | Alert |\n",
        );
        out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |\n");
        for model in &snapshot.gpu.ollama_models {
            let pid = model
                .runner_pid
                .map_or_else(|| "—".to_string(), |p| p.to_string());
            let status = model.status.as_deref().unwrap_or("loaded");
            let alert = if model.stuck_vram { "STUCK-VRAM" } else { "ok" };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {:.0}% | {} | {} | {} | {} |",
                escape_md(&model.name),
                fmt_bytes(model.size_bytes),
                fmt_bytes(model.size_vram_bytes),
                fmt_bytes(model.size_cpu_bytes),
                model.gpu_pct,
                model
                    .context_length
                    .map_or_else(|| "—".into(), |n| n.to_string()),
                pid,
                escape_md(status),
                alert,
            );
        }
        out.push('\n');
    }

    // Protected summary
    if !snapshot.protected.is_empty() {
        out.push_str("### Protected Processes (Fail-Closed)\n\n");
        out.push_str("| PID | Process | Reason | RAM | Ports |\n");
        out.push_str("| ---: | --- | --- | ---: | --- |\n");
        for p in &snapshot.protected {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                p.pid,
                escape_md(&p.name),
                escape_md(&reason_label(&p.reason)),
                fmt_bytes(p.rss_bytes),
                fmt_ports(&p.ports),
            );
        }
        out.push('\n');
    }

    // Warnings
    if !snapshot.warnings.is_empty() {
        out.push_str("### Warnings\n\n");
        for warning in &snapshot.warnings {
            let _ = writeln!(out, "- {warning}");
        }
    }

    out
}

/// Render a ReapOutcome (dry-run or apply) as a clear Markdown/text report.
pub fn render_reap_table(outcome: &ReapOutcome) -> String {
    let mut out = String::new();
    let mode = if outcome.dry_run { "DRY-RUN" } else { "APPLY" };
    let _ = writeln!(out, "## localtop reap ({mode})\n");

    let _ = writeln!(out, "- Candidates: {}", outcome.candidates.len());
    let _ = writeln!(out, "- Protected: {}", outcome.protected.len());
    let _ = writeln!(
        out,
        "- Signals sent: {}\n- Confirmed exits: {}",
        outcome.signals_sent.len(),
        outcome.terminated.len()
    );
    let _ = writeln!(out, "- Skipped (TOCTOU): {}", outcome.skipped_toctou.len());
    let _ = writeln!(
        out,
        "- Estimated RSS + swap: {}",
        fmt_bytes(outcome.estimated_bytes)
    );
    let _ = writeln!(out, "- Errors: {}\n", outcome.errors.len());

    out.push_str("### Orphan Candidates\n\n");
    if outcome.candidates.is_empty() {
        out.push_str("_No orphan MCP candidates eligible for cleanup._\n\n");
    } else {
        out.push_str(
            "| PID | Agent | Process | RAM + Swap | Age | Wrappers | Ports | Origin Evidence |\n",
        );
        out.push_str("| ---: | --- | --- | ---: | ---: | --- | --- | --- |\n");
        for cand in &outcome.candidates {
            let ram = format!(
                "{} + {}",
                fmt_bytes(cand.rss_bytes),
                fmt_bytes(cand.swap_bytes)
            );
            let wrappers = if cand.wrapper_pids.is_empty() {
                "—".to_string()
            } else {
                cand.wrapper_pids
                    .iter()
                    .map(|p| p.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let evidence = if cand.evidence.is_empty() {
                "—".to_string()
            } else {
                cand.evidence.join("; ")
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                cand.identity.pid,
                agent_label(cand.agent),
                escape_md(&cand.display_name),
                ram,
                fmt_age(cand.age_secs),
                wrappers,
                fmt_ports(&cand.ports),
                escape_md(&evidence),
            );
        }
        out.push('\n');
    }

    out.push_str("### Protected Summary\n\n");
    if outcome.protected.is_empty() {
        out.push_str("_None recorded._\n\n");
    } else {
        out.push_str("| PID | Process | Reason | RAM | Ports |\n");
        out.push_str("| ---: | --- | --- | ---: | --- |\n");
        for p in &outcome.protected {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                p.pid,
                escape_md(&p.name),
                escape_md(&reason_label(&p.reason)),
                fmt_bytes(p.rss_bytes),
                fmt_ports(&p.ports),
            );
        }
        out.push('\n');
    }

    for id in &outcome.signals_sent {
        if !outcome.terminated.contains(id) {
            let _ = writeln!(out, "- PID {}: exit unconfirmed", id.pid);
        }
    }
    if !outcome.terminated.is_empty() {
        out.push_str("### Confirmed Exits\n\n");
        for id in &outcome.terminated {
            let _ = writeln!(
                out,
                "- PID {} (creation_time_raw={})",
                id.pid, id.creation_time_raw
            );
        }
        out.push('\n');
    }

    if !outcome.skipped_toctou.is_empty() {
        out.push_str("### Skipped (Anti-TOCTOU)\n\n");
        for id in &outcome.skipped_toctou {
            let _ = writeln!(
                out,
                "- PID {} (creation_time_raw={})",
                id.pid, id.creation_time_raw
            );
        }
        out.push('\n');
    }

    if !outcome.errors.is_empty() {
        out.push_str("### Errors\n\n");
        for err in &outcome.errors {
            let _ = writeln!(out, "- {err}");
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use localtop_core::{
        GpuDeviceInfo, GpuSnapshot, KpiSummary, ProcessIdentity, ProtectedSummary, ReapCandidate,
        SCHEMA_VERSION,
    };

    #[test]
    fn fmt_opt_bytes_uses_em_dash_for_none() {
        assert_eq!(fmt_opt_bytes(None), "—");
        assert_eq!(fmt_opt_bytes(Some(0)), "0 B");
        assert_eq!(fmt_opt_bytes(Some(512)), "512 B");
        assert_eq!(fmt_opt_bytes(Some(2048)), "2.0 KiB");
        assert_eq!(fmt_opt_bytes(Some(250 * 1024 * 1024)), "250 MiB");
        assert_eq!(fmt_opt_bytes(Some(1_610_612_736)), "1.5 GiB");
    }

    #[test]
    fn fmt_age_compact_units() {
        assert_eq!(fmt_age(0), "0s");
        assert_eq!(fmt_age(42), "42s");
        assert_eq!(fmt_age(120), "2m");
        assert_eq!(fmt_age(125), "2m05s");
        assert_eq!(fmt_age(3660), "1h01m");
        assert_eq!(fmt_age(90_000), "1d01h");
    }

    #[test]
    fn render_once_table_shows_em_dash_for_unknown_vram() {
        let snap = Snapshot {
            inference: vec![],
            system_memory: None,
            details: Default::default(),
            schema_version: SCHEMA_VERSION,
            timestamp_utc: "2026-12-30T12:00:00Z".to_string(),
            platform: "macos".to_string(),
            mock_mode: true,
            kpis: KpiSummary::default(),
            trees: vec![],
            orphans: vec![],
            protected: vec![],
            ports: vec![],
            gpu: GpuSnapshot {
                devices: vec![GpuDeviceInfo {
                    name: "Apple Silicon".to_string(),
                    backend: "macos-unified".to_string(),
                    total_vram_bytes: None,
                    used_vram_bytes: None,
                    utilization_pct: None,
                    temperature_c: None,
                    honesty_note: Some("Unified memory VRAM unavailable without root.".to_string()),
                }],
                ..GpuSnapshot::default()
            },
            warnings: vec![],
        };

        let rendered = render_once_table(&snap);
        assert!(rendered.contains("| GPU VRAM | — (ok) |"));
        assert!(rendered.contains("| Apple Silicon | macos-unified | — / — |"));
        assert!(!rendered.contains("0 MB"));
        assert!(!rendered.contains("0 MiB"));
    }

    #[test]
    fn render_reap_table_contains_evidence_and_toctou_sections() {
        let outcome = ReapOutcome {
            dry_run: false,
            candidates: vec![ReapCandidate {
                identity: ProcessIdentity {
                    pid: 4200,
                    creation_time_raw: 999,
                },
                display_name: "mcp-server-fs".to_string(),
                agent: AgentKind::ClaudeCode,
                rss_bytes: 120 * 1024 * 1024,
                swap_bytes: 80 * 1024 * 1024,
                age_secs: 600,
                evidence: vec![
                    "dead parent".to_string(),
                    "CLAUDE_CODE_SESSION_ID".to_string(),
                ],
                wrapper_pids: vec![4199],
                ports: vec![],
                cmdline_preview: "node mcp-server-fs".to_string(),
            }],
            protected: vec![ProtectedSummary {
                pid: 1000,
                name: "Code.exe".to_string(),
                reason: ProtectionReason::ImmutableExclusion("code".to_string()),
                rss_bytes: 300 * 1024 * 1024,
                ports: vec![],
            }],
            signals_sent: vec![ProcessIdentity {
                pid: 4200,
                creation_time_raw: 999,
            }],
            terminated: vec![ProcessIdentity {
                pid: 4200,
                creation_time_raw: 999,
            }],
            skipped_toctou: vec![ProcessIdentity {
                pid: 4300,
                creation_time_raw: 111,
            }],
            errors: vec![],
            estimated_bytes: 200 * 1024 * 1024,
        };

        let rendered = render_reap_table(&outcome);
        assert!(rendered.contains("## localtop reap (APPLY)"));
        assert!(rendered.contains("dead parent; CLAUDE_CODE_SESSION_ID"));
        assert!(rendered.contains("excluded: code"));
        assert!(rendered.contains("Skipped (Anti-TOCTOU)"));
        assert!(rendered.contains("Estimated RSS + swap: 200 MiB"));
    }
}

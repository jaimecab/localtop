use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use localtop_core::gpu::linux_drm::parse_fdinfo_vram_bytes;
use localtop_core::gpu::macos::{apple_silicon_device_info, MACOS_VRAM_HONESTY_NOTE};
use localtop_core::gpu::ollama::{collect_ollama_at, parse_iso8601_to_unix_secs};
use localtop_core::gpu::windows_pdh::{aggregate_pdh_samples, parse_pdh_gpu_instance_pid};
use localtop_core::mock::build_mock_snapshot;
use localtop_core::model::{
    AgentKind, CollapsedNode, NodeRole, ProcessState, RawProcess, SCHEMA_VERSION,
};

const MIB: u64 = 1024 * 1024;
const SPILL_THRESHOLD: u64 = 250 * MIB;

fn make_raw_proc(pid: u32, name: &str, cmdline: &str) -> RawProcess {
    RawProcess {
        pid,
        ppid: 1,
        name: name.to_string(),
        exe_path: None,
        cmdline: Some(cmdline.to_string()),
        cmdline_raw: Some(cmdline.to_string()),
        cwd: None,
        env_markers: Vec::new(),
        start_time_secs: 0,
        creation_time_raw: 1000 + pid as u64,
        age_secs: 600,
        rss_bytes: 128 * MIB,
        swap_bytes: 0,
        vm_read_denied: false,
        is_wsl_vmmem: false,
    }
}

#[test]
fn pdh_instance_pid_parsing() {
    assert_eq!(
        parse_pdh_gpu_instance_pid("pid_9452_luid_0x00000000_0x00012EBD_phys_0"),
        Some(9452)
    );
    assert_eq!(
        parse_pdh_gpu_instance_pid("PID_42_luid_0x00000000_0x0000A1B2_phys_1"),
        Some(42)
    );
    assert_eq!(parse_pdh_gpu_instance_pid("pid_777"), Some(777));
    assert_eq!(parse_pdh_gpu_instance_pid("pid_0_luid_0x0"), None);
    assert_eq!(parse_pdh_gpu_instance_pid("pid_abc_luid_0x0"), None);
    assert_eq!(
        parse_pdh_gpu_instance_pid("luid_0x00000000_0x00012EBD"),
        None
    );
    assert_eq!(parse_pdh_gpu_instance_pid(""), None);
}

#[test]
fn pdh_aggregation_sums_multi_luid_and_flags_spill() {
    let dedicated = vec![
        (
            "pid_9452_luid_0x00000000_0x00012EBD_phys_0".to_string(),
            400 * MIB,
        ),
        (
            "pid_9452_luid_0x00000000_0x00012EBE_phys_0".to_string(),
            150 * MIB,
        ),
        (
            "pid_5100_luid_0x00000000_0x00012EBD_phys_0".to_string(),
            200 * MIB,
        ),
        ("malformed_instance".to_string(), 999 * MIB),
    ];
    let shared = vec![
        (
            "pid_9452_luid_0x00000000_0x00012EBD_phys_0".to_string(),
            150 * MIB,
        ),
        (
            "pid_9452_luid_0x00000000_0x00012EBE_phys_0".to_string(),
            101 * MIB,
        ), // sum 251 MiB > 250 MiB
        (
            "pid_5100_luid_0x00000000_0x00012EBD_phys_0".to_string(),
            250 * MIB,
        ), // exactly 250 MiB -> NOT spill
    ];

    let agg = aggregate_pdh_samples(&dedicated, &shared, SPILL_THRESHOLD);
    assert_eq!(agg.len(), 2);

    let p5100 = agg.iter().find(|p| p.pid == 5100).unwrap();
    assert_eq!(p5100.dedicated_bytes, Some(200 * MIB));
    assert_eq!(p5100.shared_bytes, Some(250 * MIB));
    assert!(!p5100.wddm_spill);

    let p9452 = agg.iter().find(|p| p.pid == 9452).unwrap();
    assert_eq!(p9452.dedicated_bytes, Some(550 * MIB));
    assert_eq!(p9452.shared_bytes, Some(251 * MIB));
    assert!(p9452.wddm_spill);
}

#[cfg(windows)]
#[test]
fn pdh_live_smoke_windows_english_counter() {
    let result = localtop_core::gpu::windows_pdh::collect_pdh_gpu_memory(SPILL_THRESHOLD);
    assert!(
        result.is_ok(),
        "Expected PdhAddEnglishCounterW query to succeed on Windows: {:?}",
        result.err()
    );
}

#[test]
fn ollama_parses_stopping_stuck_vram_and_correlates_runner() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().unwrap();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req_buf = [0u8; 512];
        let _ = stream.read(&mut req_buf);

        let body = r#"{
            "models": [
                {
                    "name": "qwen3.8:27b",
                    "size": 17179869184,
                    "size_vram": 6199181312,
                    "expires_at": "2099-01-01T00:00:00Z",
                    "status": "Running"
                },
                {
                    "name": "llama3.2:8b",
                    "size": 5033164800,
                    "size_vram": 1488977920,
                    "expires_at": "2099-01-01T00:00:00Z",
                    "status": "Stopping..."
                },
                {
                    "name": "expired-model:7b",
                    "size": 4294967296,
                    "size_vram": 1073741824,
                    "expires_at": "2020-01-01T00:00:00Z"
                }
            ]
        }"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(resp.as_bytes()).unwrap();
    });

    let processes = vec![
        make_raw_proc(4001, "ollama.exe", "ollama.exe serve"),
        make_raw_proc(
            4100,
            "ollama_llama_server.exe",
            "ollama runner --model llama3.2:8b --ctx-size 8192",
        ),
        make_raw_proc(
            4200,
            "llama-server.exe",
            "llama-server --model qwen3.8:27b --ctx-size 32768",
        ),
        make_raw_proc(4300, "ollama.exe", "ollama runner --model expired-model:7b"),
    ];

    let url = format!("http://{addr}/api/ps");
    let (reachable, models) = collect_ollama_at(&url, &processes);
    server.join().unwrap();

    assert!(reachable);
    assert_eq!(models.len(), 3);

    let qwen = &models[0];
    assert_eq!(qwen.name, "qwen3.8:27b");
    assert_eq!(qwen.size_cpu_bytes, 17_179_869_184u64 - 6_199_181_312u64);
    assert!(qwen.gpu_pct > 36.0 && qwen.gpu_pct < 36.2);
    assert!(!qwen.stuck_vram);
    // Standalone llama.cpp is not an Ollama runner. Never guess by process order.
    assert_eq!(qwen.runner_pid, None);
    assert_eq!(qwen.context_length, None);

    let llama = &models[1];
    assert_eq!(llama.name, "llama3.2:8b");
    assert!(llama.stuck_vram, "Stopping... status must flag stuck_vram");
    assert_eq!(llama.runner_pid, Some(4100));

    let expired = &models[2];
    assert_eq!(expired.name, "expired-model:7b");
    assert!(
        expired.stuck_vram,
        "Past expires_at with size_vram > 0 must flag stuck_vram"
    );
    assert_eq!(expired.runner_pid, Some(4300));
}

#[test]
fn ollama_connection_refused_returns_false_fast() {
    // Bind and immediately drop to obtain an unused ephemeral port.
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://127.0.0.1:{port}/api/ps");
    let (reachable, models) = collect_ollama_at(&url, &[]);
    assert!(!reachable);
    assert!(models.is_empty());
}

#[test]
fn ollama_slow_server_times_out_under_500ms() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().unwrap();

    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            thread::sleep(Duration::from_millis(550));
            let _ =
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\n{\"models\":[]}");
        }
    });

    let url = format!("http://{addr}/api/ps");
    let start = Instant::now();
    let (reachable, models) = collect_ollama_at(&url, &[]);
    let elapsed = start.elapsed();

    assert!(!reachable);
    assert!(models.is_empty());
    assert!(
        elapsed < Duration::from_millis(500),
        "Expected timeout under 500ms, got {elapsed:?}"
    );
    let _ = server.join();
}

#[test]
fn iso8601_parser_handles_offsets_and_fractional_seconds() {
    assert_eq!(parse_iso8601_to_unix_secs("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_iso8601_to_unix_secs("1970-01-01T02:00:00.123456+02:00"),
        Some(0)
    );
    assert_eq!(
        parse_iso8601_to_unix_secs("1970-01-01T00:00:00-01:00"),
        Some(3600)
    );
    assert_eq!(parse_iso8601_to_unix_secs("not-a-timestamp"), None);
}

#[test]
fn linux_fdinfo_parser_handles_units_and_missing() {
    let kib = "pos:\t0\ndrm-memory-vram:\t12345 KiB\n";
    assert_eq!(parse_fdinfo_vram_bytes(kib), Some(12345 * 1024));

    let mib = "drm-resident-vram0:\t512 MiB\ndrm-resident-vram1:\t256 MiB\n";
    assert_eq!(parse_fdinfo_vram_bytes(mib), Some(768 * 1024 * 1024));

    let bytes = "drm-memory-vram:\t4096 B\n";
    assert_eq!(parse_fdinfo_vram_bytes(bytes), Some(4096));

    // When both memory and resident appear, prefer drm-memory-vram (no double counting).
    let both = "drm-memory-vram:\t100 MiB\ndrm-resident-vram:\t100 MiB\n";
    assert_eq!(parse_fdinfo_vram_bytes(both), Some(100 * 1024 * 1024));

    let missing = "pos:\t0\nflags:\t02000002\ndrm-driver:\tamdgpu\n";
    assert_eq!(parse_fdinfo_vram_bytes(missing), None);
}

#[test]
fn macos_device_info_honesty_contract_never_zero() {
    let dev = apple_silicon_device_info("Apple Silicon GPU (Unified Memory)");
    assert_eq!(dev.total_vram_bytes, None);
    assert_eq!(dev.used_vram_bytes, None);
    assert_eq!(dev.honesty_note.as_deref(), Some(MACOS_VRAM_HONESTY_NOTE));
    assert!(MACOS_VRAM_HONESTY_NOTE.contains('—'));
    assert_ne!(dev.total_vram_bytes, Some(0));
    assert_ne!(dev.used_vram_bytes, Some(0));
}

fn walk_trees<'a>(node: &'a CollapsedNode, out: &mut Vec<&'a CollapsedNode>) {
    out.push(node);
    for child in &node.children {
        walk_trees(child, out);
    }
}

#[test]
fn mock_snapshot_invariants_and_opsec() {
    let snap = build_mock_snapshot();

    assert_eq!(snap.schema_version, SCHEMA_VERSION);
    assert!(snap.mock_mode);
    assert!(!snap.trees.is_empty());
    assert_eq!(snap.orphans.len(), 14);
    assert!(!snap.protected.is_empty());
    assert!(!snap.ports.is_empty());
    assert!(!snap.warnings.is_empty());

    // All 4 agents must be represented.
    let mut all_tree_nodes = Vec::new();
    for root in &snap.trees {
        walk_trees(root, &mut all_tree_nodes);
    }
    for agent in [
        AgentKind::ClaudeCode,
        AgentKind::Codex,
        AgentKind::Cursor,
        AgentKind::OpenCode,
    ] {
        assert!(
            all_tree_nodes.iter().any(|n| n.agent == agent),
            "Missing agent {agent:?} in mock trees"
        );
    }

    // Exact KPI math consistency.
    let tree_rss_non_wsl: u64 = all_tree_nodes
        .iter()
        .filter(|n| n.role != NodeRole::WslVm)
        .map(|n| n.rss_bytes)
        .sum();
    let tree_swap_non_wsl: u64 = all_tree_nodes
        .iter()
        .filter(|n| n.role != NodeRole::WslVm)
        .map(|n| n.swap_bytes)
        .sum();
    let orphan_rss: u64 = snap.orphans.iter().map(|n| n.rss_bytes).sum();
    let orphan_swap: u64 = snap.orphans.iter().map(|n| n.swap_bytes).sum();
    let wsl_bytes: u64 = all_tree_nodes
        .iter()
        .filter(|n| n.role == NodeRole::WslVm)
        .map(|n| n.rss_bytes + n.swap_bytes)
        .sum();

    assert_eq!(snap.kpis.total_ai_rss_bytes, tree_rss_non_wsl + orphan_rss);
    assert_eq!(
        snap.kpis.total_ai_swap_bytes,
        tree_swap_non_wsl + orphan_swap
    );
    assert_eq!(snap.kpis.orphan_mcp_count, snap.orphans.len());
    assert_eq!(snap.kpis.orphan_reclaimable_bytes, orphan_rss + orphan_swap);
    assert_eq!(snap.kpis.wsl_vmmem_bytes, wsl_bytes);
    assert!(snap.kpis.wsl_vmmem_bytes > 0);

    let active_mcp = all_tree_nodes
        .iter()
        .filter(|n| n.role == NodeRole::McpServer && n.state == ProcessState::Active)
        .count();
    let dup_mcp = all_tree_nodes
        .iter()
        .filter(|n| n.role == NodeRole::McpServer && n.state == ProcessState::Duplicate)
        .count();
    assert_eq!(snap.kpis.active_mcp_count, active_mcp);
    assert_eq!(snap.kpis.duplicate_mcp_count, dup_mcp);
    assert!(dup_mcp >= 2);

    let local_ports = snap.ports.iter().filter(|p| !p.exposed).count();
    let exposed_ports = snap.ports.iter().filter(|p| p.exposed).count();
    assert_eq!(snap.kpis.local_ports_count, local_ports);
    assert_eq!(snap.kpis.exposed_ports_count, exposed_ports);
    assert!(exposed_ports >= 1);

    assert_eq!(
        snap.kpis.vram_total_bytes,
        snap.gpu.devices[0].total_vram_bytes
    );
    assert_eq!(
        snap.kpis.vram_used_bytes,
        snap.gpu.devices[0].used_vram_bytes
    );
    assert!(snap.kpis.wddm_spill_alert);
    assert!(snap.kpis.stuck_vram_alert);
    assert_eq!(snap.gpu.wddm_spill_count, 1);
    assert_eq!(snap.gpu.stuck_vram_count, 1);
    let expected_spill_bytes: u64 = snap
        .gpu
        .per_process
        .iter()
        .filter(|p| p.wddm_spill)
        .filter_map(|p| p.shared_bytes)
        .sum();
    assert_eq!(snap.kpis.wddm_spill_bytes, expected_spill_bytes);

    // Basic OPSEC check on serialized JSON: no real user profile paths or emails.
    let json = serde_json::to_string(&snap).unwrap().to_ascii_lowercase();
    assert!(!json.contains("c:\\\\users\\\\"));
    assert!(!json.contains("/users/"));
    assert!(!json.contains("/home/"));
    assert!(!json.contains("@gmail."));
    assert!(!json.contains("@outlook."));
    assert!(!json.contains("@icloud."));
}

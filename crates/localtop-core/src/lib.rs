mod adapters;
pub mod classify;
mod detached;
pub mod gpu;
pub mod inference;
pub mod inspect;
pub mod mock;
pub mod model;
pub mod net;
pub mod process;
pub mod reap;

pub use model::*;

/// Collect a live system snapshot using a double-snapshot stability check.
pub fn collect_snapshot(config: &ReapConfig) -> Snapshot {
    collect_with_options(config, false)
}

pub fn collect_with_options(config: &ReapConfig, probe_lm: bool) -> Snapshot {
    let first = process::collect_processes();
    if config.double_snapshot_delay_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(
            config.double_snapshot_delay_ms,
        ));
    }
    let second = process::collect_processes();
    let ports = net::ports_for_snapshot(&second);
    let gpu = gpu::collect_gpu(&second, config.wddm_spill_threshold_bytes);
    let mut snapshot = classify::build_snapshot(&first, &second, &ports, &gpu, config);
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        snapshot.system_memory = gpu::macos::memory();
    }
    detached::refine(&mut snapshot);
    inference::probe(&mut snapshot.inference, &ports);
    if let Some(pid) = probe_lm
        .then(|| adapters::lm_listener(&ports, &second))
        .flatten()
    {
        if let Some(count) = adapters::model_count("http://127.0.0.1:1234/v1/models") {
            annotate_server(&mut snapshot.trees, pid, count);
        }
    }
    snapshot
}

fn annotate_server(nodes: &mut [CollapsedNode], pid: u32, count: usize) {
    for node in nodes {
        if node.pid == pid {
            node.display_name.push_str(&format!(" ({count} models)"));
            node.evidence
                .push(format!("LM Studio API reported {count} models"));
            return;
        }
        annotate_server(&mut node.children, pid, count);
    }
}

/// Read-only status path. No inference probes, deliberate delay or cleanup handles.
pub fn status_kpis() -> KpiSummary {
    let first = process::collect_processes();
    let second = process::collect_processes();
    let ports = net::ports_for_snapshot(&second);
    let mut s = classify::build_snapshot(
        &first,
        &second,
        &ports,
        &GpuSnapshot::default(),
        &ReapConfig::default(),
    );
    detached::refine(&mut s);
    s.kpis
}

/// Return a deterministic mock snapshot for CI, demos, and non-GPU environments.
pub fn collect_mock_snapshot() -> Snapshot {
    mock::build_mock_snapshot()
}

/// Build a non-destructive reap plan from an existing snapshot.
pub fn plan_reap(snapshot: &Snapshot, config: &ReapConfig) -> ReapOutcome {
    reap::plan_reap(snapshot, config)
}

/// Execute a reap plan (dry-run when `config.apply == false`, anti-TOCTOU termination otherwise).
pub fn execute_reap(snapshot: &Snapshot, config: &ReapConfig) -> ReapOutcome {
    reap::execute_reap(snapshot, config)
}

/// Terminate a specific set of target process identities with anti-TOCTOU and exclusion checks.
pub fn terminate_tree_checked(
    targets: &[ProcessIdentity],
    excluded_names: &[String],
) -> ReapOutcome {
    reap::terminate_tree_checked(targets, excluded_names)
}

fn loopback_only(url: &str) -> bool {
    url.strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.split_once('/'))
        .is_some_and(|(port, _)| {
            port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok_and(|n| n > 0)
        })
}

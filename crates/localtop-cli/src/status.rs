use localtop_core::{GpuSnapshot, KpiSummary, ReapConfig};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Workers may block inside OS or GPU drivers. Only this one-shot CLI path uses
/// a deadline, and no snapshot from it can be passed to the reaper.
fn live() -> Option<KpiSummary> {
    let end = Instant::now() + Duration::from_millis(90);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let first = localtop_core::process::collect_processes();
        let second = localtop_core::process::collect_processes();
        let ports = localtop_core::net::ports_for_snapshot(&second);
        let k = localtop_core::classify::build_snapshot(
            &first,
            &second,
            &ports,
            &GpuSnapshot::default(),
            &ReapConfig::default(),
        )
        .kpis;
        let _ = tx.send(k);
    });
    let (gt, gr) = mpsc::channel::<GpuSnapshot>();
    std::thread::spawn(move || {
        let gpu = GpuSnapshot {
            #[cfg(any(windows, target_os = "linux"))]
            devices: localtop_core::gpu::nvml::collect_nvml(false).devices,
            ..Default::default()
        };
        let _ = gt.send(gpu);
    });
    let left = || end.saturating_duration_since(Instant::now());
    let mut k = rx.recv_timeout(left()).ok()?;

    let gpu = gr.recv_timeout(left()).unwrap_or_default();
    let gpu_k =
        localtop_core::classify::build_snapshot(&[], &[], &[], &gpu, &ReapConfig::default()).kpis;

    k.vram_used_bytes = gpu_k.vram_used_bytes;
    k.vram_total_bytes = gpu_k.vram_total_bytes;
    Some(k)
}

pub fn render(mock: bool, json: bool, tmux: bool) -> String {
    let result = if mock {
        Some(localtop_core::collect_mock_snapshot().kpis)
    } else {
        live()
    };
    let text = match &result {
        Some(k) => {
            let vram = match (k.vram_used_bytes, k.vram_total_bytes) {
                (Some(u), Some(t)) => format!(
                    "{:.1}/{:.1}G",
                    u as f64 / 1073741824.,
                    t as f64 / 1073741824.
                ),
                _ => "—".to_string(),
            };
            format!(
                "localtop {}a/{}o | {vram} VRAM | {} exp",
                k.active_mcp_count, k.orphan_mcp_count, k.exposed_ports_count
            )
        }
        None => "localtop unavailable".into(),
    };
    if json {
        serde_json::json!({"text": text,"class":if result.is_some() {"localtop"}else{"unavailable"},
            "active":result.as_ref().map(|k|k.active_mcp_count),
            "orphans":result.as_ref().map(|k|k.orphan_mcp_count),
            "exposed":result.as_ref().map(|k|k.exposed_ports_count),
            "vram_used_bytes":result.as_ref().and_then(|k|k.vram_used_bytes),
            "vram_total_bytes":result.as_ref().and_then(|k|k.vram_total_bytes)})
        .to_string()
    } else if tmux {
        format!("#[fg=cyan]{text}#[default]")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_formats() {
        let short = render(true, false, false);
        assert_eq!(short, "localtop 4a/14o | 7.2/8.0G VRAM | 1 exp");
        let value: serde_json::Value = serde_json::from_str(&render(true, true, false)).unwrap();
        assert_eq!(value["text"], short);
        assert_eq!(value["orphans"], 14);
        assert!(render(true, false, true).ends_with("#[default]"));
    }
}

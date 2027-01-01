pub mod linux_drm;
pub mod macos;
pub mod nvml;
pub mod ollama;
pub mod windows_pdh;

use crate::model::{GpuSnapshot, RawProcess};

#[cfg(any(windows, target_os = "linux"))]
pub fn status_devices() -> Vec<crate::GpuDeviceInfo> {
    let devices = nvml::collect_nvml(false).devices;
    #[cfg(target_os = "linux")]
    let devices = {
        let mut extra = linux_drm::collect_at(
            std::path::Path::new("/sys/class/drm"),
            None,
            !devices.is_empty(),
        )
        .0;
        extra.extend(devices);
        extra
    };
    devices
}

/// Collect GPU device metrics, per-process VRAM usage, and Ollama runner status.
pub fn collect_gpu(processes: &[RawProcess], wddm_spill_threshold_bytes: u64) -> GpuSnapshot {
    #[cfg(target_os = "windows")]
    let (devices, per_process) = {
        let per_process =
            windows_pdh::collect_pdh_gpu_memory(wddm_spill_threshold_bytes).unwrap_or_default();
        let sample = nvml::collect_nvml(!per_process.is_empty());
        (sample.devices, per_process)
    };

    #[cfg(target_os = "linux")]
    let (devices, per_process) = {
        let _ = wddm_spill_threshold_bytes;
        let sample = nvml::collect_nvml(false);
        let (mut devices, mut usage) = linux_drm::collect_at(
            std::path::Path::new("/sys/class/drm"),
            Some(std::path::Path::new("/proc")),
            !sample.devices.is_empty(),
        );
        devices.extend(sample.devices);
        for n in sample.per_process {
            if let Some(row) = usage.iter_mut().find(|r| r.pid == n.pid) {
                row.dedicated_bytes = row
                    .dedicated_bytes
                    .zip(n.dedicated_bytes)
                    .map(|(a, b)| a.saturating_add(b));
                row.source = "drm-fdinfo+nvml".into();
            } else {
                usage.push(n);
            }
        }
        (devices, usage)
    };

    #[cfg(target_os = "macos")]
    let (devices, per_process) = {
        let _ = wddm_spill_threshold_bytes;
        (
            macos::collect_macos_gpu(),
            Vec::<crate::model::GpuProcessUsage>::new(),
        )
    };

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let (devices, per_process) = {
        let _ = wddm_spill_threshold_bytes;
        (Vec::new(), Vec::new())
    };

    let (ollama_reachable, ollama_models) = ollama::collect_ollama(processes);
    let wddm_spill_count = per_process.iter().filter(|p| p.wddm_spill).count();
    let stuck_vram_count = ollama_models.iter().filter(|m| m.stuck_vram).count();

    GpuSnapshot {
        devices,
        per_process,
        ollama_reachable,
        ollama_models,
        wddm_spill_count,
        stuck_vram_count,
    }
}

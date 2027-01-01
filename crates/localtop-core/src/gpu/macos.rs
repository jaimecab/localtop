use crate::model::GpuDeviceInfo;

/// Honesty notice displayed on macOS unified memory GPUs where per-process VRAM
/// cannot be read without elevated privileges.
pub const MACOS_VRAM_HONESTY_NOTE: &str =
    "Per-process VRAM unavailable (—). System RAM includes non-GPU use.";

/// Build an honest `GpuDeviceInfo` for Apple Silicon / macOS unified memory.
///
/// Always keeps `total_vram_bytes` and `used_vram_bytes` as `None` (never `Some(0)`).
pub fn apple_silicon_device_info(name: &str) -> GpuDeviceInfo {
    GpuDeviceInfo {
        name: name.to_string(),
        backend: "metal-unified".to_string(),
        total_vram_bytes: None,
        used_vram_bytes: None,
        utilization_pct: None,
        temperature_c: None,
        honesty_note: Some(MACOS_VRAM_HONESTY_NOTE.to_string()),
    }
}

#[cfg(target_os = "macos")]
pub fn collect_macos_gpu() -> Vec<GpuDeviceInfo> {
    let label = if cfg!(target_arch = "aarch64") {
        "Apple Silicon GPU (Unified Memory)"
    } else {
        "macOS GPU"
    };
    vec![apple_silicon_device_info(label)]
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct SystemMemory {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_total_bytes: u64,
}
impl SystemMemory {
    pub fn summary(&self) -> String {
        let gib = 1073741824.;
        format!(
            "Unified RAM {:.0}% in use · swap {:.1}/{:.1} GiB",
            100. * self.total_bytes.saturating_sub(self.available_bytes) as f64
                / self.total_bytes.max(1) as f64,
            self.swap_used_bytes as f64 / gib,
            self.swap_total_bytes as f64 / gib
        )
    }
}
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn memory() -> Option<SystemMemory> {
    let mut s = sysinfo::System::new();
    s.refresh_memory();
    (s.total_memory() > 0).then(|| SystemMemory {
        total_bytes: s.total_memory(),
        available_bytes: s.available_memory(),
        swap_used_bytes: s.used_swap(),
        swap_total_bytes: s.total_swap(),
    })
}
#[test]
fn unified_system_usage_is_separate_from_vram() {
    let m = SystemMemory {
        total_bytes: 32,
        available_bytes: 8,
        swap_used_bytes: 1 << 30,
        swap_total_bytes: 2 << 30,
    };
    assert_eq!(m.summary(), "Unified RAM 75% in use · swap 1.0/2.0 GiB");
}

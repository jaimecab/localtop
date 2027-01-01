#[cfg(any(target_os = "windows", target_os = "linux"))]
mod impl_nvml {
    #[cfg(target_os = "linux")]
    use std::collections::BTreeMap;

    use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
    #[cfg(target_os = "linux")]
    use nvml_wrapper::enums::device::UsedGpuMemory;
    use nvml_wrapper::Nvml;

    use crate::model::{GpuDeviceInfo, GpuProcessUsage};

    const WINDOWS_WDDM_HONESTY_NOTE: &str =
        "NVML device usage can include driver reservations. WDDM PDH per-process totals may count shared surfaces twice.";

    pub struct NvmlSample {
        pub devices: Vec<GpuDeviceInfo>,
        pub per_process: Vec<GpuProcessUsage>,
    }

    pub fn collect_nvml(has_pdh_backend: bool) -> NvmlSample {
        let nvml = match Nvml::init() {
            Ok(n) => n,
            Err(_) => {
                return NvmlSample {
                    devices: Vec::new(),
                    per_process: Vec::new(),
                };
            }
        };

        let device_count = match nvml.device_count() {
            Ok(c) => c,
            Err(_) => {
                return NvmlSample {
                    devices: Vec::new(),
                    per_process: Vec::new(),
                };
            }
        };

        let backend = if cfg!(target_os = "windows") && has_pdh_backend {
            "nvml+pdh-wddm".to_string()
        } else {
            "nvml".to_string()
        };

        let honesty_note = if cfg!(target_os = "windows") {
            Some(WINDOWS_WDDM_HONESTY_NOTE.to_string())
        } else {
            None
        };

        let mut devices = Vec::with_capacity(device_count as usize);
        #[cfg(target_os = "linux")]
        let mut by_pid: BTreeMap<u32, Option<u64>> = BTreeMap::new();

        for idx in 0..device_count {
            let Ok(device) = nvml.device_by_index(idx) else {
                continue;
            };

            let name = device
                .name()
                .unwrap_or_else(|_| format!("NVIDIA GPU #{idx}"));
            let mem = device.memory_info().ok();
            let util = device.utilization_rates().ok();
            let temp = device.temperature(TemperatureSensor::Gpu).ok();

            devices.push(GpuDeviceInfo {
                name,
                backend: backend.clone(),
                total_vram_bytes: mem.as_ref().map(|m| m.total),
                used_vram_bytes: mem.as_ref().map(|m| m.used),
                utilization_pct: util.as_ref().map(|u| u.gpu),
                temperature_c: temp,
                honesty_note: honesty_note.clone(),
            });

            #[cfg(target_os = "linux")]
            {
                let mut record = |pid: u32, mem_usage: UsedGpuMemory| {
                    let entry = by_pid.entry(pid).or_insert(None);
                    if let UsedGpuMemory::Used(bytes) = mem_usage {
                        *entry = Some(entry.unwrap_or(0).saturating_add(bytes));
                    }
                };

                if let Ok(procs) = device.running_compute_processes() {
                    for p in procs {
                        record(p.pid, p.used_gpu_memory);
                    }
                }
                if let Ok(procs) = device.running_graphics_processes() {
                    for p in procs {
                        record(p.pid, p.used_gpu_memory);
                    }
                }
            }
        }

        #[cfg(target_os = "linux")]
        let per_process = by_pid
            .into_iter()
            .map(|(pid, dedicated_bytes)| GpuProcessUsage {
                source: "nvml".into(),
                pid,
                dedicated_bytes,
                shared_bytes: None,
                wddm_spill: false,
            })
            .collect();

        #[cfg(not(target_os = "linux"))]
        let per_process = Vec::new();

        NvmlSample {
            devices,
            per_process,
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub use impl_nvml::{collect_nvml, NvmlSample};

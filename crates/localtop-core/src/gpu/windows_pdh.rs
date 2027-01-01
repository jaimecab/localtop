use std::collections::BTreeMap;

use crate::model::GpuProcessUsage;

/// Parse the PID from a Windows PDH `\GPU Process Memory(*)` instance string.
///
/// Typical format: `pid_9452_luid_0x00000000_0x00012EBD_phys_0`.
pub fn parse_pdh_gpu_instance_pid(instance_name: &str) -> Option<u32> {
    let trimmed = instance_name.trim();
    if trimmed.len() < 5 {
        return None;
    }
    let prefix = &trimmed[..4];
    if !prefix.eq_ignore_ascii_case("pid_") {
        return None;
    }
    let rest = &trimmed[4..];
    let digits_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits_end == 0 {
        return None;
    }
    let pid = rest[..digits_end].parse::<u32>().ok()?;
    if pid == 0 {
        return None;
    }
    Some(pid)
}

/// Aggregate raw PDH Dedicated and Shared usage samples across LUIDs/engines per PID.
///
/// Sets `wddm_spill = true` when a process's summed shared GPU memory strictly exceeds
/// `spill_threshold_bytes`.
pub fn aggregate_pdh_samples(
    dedicated: &[(String, u64)],
    shared: &[(String, u64)],
    spill_threshold_bytes: u64,
) -> Vec<GpuProcessUsage> {
    let mut by_pid: BTreeMap<u32, (Option<u64>, Option<u64>)> = BTreeMap::new();

    for (instance, bytes) in dedicated {
        if let Some(pid) = parse_pdh_gpu_instance_pid(instance) {
            let entry = by_pid.entry(pid).or_insert((None, None));
            entry.0 = Some(entry.0.unwrap_or(0).saturating_add(*bytes));
        }
    }

    for (instance, bytes) in shared {
        if let Some(pid) = parse_pdh_gpu_instance_pid(instance) {
            let entry = by_pid.entry(pid).or_insert((None, None));
            entry.1 = Some(entry.1.unwrap_or(0).saturating_add(*bytes));
        }
    }

    by_pid
        .into_iter()
        .map(|(pid, (dedicated_bytes, shared_bytes))| {
            let wddm_spill = shared_bytes.unwrap_or(0) > spill_threshold_bytes;
            GpuProcessUsage {
                source: "pdh".into(),
                pid,
                dedicated_bytes,
                shared_bytes,
                wddm_spill,
            }
        })
        .collect()
}

#[cfg(windows)]
mod win_impl {
    use super::aggregate_pdh_samples;
    use crate::model::GpuProcessUsage;
    use std::ptr;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW, PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
        PDH_FMT_LARGE, PDH_MORE_DATA,
    };

    const PDH_NO_DATA: u32 = 0x8000_07D5;
    const DEDICATED_COUNTER_PATH: &str = r"\GPU Process Memory(*)\Dedicated Usage";
    const SHARED_COUNTER_PATH: &str = r"\GPU Process Memory(*)\Shared Usage";
    const MAX_RESIZE_ATTEMPTS: usize = 5;

    struct PdhQueryGuard(isize);

    impl Drop for PdhQueryGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: `self.0` was returned by `PdhOpenQueryW` and is closed once on drop.
                unsafe {
                    let _ = PdhCloseQuery(self.0);
                }
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn counter_name(buffer: &[u64], ptr: *const u16) -> Option<String> {
        let offset = (ptr as usize).checked_sub(buffer.as_ptr() as usize)?;
        if !offset.is_multiple_of(2) {
            return None;
        }
        // SAFETY: the initialized, aligned buffer is borrowed for the entire slice.
        let units =
            unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u16>(), buffer.len() * 4) };
        let tail = units.get(offset / 2..)?;
        let end = tail.iter().take(4096).position(|&x| x == 0)?;
        Some(String::from_utf16_lossy(&tail[..end]))
    }

    fn read_counter_array(counter: isize) -> Result<Vec<(String, u64)>, String> {
        let mut buf_size: u32 = 0;
        let mut item_count: u32 = 0;

        // Initial sizing query.
        // SAFETY: Passing null buffer with size 0 queries the required buffer size.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_LARGE,
                &mut buf_size,
                &mut item_count,
                ptr::null_mut(),
            )
        };

        if status == PDH_NO_DATA || (status == ERROR_SUCCESS && item_count == 0) {
            return Ok(Vec::new());
        }
        if status != PDH_MORE_DATA && status != ERROR_SUCCESS {
            return Err(format!(
                "PdhGetFormattedCounterArrayW size query failed: 0x{status:08X}"
            ));
        }

        for _ in 0..MAX_RESIZE_ATTEMPTS {
            let needed_bytes =
                (buf_size as usize).max(std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
            // Use u64 backing storage to guarantee 8-byte alignment for pointers and i64 fields.
            let word_count = needed_bytes.div_ceil(std::mem::size_of::<u64>());
            let mut buffer: Vec<u64> = vec![0u64; word_count];
            let mut actual_size: u32 = (buffer.len() * std::mem::size_of::<u64>()) as u32;
            item_count = 0;

            let item_ptr = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            // SAFETY: `buffer` is properly aligned (8 bytes) and sized for `actual_size` bytes.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_LARGE,
                    &mut actual_size,
                    &mut item_count,
                    item_ptr,
                )
            };

            if status == PDH_MORE_DATA {
                buf_size = actual_size;
                continue;
            }
            if status == PDH_NO_DATA {
                return Ok(Vec::new());
            }
            if status != ERROR_SUCCESS {
                return Err(format!(
                    "PdhGetFormattedCounterArrayW failed: 0x{status:08X}"
                ));
            }

            let count = item_count as usize;
            let max_items = (buffer.len() * std::mem::size_of::<u64>())
                / std::mem::size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            let safe_count = count.min(max_items);

            // SAFETY: `PdhGetFormattedCounterArrayW` populated `safe_count` items in `buffer`.
            let items = unsafe { std::slice::from_raw_parts(item_ptr, safe_count) };
            let mut results = Vec::with_capacity(safe_count);
            for item in items {
                let cstatus = item.FmtValue.CStatus;
                if cstatus != PDH_CSTATUS_VALID_DATA && cstatus != PDH_CSTATUS_NEW_DATA {
                    continue;
                }
                // SAFETY: `PDH_FMT_LARGE` populates the `largeValue` variant of the union.
                let raw_val = unsafe { item.FmtValue.Anonymous.largeValue };
                let bytes = raw_val.max(0) as u64;
                // SAFETY: `szName` is either null or points into the trailing strings within `buffer`.
                let Some(name) = counter_name(&buffer, item.szName) else {
                    continue;
                };
                if !name.is_empty() {
                    results.push((name, bytes));
                }
            }
            return Ok(results);
        }

        Err("PdhGetFormattedCounterArrayW exceeded max resize attempts".to_string())
    }

    pub fn collect_pdh_gpu_memory(
        spill_threshold_bytes: u64,
    ) -> Result<Vec<GpuProcessUsage>, String> {
        let mut raw_query: isize = 0;
        // SAFETY: Null datasource opens real-time performance query.
        let status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut raw_query) };
        if status != ERROR_SUCCESS || raw_query == 0 {
            return Err(format!("PdhOpenQueryW failed: 0x{status:08X}"));
        }
        let query = PdhQueryGuard(raw_query);

        let dedicated_path = to_wide_null(DEDICATED_COUNTER_PATH);
        let shared_path = to_wide_null(SHARED_COUNTER_PATH);
        let mut dedicated_counter: isize = 0;
        let mut shared_counter: isize = 0;

        // SAFETY: Counter paths are valid NUL-terminated UTF-16 strings; `query.0` is valid.
        let d_status = unsafe {
            PdhAddEnglishCounterW(query.0, dedicated_path.as_ptr(), 0, &mut dedicated_counter)
        };
        if d_status != ERROR_SUCCESS {
            return Err(format!(
                "PdhAddEnglishCounterW(Dedicated Usage) failed: 0x{d_status:08X}"
            ));
        }

        // SAFETY: Counter path is valid NUL-terminated UTF-16 string; `query.0` is valid.
        let s_status =
            unsafe { PdhAddEnglishCounterW(query.0, shared_path.as_ptr(), 0, &mut shared_counter) };
        if s_status != ERROR_SUCCESS {
            return Err(format!(
                "PdhAddEnglishCounterW(Shared Usage) failed: 0x{s_status:08X}"
            ));
        }

        // SAFETY: `query.0` is an open query with at least one valid counter.
        let collect_status = unsafe { PdhCollectQueryData(query.0) };
        if collect_status != ERROR_SUCCESS {
            return Err(format!(
                "PdhCollectQueryData failed: 0x{collect_status:08X}"
            ));
        }

        let dedicated = read_counter_array(dedicated_counter)?;
        let shared = read_counter_array(shared_counter)?;

        Ok(aggregate_pdh_samples(
            &dedicated,
            &shared,
            spill_threshold_bytes,
        ))
    }
}

#[cfg(windows)]
pub use win_impl::collect_pdh_gpu_memory;

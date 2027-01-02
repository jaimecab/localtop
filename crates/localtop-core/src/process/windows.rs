use crate::model::{ProcessIdentity, RawProcess};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::time::{SystemTime, UNIX_EPOCH};
use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, TerminateProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ,
};

/// 100-ns intervals between 1601-01-01 (FILETIME epoch) and 1970-01-01 (Unix epoch).
const FILETIME_UNIX_EPOCH_DIFF: u64 = 116_444_736_000_000_000;
const MAX_CMDLINE_BYTES: usize = 64 * 1024;

// Offsets inside 64-bit Windows PEB and RTL_USER_PROCESS_PARAMETERS.
const PEB_PROCESS_PARAMETERS_OFFSET: usize = 0x20;
const PARAMS_CURRENT_DIR_DOS_PATH_OFFSET: usize = 0x38;
const PARAMS_COMMAND_LINE_OFFSET: usize = 0x70;

struct HandleGuard(HANDLE);

impl HandleGuard {
    fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn as_raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct ProcessBasicInfo64 {
    exit_status: i32,
    _pad0: u32,
    peb_base_address: u64,
    affinity_mask: u64,
    base_priority: i32,
    _pad1: u32,
    unique_process_id: u64,
    inherited_from_unique_process_id: u64,
}

#[repr(C)]
#[derive(Default)]
struct UnicodeString64 {
    length: u16,
    maximum_length: u16,
    _pad: u32,
    buffer: u64,
}

fn current_filetime_raw() -> u64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = dur
        .as_secs()
        .saturating_mul(10_000_000)
        .saturating_add(u64::from(dur.subsec_nanos() / 100));
    FILETIME_UNIX_EPOCH_DIFF.saturating_add(ticks)
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

fn utf16_slice_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn query_creation_time(handle: HANDLE) -> Option<u64> {
    let mut creation: FILETIME = unsafe { zeroed() };
    let mut exit: FILETIME = unsafe { zeroed() };
    let mut kernel: FILETIME = unsafe { zeroed() };
    let mut user: FILETIME = unsafe { zeroed() };
    let ok = unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        None
    } else {
        let raw = filetime_to_u64(creation);
        if raw == 0 {
            None
        } else {
            Some(raw)
        }
    }
}

fn query_exe_path(handle: HANDLE) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    loop {
        let mut size = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) };
        if ok != 0 {
            return Some(String::from_utf16_lossy(&buf[..size as usize]));
        }
        if buf.len() >= 32_768 {
            return None;
        }
        buf.resize(buf.len() * 2, 0);
    }
}

fn working_set(handle: HANDLE) -> u64 {
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { zeroed() };
    pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe { K32GetProcessMemoryInfo(handle, &mut pmc, pmc.cb) };
    if ok == 0 {
        return 0;
    }
    // PagefileUsage measures committed memory. Subtracting the working set
    // cannot tell us how many pages were actually swapped out.
    pmc.WorkingSetSize as u64
}

fn read_remote_bytes(handle: HANDLE, addr: u64, len: usize) -> Option<Vec<u8>> {
    if addr == 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let mut bytes_read: usize = 0;
    let ok = unsafe {
        ReadProcessMemory(
            handle,
            addr as usize as *const c_void,
            buf.as_mut_ptr() as *mut c_void,
            len,
            &mut bytes_read,
        )
    };
    if ok == 0 || bytes_read < len {
        None
    } else {
        Some(buf)
    }
}

fn read_remote_u64(handle: HANDLE, addr: u64) -> Option<u64> {
    let bytes = read_remote_bytes(handle, addr, size_of::<u64>())?;
    Some(u64::from_ne_bytes(bytes.try_into().ok()?))
}

fn read_remote_unicode_string(handle: HANDLE, field_addr: u64, max_bytes: usize) -> Option<String> {
    let raw = read_remote_bytes(handle, field_addr, size_of::<UnicodeString64>())?;
    let length = u16::from_ne_bytes([raw[0], raw[1]]) as usize;
    let buffer = u64::from_ne_bytes(raw[8..16].try_into().ok()?);

    if buffer == 0 || length == 0 || length > max_bytes || !length.is_multiple_of(2) {
        return None;
    }

    let data = read_remote_bytes(handle, buffer, length)?;
    let units: Vec<u16> = data
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_ne_bytes)
        .collect();
    let s = String::from_utf16_lossy(&units);
    let trimmed = s.trim_end_matches('\0');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

struct PebDetails {
    cmdline: Option<String>,
    cwd: Option<String>,
}

fn read_peb_details(handle: HANDLE) -> Option<PebDetails> {
    // Only reliable for native 64-bit host layout.
    if size_of::<usize>() != 8 {
        return None;
    }

    let mut pbi = ProcessBasicInfo64::default();
    let mut return_len: u32 = 0;
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessBasicInformation,
            &mut pbi as *mut ProcessBasicInfo64 as *mut c_void,
            size_of::<ProcessBasicInfo64>() as u32,
            &mut return_len,
        )
    };
    if status < 0 || pbi.peb_base_address == 0 {
        return None;
    }

    let params_addr = read_remote_u64(
        handle,
        pbi.peb_base_address
            .checked_add(PEB_PROCESS_PARAMETERS_OFFSET as u64)?,
    )?;
    if params_addr == 0 || params_addr.checked_add(4096).is_none() {
        return None;
    }

    let cmdline = read_remote_unicode_string(
        handle,
        params_addr + PARAMS_COMMAND_LINE_OFFSET as u64,
        MAX_CMDLINE_BYTES,
    );
    let cwd = read_remote_unicode_string(
        handle,
        params_addr + PARAMS_CURRENT_DIR_DOS_PATH_OFFSET as u64,
        MAX_CMDLINE_BYTES,
    );

    Some(PebDetails { cmdline, cwd })
}

pub fn collect_processes() -> Vec<RawProcess> {
    let now_ft = current_filetime_raw();
    let snapshot_handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    let Some(snapshot) = HandleGuard::new(snapshot_handle) else {
        return Vec::new();
    };

    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;

    if unsafe { Process32FirstW(snapshot.as_raw(), &mut entry) } == 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    loop {
        let pid = entry.th32ProcessID;
        let ppid = entry.th32ParentProcessID;
        let name = super::printable(&utf16_slice_to_string(&entry.szExeFile));

        if pid != 0 {
            let name_lower = name.to_ascii_lowercase();
            let is_wsl_vmmem = matches!(
                name_lower.as_str(),
                "vmmem" | "vmmemwsl" | "vmmem.exe" | "vmmemwsl.exe"
            );

            let mut creation_time_raw = 0u64;
            let mut start_time_secs = 0u64;
            let mut age_secs = 0u64;
            let mut exe_path = None;
            let mut rss_bytes = 0u64;

            let mut vm_read_denied = false;
            let mut cmdline_raw = None;
            let mut cwd = None;

            if let Some(limited) =
                HandleGuard::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
            {
                if let Some(ct) = query_creation_time(limited.as_raw()) {
                    creation_time_raw = ct;
                    start_time_secs = ct.saturating_sub(FILETIME_UNIX_EPOCH_DIFF) / 10_000_000;
                    age_secs = now_ft.saturating_sub(ct) / 10_000_000;
                }
                exe_path = query_exe_path(limited.as_raw());
                rss_bytes = working_set(limited.as_raw());
            } else {
                vm_read_denied = true;
            }

            if !vm_read_denied {
                if let Some(vm_handle) = HandleGuard::new(unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, 0, pid)
                }) {
                    if let Some(details) = read_peb_details(vm_handle.as_raw()) {
                        cmdline_raw = details.cmdline;
                        cwd = details.cwd;
                        if cmdline_raw.is_none() {
                            vm_read_denied = true;
                        }
                    } else {
                        vm_read_denied = true;
                    }
                } else {
                    vm_read_denied = true;
                }
            }

            let cmdline_raw = cmdline_raw
                .as_deref()
                .map(super::launch_prefix)
                .map(str::to_owned);
            out.push(RawProcess {
                pid,
                ppid,
                name,
                exe_path,
                cmdline: cmdline_raw.clone(),
                cmdline_raw,
                cwd,
                env_markers: Vec::new(),
                start_time_secs,
                creation_time_raw,
                age_secs,
                rss_bytes,
                swap_bytes: 0,
                vm_read_denied,
                is_wsl_vmmem,
            });
        }

        if unsafe { Process32NextW(snapshot.as_raw(), &mut entry) } == 0 {
            break;
        }
    }

    out
}

pub fn current_process_identity(pid: u32) -> Option<ProcessIdentity> {
    if pid == 0 {
        return None;
    }
    let handle =
        HandleGuard::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
    let creation_time_raw = query_creation_time(handle.as_raw())?;
    Some(ProcessIdentity {
        pid,
        creation_time_raw,
    })
}

pub(super) fn terminate_checked(target: ProcessIdentity) -> Result<bool, String> {
    let pid = target.pid;
    if pid == 0 || pid == 4 {
        return Err(format!("refusing to terminate protected system PID {pid}"));
    }
    let handle = HandleGuard::new(unsafe {
        OpenProcess(
            PROCESS_TERMINATE
                | PROCESS_QUERY_LIMITED_INFORMATION
                | windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    })
    .ok_or_else(|| {
        format!(
            "OpenProcess(PROCESS_TERMINATE, {pid}) failed: {}",
            std::io::Error::last_os_error()
        )
    })?;
    if query_creation_time(handle.as_raw()) != Some(target.creation_time_raw) {
        return Err("Process identity changed".into());
    }
    let ok = unsafe { TerminateProcess(handle.as_raw(), 1) };
    if ok == 0 {
        Err(format!(
            "TerminateProcess({pid}) failed: {}",
            std::io::Error::last_os_error()
        ))
    } else {
        // SAFETY: this is the same open, verified process handle used above.
        Ok(unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(handle.as_raw(), 250)
        } == windows_sys::Win32::Foundation::WAIT_OBJECT_0)
    }
}

use crate::model::{ProcessIdentity, RawProcess};
use crate::process::extract_env_markers_from_keys;
use std::time::{SystemTime, UNIX_EPOCH};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub fn collect_processes() -> Vec<RawProcess> {
    let mut sys = System::new();
    let refresh = ProcessRefreshKind::nothing()
        .with_memory()
        .with_exe(UpdateKind::OnlyIfNotSet)
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .with_cwd(UpdateKind::OnlyIfNotSet)
        .with_environ(UpdateKind::OnlyIfNotSet);
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut out = Vec::new();
    for (pid, proc_info) in sys.processes() {
        let pid_u32 = pid.as_u32();
        let ppid = proc_info.parent().map(|p| p.as_u32()).unwrap_or(0);
        let name = proc_info.name().to_string_lossy().into_owned();
        let exe_path = proc_info.exe().map(|p| p.to_string_lossy().into_owned());
        let cmd_parts: Vec<String> = proc_info
            .cmd()
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        let cmdline_raw = if cmd_parts.is_empty() {
            None
        } else {
            Some(cmd_parts.join(" "))
        };
        let cwd = proc_info.cwd().map(|p| p.to_string_lossy().into_owned());

        let env_keys: Vec<String> = proc_info
            .environ()
            .iter()
            .map(|s| {
                let text = s.to_string_lossy();
                text.split('=').next().unwrap_or("").to_string()
            })
            .collect();
        let env_markers = extract_env_markers_from_keys(env_keys.iter().map(String::as_str));

        let start_time_secs = proc_info.start_time();
        let age_secs = now_secs.saturating_sub(start_time_secs);

        // macOS does not expose reliable per-process swap via sysinfo without elevated privileges.
        let rss_bytes = proc_info.memory();
        let vm_read_denied = cmdline_raw.is_none() && exe_path.is_none() && pid_u32 > 1;
        let name_lower = name.to_ascii_lowercase();
        let is_wsl_vmmem = matches!(name_lower.as_str(), "vmmem" | "vmmemwsl");

        let cmdline_raw = cmdline_raw
            .as_deref()
            .map(super::launch_prefix)
            .map(str::to_owned);
        out.push(RawProcess {
            pid: pid_u32,
            ppid,
            name,
            exe_path,
            cmdline: cmdline_raw.clone(),
            cmdline_raw,
            cwd,
            env_markers,
            start_time_secs,
            creation_time_raw: start_time_secs,
            age_secs,
            rss_bytes,
            swap_bytes: 0,
            vm_read_denied,
            is_wsl_vmmem,
        });
    }

    out
}

pub fn current_process_identity(pid: u32) -> Option<ProcessIdentity> {
    let mut sys = System::new();
    let target = Pid::from_u32(pid);
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing(),
    );
    let proc_info = sys.process(target)?;
    Some(ProcessIdentity {
        pid,
        creation_time_raw: proc_info.start_time(),
    })
}

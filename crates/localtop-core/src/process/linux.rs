use crate::process::extract_env_markers_from_keys;

/// Parsed subset of `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcStat {
    pub pid: u32,
    pub comm: String,
    pub state: char,
    pub ppid: u32,
    pub starttime_ticks: u64,
}

/// Parse `/proc/<pid>/stat`, safely handling process names (`comm`) containing spaces or parens.
pub fn parse_proc_stat(content: &str) -> Option<ProcStat> {
    let trimmed = content.trim();
    let open_paren = trimmed.find('(')?;
    let close_paren = trimmed.rfind(')')?;
    if close_paren <= open_paren {
        return None;
    }

    let pid = trimmed[..open_paren].trim().parse::<u32>().ok()?;
    let comm = trimmed[open_paren + 1..close_paren].to_string();
    let rest = trimmed[close_paren + 1..].trim();
    let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
    // fields[0] = state (field 3), fields[1] = ppid (field 4), fields[19] = starttime (field 22).
    if fields.len() < 20 {
        return None;
    }

    let state = fields[0].chars().next()?;
    let ppid = fields[1].parse::<u32>().ok()?;
    let starttime_ticks = fields[19].parse::<u64>().ok()?;

    Some(ProcStat {
        pid,
        comm,
        state,
        ppid,
        starttime_ticks,
    })
}

/// Parse a kB field such as `VmRSS` or `VmSwap` from `/proc/<pid>/status`.
pub fn parse_proc_status_kb(content: &str, key: &str) -> Option<u64> {
    let prefix = format!("{key}:");
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(&prefix) {
            let num_str = rest.split_ascii_whitespace().next()?;
            return num_str.parse::<u64>().ok();
        }
    }
    None
}

/// Extract ONLY known agent marker KEY names from NUL-delimited `/proc/<pid>/environ` bytes.
/// Environment values are never returned or stored.
pub fn parse_environ_markers(bytes: &[u8]) -> Vec<String> {
    let mut keys = Vec::new();
    for entry in bytes.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let key_bytes = match entry.iter().position(|&b| b == b'=') {
            Some(eq) => &entry[..eq],
            None => entry,
        };
        if let Ok(key) = std::str::from_utf8(key_bytes) {
            keys.push(key);
        }
    }
    extract_env_markers_from_keys(keys.into_iter())
}

/// Decode NUL-delimited `/proc/<pid>/cmdline` bytes into a single display string.
pub fn parse_cmdline_bytes(bytes: &[u8]) -> Option<String> {
    let parts: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

/// Parse `btime` (Unix epoch boot time in seconds) from `/proc/stat`.
pub fn parse_proc_stat_btime(content: &str) -> Option<u64> {
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("btime ") {
            return rest.trim().parse::<u64>().ok();
        }
    }
    None
}

/// Return true if a process is a `systemd --user` session manager (common Linux orphan reparent target).
pub fn is_systemd_user(name: &str, cmdline: Option<&str>) -> bool {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    let is_systemd_bin = base == "systemd" || base == "systemd-user";
    if !is_systemd_bin {
        return false;
    }
    match cmdline {
        Some(cmd) => cmd.split_ascii_whitespace().any(|tok| tok == "--user"),
        None => false,
    }
}

/// Container runtime identified from a `/proc/<pid>/cgroup` path.
///
/// Only the runtime name is exposed: raw cgroup paths and container IDs are
/// never part of the return value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerRuntime {
    Docker,
    Podman,
    Kubernetes,
}

impl ContainerRuntime {
    pub fn as_str(self) -> &'static str {
        match self {
            ContainerRuntime::Docker => "docker",
            ContainerRuntime::Podman => "podman",
            ContainerRuntime::Kubernetes => "kubernetes",
        }
    }
}

impl std::fmt::Display for ContainerRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Cgroup paths use full-length 64-character hex container IDs. Shorter hex
/// strings (for example `docker-a.scope`) are systemd unit names, not containers.
fn is_container_id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_scoped_container_id(segment: &str, prefix: &str, suffix: &str) -> bool {
    segment
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(suffix))
        .map(is_container_id)
        .unwrap_or(false)
}

fn runtime_candidates_in_path(path: &str) -> [bool; 3] {
    let lower = path.to_ascii_lowercase();
    let segments: Vec<&str> = lower
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let mut candidates = [false; 3];

    for (index, segment) in segments.iter().enumerate() {
        let is_kubepods_slice = *segment == "kubepods"
            || *segment == "kubepods.slice"
            || (segment.starts_with("kubepods-") && segment.ends_with(".slice"));
        if is_kubepods_slice {
            candidates[2] = true;
        }
        if is_scoped_container_id(segment, "docker-", ".scope") {
            candidates[0] = true;
        }
        if is_scoped_container_id(segment, "libpod-", ".scope") {
            candidates[1] = true;
        }
        if index > 0 && segments[index - 1] == "docker" && is_container_id(segment) {
            candidates[0] = true;
        }
    }

    candidates
}

/// Parse the contents of one `/proc/<pid>/cgroup` file and return a container
/// runtime hint when the process clearly belongs to a Docker, Podman or
/// Kubernetes cgroup.
///
/// Returns `None` for host processes, malformed input, and ambiguous input
/// (for example a path with markers for more than one runtime, or lines that
/// disagree). The result never includes a raw path or container ID.
pub fn parse_cgroup_runtime(content: &str) -> Option<ContainerRuntime> {
    let mut seen = [false; 3];
    let mut saw_line = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        saw_line = true;

        let mut fields = trimmed.splitn(3, ':');
        let hierarchy = fields.next()?;
        let controllers = fields.next()?;
        let path = fields.next()?;

        if hierarchy.is_empty() || hierarchy.parse::<u32>().is_err() {
            return None;
        }
        if controllers.is_empty() && hierarchy != "0" {
            return None;
        }
        if path.is_empty() || !path.starts_with('/') {
            return None;
        }

        let candidates = runtime_candidates_in_path(path);
        for (slot, candidate) in seen.iter_mut().zip(candidates) {
            *slot |= candidate;
        }
    }

    if !saw_line {
        return None;
    }

    match seen {
        [true, false, false] => Some(ContainerRuntime::Docker),
        [false, true, false] => Some(ContainerRuntime::Podman),
        [false, false, true] => Some(ContainerRuntime::Kubernetes),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
pub fn collect_processes() -> Vec<crate::model::RawProcess> {
    use crate::model::RawProcess;
    use std::fs;
    use std::io::ErrorKind;
    use std::time::{SystemTime, UNIX_EPOCH};

    let btime = fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|s| parse_proc_stat_btime(&s))
        .unwrap_or(0);
    let ticks_per_sec = unsafe {
        let val = libc::sysconf(libc::_SC_CLK_TCK);
        if val > 0 {
            val as u64
        } else {
            100
        }
    };
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let Ok(entries) = fs::read_dir("/proc") else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(pid_str) = file_name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };

        let proc_dir = entry.path();
        let Ok(stat_text) = fs::read_to_string(proc_dir.join("stat")) else {
            continue;
        };
        let Some(stat) = parse_proc_stat(&stat_text) else {
            continue;
        };

        let mut vm_read_denied = false;

        let cmdline_raw = match fs::read(proc_dir.join("cmdline")) {
            Ok(bytes) => parse_cmdline_bytes(&bytes),
            Err(e) => {
                if e.kind() == ErrorKind::PermissionDenied {
                    vm_read_denied = true;
                }
                None
            }
        };

        let env_markers = Vec::new();
        vm_read_denied |= cmdline_raw.is_none();
        let (rss_bytes, swap_bytes) = match fs::read_to_string(proc_dir.join("status")) {
            Ok(status) => {
                let rss = parse_proc_status_kb(&status, "VmRSS")
                    .unwrap_or(0)
                    .saturating_mul(1024);
                let swap = parse_proc_status_kb(&status, "VmSwap")
                    .unwrap_or(0)
                    .saturating_mul(1024);
                (rss, swap)
            }
            Err(_) => (0, 0),
        };

        let exe_path = fs::read_link(proc_dir.join("exe"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        let cwd = fs::read_link(proc_dir.join("cwd"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned());

        let start_time_secs = btime.saturating_add(stat.starttime_ticks / ticks_per_sec);
        let age_secs = now_secs.saturating_sub(start_time_secs);

        let name = super::printable(&stat.comm);
        let name_lower = name.to_ascii_lowercase();
        let is_wsl_vmmem = matches!(name_lower.as_str(), "vmmem" | "vmmemwsl");

        let cmdline_raw = cmdline_raw
            .as_deref()
            .map(super::launch_prefix)
            .map(str::to_owned);
        out.push(RawProcess {
            pid,
            ppid: stat.ppid,
            name,
            exe_path,
            cmdline: cmdline_raw.clone(),
            cmdline_raw,
            cwd,
            env_markers,
            start_time_secs,
            creation_time_raw: stat.starttime_ticks,
            age_secs,
            rss_bytes,
            swap_bytes,
            vm_read_denied,
            is_wsl_vmmem,
        });
    }

    out
}

#[cfg(target_os = "linux")]
pub fn current_process_identity(pid: u32) -> Option<crate::model::ProcessIdentity> {
    let stat_text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let stat = parse_proc_stat(&stat_text)?;
    Some(crate::model::ProcessIdentity {
        pid: stat.pid,
        creation_time_raw: stat.starttime_ticks,
    })
}

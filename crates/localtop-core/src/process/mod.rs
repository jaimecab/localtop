use crate::model::{ProcessIdentity, RawProcess};

pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

pub use linux::{
    is_systemd_user, parse_cmdline_bytes, parse_environ_markers, parse_proc_stat,
    parse_proc_status_kb, ProcStat,
};

/// Known agent environment variable marker keys. ONLY key names are ever recorded — never values.
pub const KNOWN_ENV_MARKERS: &[&str] = &[
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDECODE",
    "CLAUDE_PROJECT_DIR",
    "CODEX_SESSION_ID",
    "CODEX_THREAD_ID",
    "OPENCODE_SESSION_ID",
];

/// Collect a snapshot of running processes for the current operating system.
pub fn collect_processes() -> Vec<RawProcess> {
    #[cfg(windows)]
    {
        windows::collect_processes()
    }
    #[cfg(target_os = "linux")]
    {
        linux::collect_processes()
    }
    #[cfg(target_os = "macos")]
    {
        macos::collect_processes()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Vec::new()
    }
}

/// Re-query the current `(pid, creation_time_raw)` identity for anti-TOCTOU verification.
pub fn current_process_identity(pid: u32) -> Option<ProcessIdentity> {
    #[cfg(windows)]
    {
        windows::current_process_identity(pid)
    }
    #[cfg(target_os = "linux")]
    {
        linux::current_process_identity(pid)
    }
    #[cfg(target_os = "macos")]
    {
        macos::current_process_identity(pid)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Ok(true) confirms exit. Ok(false) means only that the request was accepted.
/// Bind termination to the checked identity wherever the OS supports it.
pub(crate) fn terminate_checked(target: ProcessIdentity) -> Result<bool, String> {
    let pid = target.pid;
    if pid <= 1
        || pid > i32::MAX as u32
        || target.creation_time_raw == 0
        || pid == std::process::id()
    {
        return Err(format!("refusing to terminate PID {pid}"));
    }
    #[cfg(windows)]
    {
        windows::terminate_checked(target)
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // SAFETY: pid is positive. Successful pidfd_open returns a new owned descriptor.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as i32, 0u32) };
        if raw < 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
        if current_process_identity(pid) != Some(target) {
            return Err("Process identity changed".into());
        }
        // SAFETY: fd stays open for this call and null siginfo requests the default.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                libc::SIGTERM,
                std::ptr::null::<libc::siginfo_t>(),
                0u32,
            )
        };
        if rc == 0 {
            let mut event = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid descriptor, tied to the same process, bounded wait.
            let ready = unsafe { libc::poll(&mut event, 1, 250) };
            Ok(ready > 0 && event.revents & libc::POLLIN != 0)
        } else {
            Err(std::io::Error::last_os_error().to_string())
        }
    }
    #[cfg(target_os = "macos")]
    {
        if current_process_identity(pid) != Some(target) {
            return Err("Process identity changed".into());
        }
        // SAFETY: only positive process IDs are permitted, never process groups.
        if unsafe { libc::kill(pid as i32, libc::SIGTERM) } == 0 {
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_millis(25));
                // SAFETY: signal zero checks existence only. Permission errors are inconclusive.
                if unsafe { libc::kill(pid as i32, 0) } == -1
                    && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        } else {
            Err(std::io::Error::last_os_error().to_string())
        }
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Err("unsupported platform".into())
    }
}

/// Extract only allow-listed marker key names from raw `KEY=VALUE` environment entries.
/// Secret values are NEVER inspected, copied, or returned.
pub(crate) fn extract_env_markers_from_keys<'a>(
    keys: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let mut found = Vec::new();
    for raw_key in keys {
        let key = raw_key.split('=').next().unwrap_or("");
        if KNOWN_ENV_MARKERS.contains(&key) && !found.iter().any(|x: &String| x == key) {
            found.push(key.to_string());
        }
    }
    found.sort();
    found
}

pub(crate) fn printable(s: &str) -> String {
    s.chars().filter(|ch|!ch.is_control() && !matches!(ch,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200e}'|'\u{200f}')).collect()
}

/// Sanitize a command line for display and JSON export:
/// - Redacts user home directories (`C:\Users\<name>`, `/home/<name>`, `/Users/<name>`) to `~`
/// - Redacts inline secret-like key/value pairs (`API_KEY=`, `TOKEN=`, `SECRET=`, `PASSWORD=`)
/// - Collapses whitespace and truncates cleanly to ~140 characters on UTF-8 char boundaries
pub fn sanitize_cmdline_preview(cmdline: &str) -> String {
    const MAX_CHARS: usize = 140;

    let collapsed: String = cmdline.split_whitespace().collect::<Vec<_>>().join(" ");
    let home_redacted = redact_home_paths(&printable(&collapsed));
    let secret_redacted = redact_inline_secrets(&home_redacted);

    let char_count = secret_redacted.chars().count();
    if char_count <= MAX_CHARS {
        secret_redacted
    } else {
        let mut out: String = secret_redacted.chars().take(MAX_CHARS - 3).collect();
        out.push_str("...");
        out
    }
}

fn redact_home_paths(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        let matched = if lower.starts_with("c:\\users\\") || lower.starts_with("c:/users/") {
            let prefix_len = 9; // len("c:\users\")
            let after = &rest[prefix_len..];
            let seg_len = after
                .find(['\\', '/', ' ', '"', '\'', ';', ','])
                .unwrap_or(after.len());
            if seg_len > 0 {
                out.push('~');
                rest = &after[seg_len..];
                true
            } else {
                false
            }
        } else if rest.starts_with("/home/") {
            let prefix_len = 6;
            let after = &rest[prefix_len..];
            let seg_len = after
                .find(['/', ' ', '"', '\'', ':', ';', ','])
                .unwrap_or(after.len());
            if seg_len > 0 {
                out.push('~');
                rest = &after[seg_len..];
                true
            } else {
                false
            }
        } else if rest.starts_with("/Users/") {
            let prefix_len = 7;
            let after = &rest[prefix_len..];
            let seg_len = after
                .find(['/', ' ', '"', '\'', ':', ';', ','])
                .unwrap_or(after.len());
            if seg_len > 0 {
                out.push('~');
                rest = &after[seg_len..];
                true
            } else {
                false
            }
        } else {
            false
        };

        if !matched {
            if let Some(ch) = rest.chars().next() {
                out.push(ch);
                rest = &rest[ch.len_utf8()..];
            } else {
                break;
            }
        }
    }

    out
}

fn redact_inline_secrets(input: &str) -> String {
    const SECRET_HINTS: &[&str] = &[
        "api_key", "apikey", "api-key", "token", "secret", "password", "bearer",
    ];
    let mut parts = Vec::new();
    let mut redact_next = false;

    for token in input.split(' ') {
        if redact_next {
            parts.push("<redacted>".to_string());
            redact_next = false;
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if let Some(eq_idx) = token.find('=') {
            let key_lower = &lower[..eq_idx];
            if SECRET_HINTS.iter().any(|h| key_lower.contains(h)) {
                parts.push(format!("{}=<redacted>", &token[..eq_idx]));
                continue;
            }
        }
        if (token.starts_with("--") || token.starts_with('-'))
            && SECRET_HINTS.iter().any(|h| lower.contains(h))
        {
            parts.push(token.to_string());
            redact_next = true;
            continue;
        }
        parts.push(token.to_string());
    }

    parts.join(" ")
}

/// Format the current UTC time as an ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SSZ`) using pure std.
pub fn utc_now_iso8601() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_iso8601(secs)
}

/// Convert Unix epoch seconds to UTC ISO-8601 format (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_unix_secs_iso8601(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;
    let second = sod % 60;

    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Keep the launch prefix only. Never use free-form agent arguments as classifier input.
pub(crate) fn launch_prefix(cmd: &str) -> &str {
    let cmd = cmd.trim_start();
    fn word(s: &str) -> &str {
        if let Some(after) = s.strip_prefix('"') {
            return after.find('"').map_or("", |end| &s[..end + 2]);
        }
        s.split_whitespace().next().unwrap_or("")
    }
    let exe = word(cmd);
    if exe.is_empty() {
        return "";
    }
    let norm = crate::classify::normalize_exe_name(exe.trim_matches('"'));
    let mut end = exe.len();
    let mut rest = cmd[end..].trim_start();
    if norm.starts_with("python3.")
        || matches!(
            norm.as_str(),
            "node"
                | "nodejs"
                | "npx"
                | "bun"
                | "python"
                | "python3"
                | "uv"
                | "uvx"
                | "deno"
                | "ruby"
        )
    {
        for _ in 0..4 {
            let arg = word(rest);
            if arg.is_empty() {
                break;
            }
            if matches!(
                arg,
                "-m" | "-y" | "--yes" | "run" | "--no-warnings" | "--enable-source-maps"
            ) {
                rest = rest[arg.len()..].trim_start();
                continue;
            }
            if !arg.starts_with('-') || arg == "--mcp" {
                end = cmd.len() - rest.len() + arg.len();
            }
            break;
        }
    } else {
        for _ in 0..4 {
            let arg = word(rest);
            if !matches!(
                arg,
                "--user"
                    | "--mcp"
                    | "mcp"
                    | "mcp-server"
                    | "serve-mcp"
                    | "mcp-stdio"
                    | "runner"
                    | "serve"
                    | "app-server"
                    | "--oss"
                    | "--model"
                    | "--automation"
                    | "playwright-mcp"
            ) && !arg.starts_with("--remote-debugging-port=")
                && !arg.starts_with("--type=")
            {
                break;
            }
            end = cmd.len() - rest.len() + arg.len();
            rest = rest[arg.len()..].trim_start();
        }
    }
    &cmd[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_epoch_formats_cleanly() {
        assert_eq!(format_unix_secs_iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            format_unix_secs_iso8601(1_767_096_000),
            "2025-12-30T12:00:00Z"
        );
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "manual test, terminates only its own disposable child"]
fn disposable_child_exit() {
    if std::env::var_os("LOCALTOP_DISPOSABLE_CHILD").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(5));
        return;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "disposable_child_exit"])
        .env("LOCALTOP_DISPOSABLE_CHILD", "1")
        .spawn()
        .unwrap();
    let identity = current_process_identity(child.id()).unwrap();
    let confirmed = terminate_checked(identity);
    let status = child.wait().unwrap();
    assert_eq!(confirmed, Ok(true));
    assert_eq!(status.code(), Some(1));
}

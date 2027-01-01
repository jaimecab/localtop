use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::model::{OllamaModelInfo, RawProcess};

pub const DEFAULT_OLLAMA_PS_URL: &str = "http://127.0.0.1:11434/api/ps";
const OLLAMA_TIMEOUT: Duration = Duration::from_millis(65);

#[derive(Debug, Deserialize)]
struct OllamaPsResponse {
    #[serde(default)]
    models: Vec<OllamaPsModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaPsModel {
    #[serde(default)]
    context_length: Option<u64>,
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    size_vram: u64,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

/// Probe the default local Ollama `/api/ps` endpoint and correlate models with runner PIDs.
pub fn collect_ollama(processes: &[RawProcess]) -> (bool, Vec<OllamaModelInfo>) {
    collect_ollama_at(DEFAULT_OLLAMA_PS_URL, processes)
}

/// Probe a specific Ollama `/api/ps` URL with strict 65ms synchronous timeouts.
///
/// Never blocks or panics; returns `(false, vec![])` on connection refusal, HTTP error,
/// timeout, or malformed JSON.
pub fn collect_ollama_at(url: &str, processes: &[RawProcess]) -> (bool, Vec<OllamaModelInfo>) {
    if !crate::loopback_only(url) {
        return (false, Vec::new());
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(OLLAMA_TIMEOUT)
        .timeout_read(OLLAMA_TIMEOUT)
        .timeout(OLLAMA_TIMEOUT)
        .build();

    let response = match agent.get(url).call() {
        Ok(resp) if resp.status() == 200 => resp,
        _ => return (false, Vec::new()),
    };

    let body = match response.into_string() {
        Ok(b) => b,
        Err(_) => return (false, Vec::new()),
    };

    let parsed: OllamaPsResponse = match serde_json::from_str(&body) {
        Ok(p) => p,
        Err(_) => return (false, Vec::new()),
    };

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let runner_pids = find_ollama_runner_processes(processes);
    let mut claimed: HashSet<u32> = HashSet::new();

    let models = parsed
        .models
        .into_iter()
        .map(|m| {
            let size_cpu_bytes = m.size.saturating_sub(m.size_vram);
            let gpu_pct = if m.size > 0 {
                ((m.size_vram as f64 / m.size as f64) * 100.0).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };

            let status_stopping = m
                .status
                .as_deref()
                .map(|s| s.to_ascii_lowercase().contains("stopping"))
                .unwrap_or(false);

            let expired_with_vram = m.size_vram > 0
                && m.expires_at
                    .as_deref()
                    .and_then(parse_iso8601_to_unix_secs)
                    .map(|exp| exp < now_unix)
                    .unwrap_or(false);

            let stuck_vram = status_stopping || expired_with_vram;
            let runner_pid = correlate_runner_pid(&m.name, &runner_pids, &mut claimed);

            OllamaModelInfo {
                context_length: m.context_length,
                name: m.name,
                size_bytes: m.size,
                size_vram_bytes: m.size_vram,
                size_cpu_bytes,
                gpu_pct,
                expires_at: m.expires_at,
                status: m.status,
                stuck_vram,
                runner_pid,
            }
        })
        .collect();

    (true, models)
}

fn find_ollama_runner_processes(processes: &[RawProcess]) -> Vec<(u32, String)> {
    processes
        .iter()
        .filter_map(|p| {
            let name_lc = p.name.to_ascii_lowercase();
            let cmd_lc = p
                .cmdline_raw
                .as_deref()
                .or(p.cmdline.as_deref())
                .unwrap_or("")
                .to_ascii_lowercase();

            let is_runner = name_lc.contains("ollama_llama_server")
                || name_lc.contains("llama-server")
                || cmd_lc.contains("ollama_llama_server")
                || cmd_lc.contains("llama-server")
                || (name_lc.starts_with("ollama") && cmd_lc.contains(" runner"))
                || cmd_lc.contains("ollama runner");

            if is_runner {
                Some((p.pid, cmd_lc))
            } else {
                None
            }
        })
        .collect()
}

fn correlate_runner_pid(
    model_name: &str,
    runners: &[(u32, String)],
    claimed: &mut HashSet<u32>,
) -> Option<u32> {
    let model_lc = model_name.to_ascii_lowercase();

    // First pass: exact model name substring match in cmdline.
    if !model_lc.is_empty() {
        if let Some((pid, _)) = runners
            .iter()
            .find(|(pid, cmd)| !claimed.contains(pid) && cmd.contains(&model_lc))
        {
            claimed.insert(*pid);
            return Some(*pid);
        }
        // Also try matching base model name without tag (e.g. `qwen3.8` from `qwen3.8:27b`).
        if let Some((base, _)) = model_lc.split_once(':') {
            if !base.is_empty() {
                if let Some((pid, _)) = runners
                    .iter()
                    .find(|(pid, cmd)| !claimed.contains(pid) && cmd.contains(base))
                {
                    claimed.insert(*pid);
                    return Some(*pid);
                }
            }
        }
    }

    // Fallback: first unclaimed runner process.
    if let Some((pid, _)) = runners.iter().find(|(pid, _)| !claimed.contains(pid)) {
        claimed.insert(*pid);
        return Some(*pid);
    }

    None
}

/// Pure-std RFC 3339 / ISO-8601 timestamp parser returning Unix epoch seconds.
///
/// Supports `YYYY-MM-DDTHH:MM:SS`, optional fractional seconds, and `Z` / `±HH:MM` offset.
pub fn parse_iso8601_to_unix_secs(input: &str) -> Option<i64> {
    let s = input.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }

    let year = s[0..4].parse::<i64>().ok()?;
    let month = s[5..7].parse::<u32>().ok()?;
    let day = s[8..10].parse::<u32>().ok()?;
    let hour = s[11..13].parse::<i64>().ok()?;
    let minute = s[14..16].parse::<i64>().ok()?;
    let second = s[17..19].parse::<i64>().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_end = after_dot
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_dot.len());
        rest = &after_dot[frac_end..];
    }

    let offset_secs: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() >= 5 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign = if rest.starts_with('+') { 1i64 } else { -1i64 };
        let tz = &rest[1..];
        let (hh_str, mm_str) = if let Some((h, m)) = tz.split_once(':') {
            (h, m)
        } else if tz.len() == 4 {
            (&tz[0..2], &tz[2..4])
        } else {
            return None;
        };
        let tz_h = hh_str.parse::<i64>().ok()?;
        let tz_m = mm_str.parse::<i64>().ok()?;
        if !(0..=23).contains(&tz_h) || !(0..=59).contains(&tz_m) {
            return None;
        }
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let local_secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?;
    // Subtract offset so `+02:00` converts local time back to UTC.
    local_secs.checked_sub(offset_secs)
}

/// Howard Hinnant's algorithm converting a Gregorian date to days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

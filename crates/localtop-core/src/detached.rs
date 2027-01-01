//! Reclassify otherwise eligible MCP workers. Absence of a known root is not
//! proof of abandonment. No descriptor is opened or read.
use crate::{ProcessState, ProtectionReason, Snapshot};

#[derive(Debug, PartialEq, Eq)]
enum Evidence {
    None,
    Channel,
    Unknown,
}

#[cfg(any(test, target_os = "linux"))]
fn scan(root: &std::path::Path, pid: u32, start: u64) -> Evidence {
    scan_with(root, pid, start, || {})
}
#[cfg(any(test, target_os = "linux"))]
fn scan_with(
    root: &std::path::Path,
    pid: u32,
    start: u64,
    after_enumeration: impl FnOnce(),
) -> Evidence {
    let dir = root.join(pid.to_string());
    let same = || {
        std::fs::read_to_string(dir.join("stat"))
            .ok()
            .and_then(|s| crate::process::parse_proc_stat(&s))
            .is_some_and(|p| p.pid == pid && p.starttime_ticks == start && start > 0)
    };
    if !same() {
        return Evidence::Unknown;
    }
    let Ok(fds) = std::fs::read_dir(dir.join("fd")) else {
        return Evidence::Unknown;
    };
    let mut channel = false;
    let mut observed = Vec::new();
    for (count, entry) in fds.enumerate() {
        let Ok(fd) = entry else {
            return Evidence::Unknown;
        };
        if count >= 4096 || fd.file_name().to_string_lossy().parse::<u32>().is_err() {
            return Evidence::Unknown;
        }
        let Ok(link) = std::fs::read_link(fd.path()) else {
            return Evidence::Unknown;
        };
        let Some(target) = link.to_str() else {
            return Evidence::Unknown;
        };
        observed.push((fd.path(), link.clone()));
        if target.starts_with("socket:") || target.starts_with("pipe:") {
            if target
                .split_once(":[")
                .and_then(|(_, v)| v.strip_suffix(']'))
                .and_then(|v| v.parse::<u64>().ok())
                .is_none()
            {
                return Evidence::Unknown;
            }
            channel = true;
        } else if target.starts_with("/dev/pts/") || target.starts_with("/dev/tty") {
            channel = true;
        } else if !link.is_absolute() && !target.starts_with("anon_inode:") {
            return Evidence::Unknown;
        }
    }
    after_enumeration();
    if observed.is_empty()
        || observed
            .iter()
            .any(|(path, link)| std::fs::read_link(path).as_ref().ok() != Some(link))
        || !same()
    {
        Evidence::Unknown
    } else if channel {
        Evidence::Channel
    } else {
        Evidence::None
    }
}

pub(crate) fn refine(s: &mut Snapshot) {
    refine_with(s, |n| {
        #[cfg(target_os = "linux")]
        let evidence = scan(std::path::Path::new("/proc"), n.pid, n.creation_time_raw);
        #[cfg(not(target_os = "linux"))]
        let evidence = if n.ppid <= 1 {
            Evidence::Channel
        } else {
            Evidence::None
        };
        evidence
    });
}
fn refine_with(s: &mut Snapshot, check: impl Fn(&crate::CollapsedNode) -> Evidence) {
    for mut n in std::mem::take(&mut s.orphans) {
        let evidence = check(&n);
        let reason = match evidence {
            Evidence::Unknown => "Descriptor scan incomplete or identity changed. Cleanup blocked.",
            _ if !n.ports.is_empty() => "Worker still owns a listening port.",
            Evidence::Channel if cfg!(target_os = "linux") => {
                "A pipe, socket or terminal is still open. Peer liveness is unknown."
            }
            Evidence::Channel => {
                "Reparented worker. No reliable descriptor evidence on this platform."
            }
            Evidence::None => {
                s.orphans.push(n);
                continue;
            }
        };
        s.kpis.orphan_mcp_count = s.kpis.orphan_mcp_count.saturating_sub(1);
        s.kpis.orphan_reclaimable_bytes = s
            .kpis
            .orphan_reclaimable_bytes
            .saturating_sub(n.rss_bytes.saturating_add(n.swap_bytes));
        s.kpis.detached_mcp_count += 1;
        n.state = ProcessState::Detached;
        n.protection = Some(if evidence == Evidence::Unknown {
            ProtectionReason::AccessDeniedFailClosed
        } else {
            ProtectionReason::Detached
        });
        n.evidence.push(reason.into());
        for p in &mut s.ports {
            if p.pid == n.pid || n.wrapper_pids.contains(&p.pid) {
                p.owner_state = ProcessState::Detached;
            }
        }
        s.trees.push(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{collect_mock_snapshot, reap::plan_reap, ReapConfig};
    #[test]
    fn detached_requires_explicit_consent_and_stable_evidence() {
        let mut s = collect_mock_snapshot();
        s.orphans.truncate(1);
        let mut cfg = ReapConfig::default();
        refine_with(&mut s, |_| Evidence::Channel);
        assert_eq!(s.kpis.detached_mcp_count, 1);
        assert!(plan_reap(&s, &cfg).candidates.is_empty());
        cfg.include_detached = true;
        assert_eq!(plan_reap(&s, &cfg).candidates.len(), 1);
        cfg.min_age_secs = u64::MAX;
        assert!(plan_reap(&s, &cfg).candidates.is_empty());
        cfg.min_age_secs = 0;
        s.trees.last_mut().unwrap().creation_time_raw = 0;
        assert!(plan_reap(&s, &cfg).candidates.is_empty());
        let mut s = collect_mock_snapshot();
        refine_with(&mut s, |_| Evidence::Unknown);
        assert!(plan_reap(&s, &cfg).candidates.is_empty());
        assert_eq!(
            scan(&std::env::temp_dir().join("localtop-missing-proc"), 42, 1),
            Evidence::Unknown
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn fd_races_and_corruption_block_cleanup() {
    use std::{fs, os::unix::fs::symlink};
    let root = std::env::temp_dir().join(format!(
        "localtop-fd-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let dir = root.join("42");
    let stat = dir.join("stat");
    let fd = dir.join("fd/3");
    fs::create_dir_all(dir.join("fd")).unwrap();
    let write =
        |start| fs::write(&stat, format!("42 (worker) S {}{start}", "0 ".repeat(18))).unwrap();
    write(900);
    symlink("pipe:[bad]", &fd).unwrap();
    assert_eq!(scan(&root, 42, 900), Evidence::Unknown);
    fs::remove_file(&fd).unwrap();
    symlink("socket:[123]", &fd).unwrap();
    assert_eq!(scan(&root, 42, 900), Evidence::Channel);
    assert_eq!(
        scan_with(&root, 42, 900, || fs::remove_file(&fd).unwrap()),
        Evidence::Unknown
    );
    symlink("/dev/null", &fd).unwrap();
    assert_eq!(scan(&root, 42, 900), Evidence::None);
    assert_eq!(scan_with(&root, 42, 900, || write(901)), Evidence::Unknown);
    write(900);
    assert_eq!(
        scan_with(&root, 42, 900, || fs::remove_file(&stat).unwrap()),
        Evidence::Unknown
    );
    fs::remove_dir_all(root).unwrap();
}

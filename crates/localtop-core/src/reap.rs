use crate::classify::{is_immutable_exclusion, normalize_exe_name};
use crate::model::{
    ProcessIdentity, ProtectedSummary, ProtectionReason, ReapCandidate, ReapConfig, ReapOutcome,
    Snapshot,
};
use crate::process;
use std::collections::{HashMap, HashSet};

/// Build a non-destructive reap plan from an existing snapshot.
/// Re-checks the immutable exclusion list and `config.min_age_secs`.
pub fn plan_reap(snapshot: &Snapshot, config: &ReapConfig) -> ReapOutcome {
    let mut outcome = ReapOutcome {
        dry_run: true,
        protected: snapshot.protected.clone(),
        ..Default::default()
    };

    for orphan in snapshot.orphans.iter().chain(
        snapshot
            .trees
            .iter()
            .filter(|n| n.state == crate::ProcessState::Detached),
    ) {
        let detached = orphan.state == crate::ProcessState::Detached;
        if orphan.pid <= 1
            || orphan.creation_time_raw == 0
            || orphan.role != crate::NodeRole::McpServer
            || (!detached && orphan.state != crate::ProcessState::Orphan)
            || snapshot.protected.iter().any(|p| p.pid == orphan.pid)
        {
            continue;
        }
        let opted_in = detached
            && config.include_detached
            && orphan.protection == Some(ProtectionReason::Detached);
        if detached && orphan.protection.is_none() {
            continue;
        }
        if let Some(reason) =
            is_immutable_exclusion(&orphan.display_name, Some(&orphan.cmdline_preview))
        {
            outcome.protected.push(ProtectedSummary {
                pid: orphan.pid,
                name: orphan.display_name.clone(),
                reason: ProtectionReason::ImmutableExclusion(reason),
                rss_bytes: orphan.rss_bytes,
                ports: orphan.ports.clone(),
            });
            continue;
        }

        if let Some(prot_reason) = orphan.protection.as_ref().filter(|_| !opted_in) {
            outcome.protected.push(ProtectedSummary {
                pid: orphan.pid,
                name: orphan.display_name.clone(),
                reason: prot_reason.clone(),
                rss_bytes: orphan.rss_bytes,
                ports: orphan.ports.clone(),
            });
            continue;
        }

        if orphan.age_secs < config.min_age_secs {
            outcome.protected.push(ProtectedSummary {
                pid: orphan.pid,
                name: orphan.display_name.clone(),
                reason: ProtectionReason::BelowMinAge,
                rss_bytes: orphan.rss_bytes,
                ports: orphan.ports.clone(),
            });
            continue;
        }

        outcome.candidates.push(ReapCandidate {
            identity: ProcessIdentity {
                pid: orphan.pid,
                creation_time_raw: orphan.creation_time_raw,
            },
            display_name: orphan.display_name.clone(),
            agent: orphan.agent,
            rss_bytes: orphan.rss_bytes,
            swap_bytes: orphan.swap_bytes,
            age_secs: orphan.age_secs,
            evidence: orphan.evidence.clone(),
            wrapper_pids: orphan.wrapper_pids.clone(),
            ports: orphan.ports.clone(),
            cmdline_preview: orphan.cmdline_preview.clone(),
        });
    }

    outcome
}

/// Execute a reap plan. Returns a dry-run plan when `config.apply == false`.
/// When `config.apply == true`, re-verifies each target's `(pid, creation_time_raw)` identity
/// and immutable exclusion check immediately before termination (anti-TOCTOU).
pub fn execute_reap(snapshot: &Snapshot, config: &ReapConfig) -> ReapOutcome {
    let mut outcome = plan_reap(snapshot, config);
    if !config.apply || snapshot.mock_mode {
        return outcome;
    }

    outcome.dry_run = false;

    if outcome.candidates.is_empty() {
        return outcome;
    }
    // New owners, changed channels and changed identities invalidate an old plan.
    let fresh = crate::collect_snapshot(config);
    let allowed = plan_reap(&fresh, config);
    for candidate in &outcome.candidates {
        let was_detached = snapshot
            .trees
            .iter()
            .any(|n| n.pid == candidate.identity.pid && n.state == crate::ProcessState::Detached);
        let now_detached = fresh
            .trees
            .iter()
            .any(|n| n.pid == candidate.identity.pid && n.state == crate::ProcessState::Detached);
        if was_detached != now_detached
            || !allowed.candidates.iter().any(|c| {
                c.identity == candidate.identity && c.display_name == candidate.display_name
            })
        {
            outcome.skipped_toctou.push(candidate.identity);
            continue;
        }
        // Wrapper PIDs have no recorded start time. Never signal them by PID alone.
        let result = terminate_tree_checked(&[candidate.identity], &[]);
        outcome.signals_sent.extend(result.signals_sent);
        outcome.terminated.extend(result.terminated);
        outcome.skipped_toctou.extend(result.skipped_toctou);
        outcome.protected.extend(result.protected);
        outcome.errors.extend(result.errors);
        outcome.estimated_bytes = outcome
            .estimated_bytes
            .saturating_add(result.estimated_bytes);
    }

    outcome
}

/// Terminate an explicit set of target process identities with anti-TOCTOU verification,
/// immutable exclusion enforcement, and caller-supplied extra excluded names (used by TUI `[x]`).
pub fn terminate_tree_checked(
    targets: &[ProcessIdentity],
    excluded_names: &[String],
) -> ReapOutcome {
    let mut outcome = ReapOutcome {
        dry_run: false,
        ..Default::default()
    };

    let extra_excluded: HashSet<String> = excluded_names
        .iter()
        .map(|s| normalize_exe_name(s))
        .collect();

    let live_map: HashMap<u32, _> = process::collect_processes()
        .into_iter()
        .map(|p| (p.pid, p))
        .collect();

    for &target in targets {
        // Always re-query OS identity immediately before any action (anti-TOCTOU).
        let Some(current) = process::current_process_identity(target.pid) else {
            outcome.skipped_toctou.push(target);
            continue;
        };
        if current.creation_time_raw != target.creation_time_raw {
            outcome.skipped_toctou.push(target);
            continue;
        }

        let Some(info) = live_map.get(&target.pid) else {
            outcome.skipped_toctou.push(target);
            continue;
        };
        if info.vm_read_denied
            || target.creation_time_raw == 0
            || info.creation_time_raw != target.creation_time_raw
        {
            outcome.skipped_toctou.push(target);
            continue;
        }
        let name = info.name.clone();
        let cmdline = info.cmdline.as_deref();
        let bytes = info.rss_bytes.saturating_add(info.swap_bytes);

        if let Some(reason) = is_immutable_exclusion(&name, cmdline).or_else(|| {
            crate::adapters::identify(info).map(|_| "protected agent or editor".to_string())
        }) {
            outcome.protected.push(ProtectedSummary {
                pid: target.pid,
                name,
                reason: ProtectionReason::ImmutableExclusion(reason),
                rss_bytes: info.rss_bytes,
                ports: Vec::new(),
            });
            continue;
        }

        let norm_name = normalize_exe_name(&name);
        if extra_excluded.contains(&norm_name) {
            outcome.protected.push(ProtectedSummary {
                pid: target.pid,
                name,
                reason: ProtectionReason::ImmutableExclusion("user_exclusion".to_string()),
                rss_bytes: info.rss_bytes,
                ports: Vec::new(),
            });
            continue;
        }

        // Second anti-TOCTOU gate directly before TerminateProcess/kill.
        let Some(recheck) = process::current_process_identity(target.pid) else {
            outcome.skipped_toctou.push(target);
            continue;
        };
        if recheck.creation_time_raw != target.creation_time_raw {
            outcome.skipped_toctou.push(target);
            continue;
        }

        match process::terminate_checked(target) {
            Ok(exited) => record_request(&mut outcome, target, bytes, exited),
            Err(err) => {
                outcome
                    .errors
                    .push(format!("PID {} ({name}): {err}", target.pid));
            }
        }
    }

    outcome
}

fn record_request(outcome: &mut ReapOutcome, target: ProcessIdentity, bytes: u64, exited: bool) {
    outcome.signals_sent.push(target);
    if exited {
        outcome.terminated.push(target);
        outcome.estimated_bytes = outcome.estimated_bytes.saturating_add(bytes);
    }
}

#[test]
fn pending_exit_does_not_count_memory() {
    let mut out = ReapOutcome::default();
    let id = ProcessIdentity {
        pid: 123,
        creation_time_raw: 456,
    };
    record_request(&mut out, id, 100, false);
    assert_eq!(out.signals_sent, [id]);
    assert!(out.terminated.is_empty());
    assert_eq!(out.estimated_bytes, 0);
    let next = ProcessIdentity { pid: 124, ..id };
    record_request(&mut out, next, 200, true);
    assert_eq!(out.terminated, [next]);
    assert_eq!(out.estimated_bytes, 200);
}

use crate::{CollapsedNode, RawProcess, Snapshot};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessDetail {
    pub ppid: u32,
    pub lineage: String,
    pub command: String,
    pub cwd: String,
    pub rss: u64,
    pub swap: u64,
}

/// Allow only the executable name in public previews. Arguments can include prompts.
pub(crate) fn command(p: &RawProcess) -> String {
    let name = p
        .name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect::<String>();
    if p.cmdline.is_some() {
        format!("{name} [arguments hidden]")
    } else {
        name
    }
}

fn cwd_label(path: Option<&str>) -> String {
    let Some(path) = path else {
        return "unavailable".into();
    };
    let path = path.replace('\\', "/");
    let lower = path.to_ascii_lowercase();
    let depth = path.split('/').filter(|s| !s.is_empty()).count();
    let prefix = if lower.starts_with("/home/") || lower.starts_with("/users/") {
        Some(2)
    } else if lower.get(1..).is_some_and(|s| s.starts_with(":/users/")) {
        Some(3)
    } else {
        None
    };
    match prefix {
        Some(n) => format!("~{}", "/…".repeat(depth.saturating_sub(n).min(5))),
        None => format!("[redacted] (depth {depth})"),
    }
}

pub(crate) fn details(
    s: &Snapshot,
    procs: &HashMap<u32, &RawProcess>,
) -> HashMap<u32, ProcessDetail> {
    fn include(node: &CollapsedNode, ids: &mut HashSet<u32>) {
        ids.insert(node.pid);
        for child in &node.children {
            include(child, ids);
        }
    }
    let mut ids: HashSet<_> = s.ports.iter().map(|p| p.pid).collect();
    for n in s.trees.iter().chain(&s.orphans) {
        include(n, &mut ids);
    }
    ids.into_iter()
        .filter_map(|pid| {
            let p = *procs.get(&pid)?;
            let mut cur = p;
            let mut chain = vec![format!("{} ({})", p.name, p.pid)];
            let mut seen = HashSet::from([pid]);
            while let Some(&parent) = procs.get(&cur.ppid) {
                if parent.creation_time_raw == 0
                    || parent.creation_time_raw > cur.creation_time_raw
                    || !seen.insert(parent.pid)
                {
                    break;
                }
                chain.push(format!("{} ({})", parent.name, parent.pid));
                if chain.len() == 6 {
                    break;
                }
                cur = parent;
            }
            chain.reverse();
            Some((
                pid,
                ProcessDetail {
                    ppid: p.ppid,
                    lineage: chain.join(" → "),
                    command: command(p),
                    cwd: cwd_label(p.cwd.as_deref()),
                    rss: p.rss_bytes,
                    swap: p.swap_bytes,
                },
            ))
        })
        .collect()
}

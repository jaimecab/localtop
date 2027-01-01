use super::*;
use std::collections::BTreeMap;

#[derive(Default, Debug, Clone)]
pub(super) struct Sample {
    workers: BTreeMap<(u32, u64), (String, u64, Option<u64>)>,
    ports: BTreeSet<(u16, u32, bool)>,
    rss: u64,
    vram: Option<u64>,
}

fn delta(now: u64, before: u64) -> String {
    format!(
        "{}{}",
        if now >= before { "+" } else { "-" },
        fmt_bytes(now.abs_diff(before))
    )
}

impl Sample {
    pub(super) fn capture(s: &Snapshot) -> Self {
        let mut result = Self {
            rss: s.kpis.total_ai_rss_bytes,
            vram: s.kpis.vram_used_bytes,
            ports: s.ports.iter().map(|p| (p.port, p.pid, p.exposed)).collect(),
            ..Default::default()
        };
        let mut nodes = s.trees.iter().chain(&s.orphans).collect::<Vec<_>>();
        while let Some(n) = nodes.pop() {
            nodes.extend(&n.children);
            if n.creation_time_raw > 0 {
                result.workers.insert(
                    (n.pid, n.creation_time_raw),
                    (n.display_name.clone(), n.rss_bytes, n.gpu_dedicated_bytes),
                );
            }
        }
        result
    }
    fn diff(&self, old: &Self) -> Vec<String> {
        let gpu = self
            .vram
            .zip(old.vram)
            .map(|(a, b)| delta(a, b))
            .unwrap_or_else(|| "n/a".into());
        let mut lines = vec![format!(
            "AI RSS {}   Device VRAM {}   Listeners {:+}",
            delta(self.rss, old.rss),
            gpu,
            self.ports.len() as i64 - old.ports.len() as i64
        )];
        for (sign, from, to) in [("+", self, old), ("-", old, self)] {
            for (port, pid, exp) in from.ports.difference(&to.ports) {
                lines.push(format!(
                    "{sign} :{port}  PID {pid} {}",
                    if *exp { "EXPOSED" } else { "local" }
                ));
            }
            for (id, (name, rss, _)) in &from.workers {
                if !to.workers.contains_key(id) {
                    lines.push(format!("{sign} {}  {name}  {}", id.0, fmt_bytes(*rss)));
                }
            }
        }
        let mut changes = Vec::new();
        for (id, (name, rss, vram)) in &self.workers {
            if let Some((_, prev, gpu)) = old.workers.get(id) {
                let change = rss
                    .abs_diff(*prev)
                    .max(vram.zip(*gpu).map_or(0, |(a, b)| a.abs_diff(b)));
                if change > 0 {
                    let gpu = vram
                        .zip(*gpu)
                        .map(|(a, b)| format!("   VRAM {}", delta(a, b)))
                        .unwrap_or_default();
                    changes.push((
                        std::cmp::Reverse(change),
                        format!("  {}  {name}  RSS {}{gpu}", id.0, delta(*rss, *prev)),
                    ));
                }
            }
        }
        changes.sort();
        lines.extend(changes.into_iter().map(|v| v.1));
        if lines.len() == 1 {
            lines.push("No process, memory or listener changes.".into());
        }
        lines
    }
}
pub(super) fn render(f: &mut Frame, area: Rect, app: &AppState) {
    let popup = centered_rect(area, 94, 86);
    let mut lines = app
        .baseline
        .as_ref()
        .map(|old| Sample::capture(&app.snapshot).diff(old))
        .unwrap_or_else(|| vec!["Press Esc then b to take a reference sample in memory.".into()]);
    let limit = popup.height.saturating_sub(3) as usize;
    if lines.len() > limit + 1 {
        let remaining = lines.len() - limit;
        lines.truncate(limit);
        lines.push(format!("… {remaining} more changes"));
    }
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(lines.join("\n")).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Baseline · Esc close · b replace · B clear ")
                .border_style(Style::default().fg(Color::Cyan)),
        ),
        popup,
    );
}
#[test]
fn pid_reuse_is_arrival_and_departure() {
    let mut s = localtop_core::collect_mock_snapshot();
    let old = Sample::capture(&s);
    s.orphans[0].creation_time_raw += 1;
    s.ports.clear();
    let diff = Sample::capture(&s).diff(&old);
    assert!(diff.iter().any(|l| l.starts_with("+ ")));
    assert!(diff.iter().any(|l| l.starts_with("- :")));
    assert_eq!(diff.len(), old.ports.len() + 3);
}

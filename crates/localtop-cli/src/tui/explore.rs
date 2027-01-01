use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Sort {
    #[default]
    Tree,
    Ram,
    Vram,
    Age,
}
impl Sort {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Tree => "Tree",
            Self::Ram => "RAM ↓",
            Self::Vram => "VRAM ↓",
            Self::Age => "Age ↓",
        }
    }
    fn next(self) -> Self {
        match self {
            Self::Tree => Self::Ram,
            Self::Ram => Self::Vram,
            Self::Vram => Self::Age,
            Self::Age => Self::Tree,
        }
    }
}
impl FlatRow {
    pub(super) fn node(&self) -> Option<&CollapsedNode> {
        match self {
            Self::TreeNode { node, .. } | Self::OrphanItem { node } => Some(node),
            _ => None,
        }
    }
}

impl AppState {
    pub(super) fn project(&self, rows: &mut Vec<FlatRow>) {
        if self.sort == Sort::Tree && self.filter.is_empty() {
            return;
        }
        let q = self.filter.to_lowercase();
        rows.retain(|row| {
            row.node().is_some_and(|n| {
                n.display_name.to_lowercase().contains(&q)
                    || agent_label(n.agent).to_lowercase().contains(&q)
                    || n.ports
                        .iter()
                        .any(|port| port.to_string().contains(q.trim_start_matches(':')))
            })
        });
        for row in rows.iter_mut() {
            if let FlatRow::TreeNode {
                depth,
                has_children,
                ..
            } = row
            {
                *depth = 0;
                *has_children = false;
            }
        }
        if self.sort != Sort::Tree {
            rows.sort_by_key(|row| {
                let n = row.node().expect("headers removed");
                let value = match self.sort {
                    Sort::Ram => n.rss_bytes,
                    Sort::Vram => n.gpu_dedicated_bytes.unwrap_or(0),
                    Sort::Age => n.age_secs,
                    Sort::Tree => 0,
                };
                (std::cmp::Reverse(value), n.pid)
            });
        }
    }

    pub(super) fn explore_key(&mut self, code: KeyCode) -> bool {
        if self.editing {
            match code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.editing = false;
                }
                KeyCode::Enter => self.editing = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) if !c.is_control() && self.filter.len() < 64 => {
                    self.filter.push(c)
                }
                _ => {}
            }
            self.selected_row = 0;
            return true;
        }
        match code {
            KeyCode::Tab | KeyCode::BackTab => self.ports_focus = !self.ports_focus,
            KeyCode::Char('/') => {
                self.ports_focus = false;
                self.editing = true;
            }
            KeyCode::Esc => {
                self.filter.clear();
                self.selected_row = 0;
            }
            KeyCode::Char('s') if !self.ports_focus => {
                self.sort = self.sort.next();
                self.selected_row = 0;
            }
            KeyCode::Char('i') => {
                if self.inspection_pid().is_some() {
                    self.modal = ModalState::Inspect;
                }
            }
            KeyCode::Up | KeyCode::Char('k') if self.ports_focus => {
                self.port_index = self.port_index.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') if self.ports_focus => {
                self.port_index =
                    (self.port_index + 1).min(self.snapshot.ports.len().saturating_sub(1))
            }
            KeyCode::Enter | KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
                if self.ports_focus || self.sort != Sort::Tree || !self.filter.is_empty() => {}
            KeyCode::Char('x')
                if self
                    .selected_node()
                    .is_some_and(|n| n.state == ProcessState::Detached) =>
            {
                self.status_message = Some("DETACHED protected · inspect with i".into());
            }
            KeyCode::Char('x')
                if !self.ports_focus
                    && self.selected_node().is_some_and(|n| {
                        matches!(
                            n.protection,
                            Some(localtop_core::ProtectionReason::ImmutableExclusion(_))
                        )
                    }) =>
            {
                self.status_message = Some("Protected process · press i to inspect".into());
            }
            KeyCode::Char('x')
                if self
                    .selected_node()
                    .is_some_and(|n| n.state == ProcessState::Detached) =>
            {
                self.status_message = Some("DETACHED protected · inspect with i".into());
            }
            KeyCode::Char('x')
                if self.ports_focus || !self.filter.is_empty() || self.sort != Sort::Tree =>
            {
                self.status_message =
                    Some("Return to the unfiltered tree to confirm the full target.".into());
            }
            KeyCode::Char('X') if self.ports_focus || !self.filter.is_empty() => {
                self.status_message =
                    Some("Clear the filter and focus the tree to review all orphans.".into());
            }
            _ => return false,
        }
        true
    }

    fn inspection_pid(&self) -> Option<u32> {
        if self.ports_focus {
            self.snapshot.ports.get(self.port_index).map(|p| p.pid)
        } else {
            self.selected_node().map(|n| n.pid)
        }
    }
}

fn lookup(nodes: &[CollapsedNode], pid: u32) -> Option<&CollapsedNode> {
    nodes.iter().find_map(|n| {
        if n.pid == pid {
            Some(n)
        } else {
            lookup(&n.children, pid)
        }
    })
}

pub(super) fn inspector(f: &mut Frame, area: Rect, app: &AppState) {
    let Some(pid) = app.inspection_pid() else {
        return;
    };
    let s = &app.snapshot;
    let n = lookup(&s.trees, pid).or_else(|| lookup(&s.orphans, pid));
    let detail = s.details.get(&pid);
    let protected = s.protected.iter().find(|p| p.pid == pid);
    let binding = s.ports.iter().find(|p| p.pid == pid);
    let name = n
        .map(|n| n.display_name.as_str())
        .or_else(|| binding.map(|p| p.process_name.as_str()))
        .unwrap_or("unknown");
    let reason = protected
        .map(|p| reason_label(&p.reason))
        .or_else(|| n.and_then(|n| n.protection.as_ref().map(reason_label)));
    let state = if protected.is_some() {
        "PROTECTED"
    } else {
        n.map(|n| state_label(n.state)).unwrap_or("LISTENER")
    };
    let agent = n.map(|n| agent_label(n.agent)).unwrap_or("—");
    let evidence = n.map(|n| n.evidence.join(" · ")).unwrap_or_default();
    let why = reason
        .into_iter()
        .chain([evidence])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let ppid = detail
        .map(|d| d.ppid)
        .or_else(|| n.map(|n| n.ppid))
        .map(|p| p.to_string())
        .unwrap_or("—".into());
    let chain = detail
        .map(|d| d.lineage.clone())
        .or_else(|| n.map(|n| fmt_wrapper_chain(&n.wrapper_chain)))
        .unwrap_or_else(|| name.into());
    let command = detail
        .map(|d| d.command.as_str())
        .or_else(|| {
            n.filter(|_| s.mock_mode)
                .map(|n| n.cmdline_preview.as_str())
        })
        .unwrap_or("unavailable");
    let cwd = detail.map(|d| d.cwd.as_str()).unwrap_or("unavailable");
    let rss = detail
        .map(|d| d.rss)
        .or_else(|| n.map(|n| n.rss_bytes))
        .or_else(|| protected.map(|p| p.rss_bytes));
    let swap = detail.map(|d| d.swap).or_else(|| n.map(|n| n.swap_bytes));
    let gpu = s.gpu.per_process.iter().find(|g| g.pid == pid);
    let vram = gpu
        .and_then(|g| g.dedicated_bytes)
        .or_else(|| n.and_then(|n| n.gpu_dedicated_bytes));
    let shared = gpu
        .and_then(|g| g.shared_bytes)
        .or_else(|| n.and_then(|n| n.gpu_shared_bytes));
    let mut ports = s
        .ports
        .iter()
        .filter(|p| p.pid == pid)
        .map(|p| p.port)
        .collect::<Vec<_>>();
    if let Some(node) = n {
        ports.extend(&node.ports);
    }
    ports.sort_unstable();
    ports.dedup();
    let popup = centered_rect(area, 90, 88);
    let mut lines = vec![
        Line::styled(
            format!("{name}    {state}    {agent}"),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Line::from(format!(
            "PID {pid}    PPID {ppid}    Ports {}",
            fmt_ports(&ports)
        )),
        Line::from(format!(
            "RAM {}   Swap {}   VRAM {}   Shared {}",
            fmt_opt_bytes(rss),
            fmt_opt_bytes(swap),
            fmt_opt_bytes(vram),
            fmt_opt_bytes(shared)
        )),
        Line::from(""),
        Line::styled("Classification", Style::default().fg(Color::Yellow)),
        Line::from(if why.is_empty() {
            "Listening socket only · no verified MCP classification".into()
        } else {
            why
        }),
        Line::from(""),
        Line::styled("Parent → child", Style::default().fg(Color::Yellow)),
        Line::from(chain),
        Line::from(format!("Command  {command}")),
        Line::from(format!("cwd      {cwd}")),
    ];
    if let Some(n) = n {
        lines.push(Line::from(format!("Age      {}", fmt_age(n.age_secs))));
    }
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .title(" Process inspector · read only ")
                .title_bottom(" Esc / i close "),
        ),
        popup,
    );
}

mod baseline;
mod explore;
use explore::Sort;
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Stdout};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use localtop_core::{
    CollapsedNode, NodeRole, ProcessIdentity, ProcessState, ReapConfig, ReapOutcome, Snapshot,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Gauge, List, ListItem, ListState, Paragraph, Row, Sparkline,
    Table, Wrap,
};
use ratatui::{Frame, Terminal};

use crate::output::{
    agent_label, fmt_age, fmt_bytes, fmt_opt_bytes, fmt_ports, fmt_wrapper_chain, reason_label,
    role_label, state_label,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalState {
    None,
    DryRun,
    ConfirmKillSelected,
    ConfirmReapOrphans,
    Help,
    Inspect,
    Baseline,
}

#[derive(Debug, Clone)]
pub enum FlatRow {
    TreeNode {
        root_index: usize,
        depth: usize,
        has_children: bool,
        collapsed: bool,
        node: CollapsedNode,
    },
    OrphansHeader {
        count: usize,
        reclaimable_bytes: u64,
    },
    OrphanItem {
        node: CollapsedNode,
    },
}

/// Windows `conhost` + Consolas lack glyphs for `▁▂▃▅▆▇` and render them as `?`.
/// Using CP437/Consolas-safe ` `, `▄`, `█` yields crisp multi-row sparklines on every OS.
const CONSOLE_SAFE_BAR: ratatui::symbols::bar::Set = ratatui::symbols::bar::Set {
    full: "█",
    seven_eighths: "█",
    three_quarters: "█",
    five_eighths: "▄",
    half: "▄",
    three_eighths: "▄",
    one_quarter: "▄",
    one_eighth: "▄",
    empty: " ",
};

const HISTORY_CAP: usize = 60;

pub struct AppState {
    ports_focus: bool,
    port_index: usize,
    show_all_ports: bool,
    sort: Sort,
    editing: bool,
    filter: String,
    vram_history: VecDeque<u64>,
    ram_history: VecDeque<u64>,
    pub snapshot: Snapshot,
    pub mock_mode: bool,
    pub lm_studio: bool,
    pub reap_config: ReapConfig,
    pub collapsed_roots: BTreeSet<u32>,
    pub selected_row: usize,
    baseline: Option<baseline::Sample>,
    pub modal: ModalState,
    pub status_message: Option<String>,
    pub should_quit: bool,
    pub interval: Duration,
    pub last_refresh: Instant,
    pub refresh_count: u64,
}

impl AppState {
    pub fn new(
        snapshot: Snapshot,
        mock_mode: bool,
        reap_config: ReapConfig,
        interval_ms: u64,
    ) -> Self {
        let interval = Duration::from_millis(interval_ms.max(200));
        let mut app = Self {
            snapshot,
            ports_focus: false,
            port_index: 0,
            show_all_ports: false,
            sort: Sort::Tree,
            editing: false,
            filter: String::new(),
            vram_history: VecDeque::with_capacity(HISTORY_CAP),
            ram_history: VecDeque::with_capacity(HISTORY_CAP),
            mock_mode,
            lm_studio: false,
            reap_config,
            collapsed_roots: BTreeSet::new(),
            selected_row: 0,
            baseline: None,
            modal: ModalState::None,
            status_message: None,
            should_quit: false,
            interval,
            last_refresh: Instant::now(),
            refresh_count: 1,
        };
        if mock_mode {
            app.seed_mock_history();
        } else {
            app.record_history();
        }
        app
    }

    fn seed_mock_history(&mut self) {
        let cur_ram_mib = self
            .snapshot
            .kpis
            .total_ai_rss_bytes
            .saturating_add(self.snapshot.kpis.total_ai_swap_bytes)
            / (1024 * 1024);
        let ram_factors: [u64; 36] = [
            34, 35, 38, 40, 41, 44, 43, 47, 50, 52, 54, 51, 56, 58, 60, 62, 65, 63, 68, 72, 74, 77,
            81, 84, 83, 88, 91, 93, 95, 96, 98, 97, 99, 98, 100, 100,
        ];
        for f in ram_factors {
            self.ram_history
                .push_back(cur_ram_mib.saturating_mul(f) / 100);
        }
        if let Some(pct) = current_vram_pct(&self.snapshot) {
            let vram_factors: [u64; 36] = [
                20, 22, 24, 24, 28, 30, 34, 36, 35, 40, 44, 48, 52, 50, 56, 60, 63, 68, 70, 72, 71,
                75, 78, 81, 84, 86, 88, 90, 92, 94, 95, 97, 98, 99, 100, 100,
            ];
            for f in vram_factors {
                self.vram_history
                    .push_back(pct.saturating_mul(f).div_ceil(100).min(100));
            }
        }
    }

    fn record_history(&mut self) {
        let ram_mib = self
            .snapshot
            .kpis
            .total_ai_rss_bytes
            .saturating_add(self.snapshot.kpis.total_ai_swap_bytes)
            / (1024 * 1024);
        if self.ram_history.len() >= HISTORY_CAP {
            self.ram_history.pop_front();
        }
        self.ram_history.push_back(ram_mib);
        if let Some(pct) = current_vram_pct(&self.snapshot) {
            if self.vram_history.len() >= HISTORY_CAP {
                self.vram_history.pop_front();
            }
            self.vram_history.push_back(pct);
        }
    }

    pub(super) fn visible_ports(&self) -> (Vec<&localtop_core::PortBinding>, usize, usize) {
        let mut ai_dev = Vec::new();
        let mut other = Vec::new();
        for pb in &self.snapshot.ports {
            if is_ai_or_dev_port(pb, &self.snapshot) {
                ai_dev.push(pb);
            } else {
                other.push(pb);
            }
        }
        if self.show_all_ports {
            ai_dev.extend(other);
            (ai_dev, 0, 0)
        } else {
            let hidden = other.len();
            let hidden_exposed = other.iter().filter(|p| p.exposed).count();
            (ai_dev, hidden, hidden_exposed)
        }
    }

    pub fn rows(&self) -> Vec<FlatRow> {
        let mut items = Vec::new();
        for (root_index, root) in self.snapshot.trees.iter().enumerate() {
            let collapsed = self.filter.is_empty()
                && self.sort == Sort::Tree
                && self.collapsed_roots.contains(&root.pid);
            let has_children = !root.children.is_empty();
            items.push(FlatRow::TreeNode {
                root_index,
                depth: 0,
                has_children,
                collapsed,
                node: root.clone(),
            });
            if !collapsed {
                push_children(&mut items, root_index, &root.children, 1);
            }
        }

        if !self.snapshot.orphans.is_empty() {
            let reclaimable = self
                .snapshot
                .orphans
                .iter()
                .map(|o| o.rss_bytes.saturating_add(o.swap_bytes))
                .sum();
            items.push(FlatRow::OrphansHeader {
                count: self.snapshot.orphans.len(),
                reclaimable_bytes: reclaimable,
            });
            for orphan in &self.snapshot.orphans {
                items.push(FlatRow::OrphanItem {
                    node: orphan.clone(),
                });
            }
        }

        self.project(&mut items);
        items
    }

    pub fn clamp_selection(&mut self) {
        let visible_len = self.visible_ports().0.len();
        self.port_index = self.port_index.min(visible_len.saturating_sub(1));
        let len = self.rows().len();
        if len == 0 {
            self.selected_row = 0;
        } else if self.selected_row >= len {
            self.selected_row = len - 1;
        }
    }

    pub fn move_up(&mut self) {
        let len = self.rows().len();
        if len == 0 {
            self.selected_row = 0;
            return;
        }
        self.selected_row = self.selected_row.saturating_sub(1);
    }

    pub fn move_down(&mut self) {
        let len = self.rows().len();
        if len == 0 {
            self.selected_row = 0;
            return;
        }
        if self.selected_row + 1 < len {
            self.selected_row += 1;
        }
    }

    pub fn toggle_fold(&mut self) {
        let rows = self.rows();
        let Some(row) = rows.get(self.selected_row) else {
            return;
        };
        if let FlatRow::TreeNode { root_index, .. } = row {
            if let Some(root) = self.snapshot.trees.get(*root_index) {
                if !root.children.is_empty() && !self.collapsed_roots.remove(&root.pid) {
                    self.collapsed_roots.insert(root.pid);
                }
            }
        }
        self.clamp_selection();
    }

    pub fn selected_node(&self) -> Option<CollapsedNode> {
        let rows = self.rows();
        match rows.get(self.selected_row)? {
            FlatRow::TreeNode { node, .. } => Some(node.clone()),
            FlatRow::OrphanItem { node, .. } => Some(node.clone()),
            FlatRow::OrphansHeader { .. } => None,
        }
    }

    pub fn dry_run_plan(&self) -> ReapOutcome {
        let mut cfg = self.reap_config.clone();
        cfg.apply = false;
        localtop_core::plan_reap(&self.snapshot, &cfg)
    }

    pub fn refresh(&mut self) {
        let snapshot = if self.mock_mode {
            localtop_core::collect_mock_snapshot()
        } else {
            localtop_core::collect_with_options(&self.reap_config, self.lm_studio)
        };
        self.replace_snapshot(snapshot);
    }

    fn replace_snapshot(&mut self, snapshot: Snapshot) {
        let selected = self.selected_node().map(|n| (n.pid, n.creation_time_raw));
        let binding = self
            .visible_ports()
            .0
            .get(self.port_index)
            .map(|p| (p.pid, p.port, p.local_addr.clone()));
        self.snapshot = snapshot;
        if let Some(i) = selected.and_then(|id| {
            self.rows().iter().position(|row| {
                row.node()
                    .is_some_and(|n| (n.pid, n.creation_time_raw) == id)
            })
        }) {
            self.selected_row = i;
        }
        if let Some((pid, port, addr)) = binding {
            if let Some(i) =
                self.visible_ports().0.iter().position(|p| {
                    (p.pid, p.port, p.local_addr.as_str()) == (pid, port, addr.as_str())
                })
            {
                self.port_index = i;
            }
        }
        self.record_history();
        self.refresh_count = self.refresh_count.saturating_add(1);
        self.last_refresh = Instant::now();
        self.clamp_selection();
        self.status_message = Some(format!(
            "Refreshed ({} trees, {} orphans).",
            self.snapshot.trees.len(),
            self.snapshot.orphans.len()
        ));
    }

    pub fn execute_reap_orphans(&mut self) {
        if self.snapshot.orphans.is_empty() {
            self.status_message = Some("No verified orphans to reap.".to_string());
            self.modal = ModalState::None;
            return;
        }

        if self.mock_mode {
            let removed_count = self.snapshot.orphans.len();
            let removed_rss: u64 = self.snapshot.orphans.iter().map(|n| n.rss_bytes).sum();
            let removed_swap: u64 = self.snapshot.orphans.iter().map(|n| n.swap_bytes).sum();
            let removed_total = removed_rss.saturating_add(removed_swap);
            let removed_pids: BTreeSet<u32> = self.snapshot.orphans.iter().map(|n| n.pid).collect();

            self.snapshot.orphans.clear();
            self.snapshot
                .ports
                .retain(|p| !removed_pids.contains(&p.pid));
            recompute_kpis(&mut self.snapshot);
            self.record_history();
            self.clamp_selection();
            self.status_message = Some(format!(
                "Mock reap complete: reclaimed {} from {} orphan(s); 0 active sessions harmed.",
                fmt_bytes(removed_total),
                removed_count
            ));
        } else {
            let mut apply_cfg = self.reap_config.clone();
            apply_cfg.apply = true;
            let outcome = localtop_core::execute_reap(&self.snapshot, &apply_cfg);
            let msg = format!(
                "Reap complete: signals {} | exited {} | TOCTOU skipped {} | est. RSS + swap {} | errors {}.",
                outcome.signals_sent.len(),
                outcome.terminated.len(),
                outcome.skipped_toctou.len(),
                fmt_bytes(outcome.estimated_bytes),
                outcome.errors.len()
            );
            self.snapshot = localtop_core::collect_with_options(&self.reap_config, self.lm_studio);
            self.record_history();
            self.last_refresh = Instant::now();
            self.clamp_selection();
            self.status_message = Some(msg);
        }
        self.modal = ModalState::None;
    }

    pub fn execute_kill_selected(&mut self) {
        let Some(node) = self.selected_node() else {
            self.modal = ModalState::None;
            return;
        };

        if node.state == ProcessState::Detached {
            self.modal = ModalState::None;
            return;
        }
        if self.mock_mode {
            let (removed_rss, removed_swap, removed_pids) = collect_subtree_stats(&node);
            let removed_total = removed_rss.saturating_add(removed_swap);
            self.snapshot.orphans.retain(|o| o.pid != node.pid);
            remove_node_by_pid(&mut self.snapshot.trees, node.pid);
            self.snapshot
                .ports
                .retain(|p| !removed_pids.contains(&p.pid));
            recompute_kpis(&mut self.snapshot);
            self.record_history();
            self.clamp_selection();
            self.status_message = Some(format!(
                "Mock kill: removed {} (PID {}), reclaimed {}.",
                node.display_name,
                node.pid,
                fmt_bytes(removed_total)
            ));
        } else {
            let mut targets = Vec::new();
            collect_identities(&node, &mut targets);
            let excluded: Vec<String> = self
                .snapshot
                .protected
                .iter()
                .map(|p| p.name.clone())
                .collect();
            let outcome = localtop_core::terminate_tree_checked(&targets, &excluded);
            let msg = format!(
                "Kill PID {}: signals {} | exited {} | TOCTOU skipped {} | errors {}.",
                node.pid,
                outcome.signals_sent.len(),
                outcome.terminated.len(),
                outcome.skipped_toctou.len(),
                outcome.errors.len()
            );
            self.snapshot = localtop_core::collect_with_options(&self.reap_config, self.lm_studio);
            self.record_history();
            self.last_refresh = Instant::now();
            self.clamp_selection();
            self.status_message = Some(msg);
        }
        self.modal = ModalState::None;
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.should_quit = true;
            return;
        }

        if self.modal == ModalState::None && self.explore_key(key.code) {
            return;
        }
        match self.modal {
            ModalState::Inspect | ModalState::Baseline => {
                if matches!(
                    key.code,
                    KeyCode::Char('i' | 'q') | KeyCode::Esc | KeyCode::Enter
                ) {
                    self.modal = ModalState::None
                }
            }
            ModalState::None => match key.code {
                KeyCode::Char('b') => {
                    self.baseline = Some(baseline::Sample::capture(&self.snapshot));
                    self.status_message =
                        Some("Baseline saved in RAM · v compare · B clear".into());
                }
                KeyCode::Char('B') => {
                    self.baseline = None;
                    self.status_message = None;
                }
                KeyCode::Char('p') => {
                    self.show_all_ports = !self.show_all_ports;
                    self.clamp_selection();
                    self.status_message = Some(if self.show_all_ports {
                        "Ports: showing all listening sockets (p: AI/Dev only).".into()
                    } else {
                        "Ports: prioritized AI/Dev sockets (p: show all).".into()
                    });
                }
                KeyCode::Char('v') => self.modal = ModalState::Baseline,
                KeyCode::Char('q') => self.should_quit = true,
                KeyCode::Up | KeyCode::Char('k') => self.move_up(),
                KeyCode::Down | KeyCode::Char('j') => self.move_down(),
                KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right => {
                    self.toggle_fold()
                }
                KeyCode::Char('d') => self.modal = ModalState::DryRun,
                KeyCode::Char('x') => {
                    if self.selected_node().is_some() {
                        self.modal = ModalState::ConfirmKillSelected;
                    } else {
                        self.status_message =
                            Some("Select a tree or orphan row first.".to_string());
                    }
                }
                KeyCode::Char('X') => {
                    if self.snapshot.orphans.is_empty() {
                        self.status_message = Some("No verified orphans to reap.".to_string());
                    } else {
                        self.modal = ModalState::ConfirmReapOrphans;
                    }
                }
                KeyCode::Char('?') => self.modal = ModalState::Help,
                KeyCode::Char('r') => self.refresh(),
                _ => {}
            },
            ModalState::DryRun | ModalState::Help => match key.code {
                KeyCode::Esc
                | KeyCode::Enter
                | KeyCode::Char('q')
                | KeyCode::Char('d')
                | KeyCode::Char('?') => self.modal = ModalState::None,
                KeyCode::Char('X')
                    if self.modal == ModalState::DryRun && !self.snapshot.orphans.is_empty() =>
                {
                    self.modal = ModalState::ConfirmReapOrphans;
                }
                _ => {}
            },
            ModalState::ConfirmKillSelected => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.execute_kill_selected();
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                    self.modal = ModalState::None;
                }
                _ => {}
            },
            ModalState::ConfirmReapOrphans => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.execute_reap_orphans();
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                    self.modal = ModalState::None;
                }
                _ => {}
            },
        }
    }
}

fn push_children(
    out: &mut Vec<FlatRow>,
    root_index: usize,
    children: &[CollapsedNode],
    depth: usize,
) {
    for child in children {
        out.push(FlatRow::TreeNode {
            root_index,
            depth,
            has_children: !child.children.is_empty(),
            collapsed: false,
            node: child.clone(),
        });
        if !child.children.is_empty() {
            push_children(out, root_index, &child.children, depth + 1);
        }
    }
}

fn collect_identities(node: &CollapsedNode, out: &mut Vec<ProcessIdentity>) {
    if node.state == ProcessState::Detached {
        return;
    }
    if matches!(
        node.protection,
        Some(localtop_core::ProtectionReason::ImmutableExclusion(_))
    ) {
        return;
    }
    out.push(ProcessIdentity {
        pid: node.pid,
        creation_time_raw: node.creation_time_raw,
    });
    for child in &node.children {
        collect_identities(child, out);
    }
}

fn collect_subtree_stats(node: &CollapsedNode) -> (u64, u64, BTreeSet<u32>) {
    let mut rss = node.rss_bytes;
    let mut swap = node.swap_bytes;
    let mut pids = BTreeSet::new();
    pids.insert(node.pid);
    for wp in &node.wrapper_pids {
        pids.insert(*wp);
    }
    for child in &node.children {
        let (cr, cs, cp) = collect_subtree_stats(child);
        rss = rss.saturating_add(cr);
        swap = swap.saturating_add(cs);
        pids.extend(cp);
    }
    (rss, swap, pids)
}

fn remove_node_by_pid(nodes: &mut Vec<CollapsedNode>, target_pid: u32) {
    nodes.retain(|n| n.pid != target_pid);
    for node in nodes.iter_mut() {
        remove_node_by_pid(&mut node.children, target_pid);
    }
}

fn accumulate_tree_kpis(
    node: &CollapsedNode,
    rss: &mut u64,
    swap: &mut u64,
    active_mcp: &mut usize,
    dup_mcp: &mut usize,
    vmmem: &mut u64,
) {
    if node.role == NodeRole::WslVm {
        *vmmem = vmmem.saturating_add(node.rss_bytes.saturating_add(node.swap_bytes));
    } else {
        *rss = rss.saturating_add(node.rss_bytes);
        *swap = swap.saturating_add(node.swap_bytes);
    }
    if node.role == NodeRole::McpServer {
        match node.state {
            ProcessState::Active => *active_mcp += 1,
            ProcessState::Duplicate => *dup_mcp += 1,
            ProcessState::Orphan | ProcessState::Detached => {}
        }
    }
    for child in &node.children {
        accumulate_tree_kpis(child, rss, swap, active_mcp, dup_mcp, vmmem);
    }
}

fn recompute_kpis(snapshot: &mut Snapshot) {
    let mut rss = 0u64;
    let mut swap = 0u64;
    let mut active_mcp = 0usize;
    let mut dup_mcp = 0usize;
    let mut vmmem = 0u64;
    for root in &snapshot.trees {
        accumulate_tree_kpis(
            root,
            &mut rss,
            &mut swap,
            &mut active_mcp,
            &mut dup_mcp,
            &mut vmmem,
        );
    }
    let mut orphan_reclaim = 0u64;
    for orphan in &snapshot.orphans {
        let total = orphan.rss_bytes.saturating_add(orphan.swap_bytes);
        rss = rss.saturating_add(orphan.rss_bytes);
        swap = swap.saturating_add(orphan.swap_bytes);
        orphan_reclaim = orphan_reclaim.saturating_add(total);
    }
    let exposed = snapshot.ports.iter().filter(|p| p.exposed).count();
    let local = snapshot.ports.len().saturating_sub(exposed);

    snapshot.kpis.total_ai_rss_bytes = rss;
    snapshot.kpis.total_ai_swap_bytes = swap;
    snapshot.kpis.active_mcp_count = active_mcp;
    snapshot.kpis.duplicate_mcp_count = dup_mcp;
    snapshot.kpis.orphan_mcp_count = snapshot.orphans.len();
    snapshot.kpis.orphan_reclaimable_bytes = orphan_reclaim;
    snapshot.kpis.local_ports_count = local;
    snapshot.kpis.exposed_ports_count = exposed;
    snapshot.kpis.wsl_vmmem_bytes = vmmem;
}

/// Pure render function for both live terminal frames and `TestBackend` snapshot tests.
pub fn render_frame(f: &mut Frame, app: &AppState) {
    let area = f.area();
    if area.width < 20 || area.height < 10 {
        let msg = Paragraph::new("Terminal too small (min 80x24)");
        f.render_widget(msg, area);
        return;
    }

    let footer_height = if app.status_message.is_some() { 2 } else { 1 };
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(footer_height),
        ])
        .split(area);

    render_kpi_bar(f, sections[0], app);

    let left_pct = if area.width >= 100 { 60 } else { 55 };
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(left_pct),
            Constraint::Percentage(100 - left_pct),
        ])
        .split(sections[1]);

    render_left_tree(f, panes[0], app);

    let right_panes = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(44), Constraint::Percentage(56)])
        .split(panes[1]);

    render_ports_pane(f, right_panes[0], app);
    render_gpu_pane(f, right_panes[1], app);
    render_footer(f, sections[2], app);

    match app.modal {
        ModalState::None => {}
        ModalState::DryRun => render_dry_run_modal(f, area, app),
        ModalState::ConfirmKillSelected => render_confirm_kill_modal(f, area, app),
        ModalState::ConfirmReapOrphans => render_confirm_reap_modal(f, area, app),
        ModalState::Help => render_help_modal(f, area),
        ModalState::Baseline => baseline::render(f, area, app),
        ModalState::Inspect => explore::inspector(f, area, app),
    }
}

fn current_vram_pct(snapshot: &Snapshot) -> Option<u64> {
    let used = snapshot.kpis.vram_used_bytes?;
    let total = snapshot.kpis.vram_total_bytes?;
    if total == 0 {
        return None;
    }
    Some(
        used.saturating_mul(100)
            .saturating_add(total / 2)
            .div_euclid(total)
            .min(100),
    )
}

fn vram_severity_color(pct: u64) -> Color {
    if pct > 85 {
        Color::Red
    } else if pct >= 70 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn node_vram_bytes(node: &CollapsedNode, snapshot: &Snapshot) -> Option<u64> {
    node.gpu_dedicated_bytes
        .or_else(|| {
            snapshot
                .gpu
                .per_process
                .iter()
                .find(|g| g.pid == node.pid)
                .and_then(|g| g.dedicated_bytes)
        })
        .or_else(|| {
            snapshot
                .gpu
                .ollama_models
                .iter()
                .find(|m| m.runner_pid == Some(node.pid))
                .map(|m| m.size_vram_bytes)
        })
}

fn tree_contains_pid(nodes: &[CollapsedNode], pid: u32) -> bool {
    nodes
        .iter()
        .any(|n| n.pid == pid || tree_contains_pid(&n.children, pid))
}

fn is_ai_or_dev_port(pb: &localtop_core::PortBinding, snapshot: &Snapshot) -> bool {
    if pb.agent != localtop_core::AgentKind::Unknown
        || matches!(
            pb.owner_state,
            ProcessState::Orphan | ProcessState::Detached
        )
    {
        return true;
    }
    if tree_contains_pid(&snapshot.trees, pb.pid)
        || tree_contains_pid(&snapshot.orphans, pb.pid)
        || snapshot.inference.iter().any(|s| s.pid == pb.pid)
    {
        return true;
    }
    let norm = pb.process_name.trim().to_ascii_lowercase();
    let stem = norm.strip_suffix(".exe").unwrap_or(&norm);
    matches!(
        stem,
        "ollama"
            | "llama-server"
            | "llama-cli"
            | "lm-studio"
            | "lmstudio"
            | "vllm"
            | "koboldcpp"
            | "mlx_lm"
            | "claude"
            | "codex"
            | "cursor"
            | "opencode"
            | "studiomcp"
            | "mcp-remote"
            | "node"
            | "bun"
            | "deno"
            | "python"
            | "python3"
            | "uv"
            | "uvx"
            | "npx"
            | "npm"
            | "pnpm"
            | "postgres"
            | "mysqld"
            | "mariadbd"
            | "redis-server"
            | "mongod"
            | "docker"
            | "dockerd"
            | "com.docker.backend"
            | "vite"
            | "cargo"
            | "rustc"
            | "go"
            | "java"
            | "dotnet"
            | "ruby"
            | "php"
            | "nginx"
            | "caddy"
            | "uvicorn"
            | "gunicorn"
            | "code"
            | "windsurf"
    )
}

fn render_kpi_bar(f: &mut Frame, area: Rect, app: &AppState) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
        ])
        .split(area);

    let k = &app.snapshot.kpis;
    let total_ai = k.total_ai_rss_bytes.saturating_add(k.total_ai_swap_bytes);

    let rss_only = !app.snapshot.mock_mode && app.snapshot.platform != "linux";
    let ram_val = if rss_only {
        fmt_bytes(k.total_ai_rss_bytes)
    } else if area.width >= 104 {
        format!(
            "{} ({}/{})",
            fmt_bytes(total_ai),
            fmt_bytes(k.total_ai_rss_bytes),
            fmt_bytes(k.total_ai_swap_bytes)
        )
    } else {
        fmt_bytes(total_ai)
    };
    render_card(
        f,
        cols[0],
        if rss_only {
            "AI RAM (RSS)"
        } else {
            "RAM+Swap AI"
        },
        ram_val,
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        Color::DarkGray,
    );

    let mcp_val = if k.duplicate_mcp_count > 0 && area.width >= 104 {
        format!(
            "{}a/{}d/{}o",
            k.active_mcp_count, k.duplicate_mcp_count, k.orphan_mcp_count
        )
    } else {
        format!("{} act / {} orph", k.active_mcp_count, k.orphan_mcp_count)
    };
    let (mcp_style, mcp_border) = if k.orphan_mcp_count > 0 {
        (
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            Color::Red,
        )
    } else {
        (
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            Color::DarkGray,
        )
    };
    render_card(
        f,
        cols[1],
        "MCP Active/Orphans",
        mcp_val,
        mcp_style,
        mcp_border,
    );

    let ports_val = format!(
        "{} loc / {} exp",
        k.local_ports_count, k.exposed_ports_count
    );
    let ai_dev_exposed = app
        .snapshot
        .ports
        .iter()
        .any(|p| p.exposed && is_ai_or_dev_port(p, &app.snapshot));
    let (ports_style, ports_border) = if ai_dev_exposed {
        (
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            Color::Red,
        )
    } else if k.exposed_ports_count > 0 {
        (
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            Color::Yellow,
        )
    } else {
        (
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
            Color::DarkGray,
        )
    };
    render_card(
        f,
        cols[2],
        "Ports Local/Exposed",
        ports_val,
        ports_style,
        ports_border,
    );

    let vram_base = match (k.vram_used_bytes, k.vram_total_bytes) {
        (Some(u), Some(t)) => format!("{}/{}", fmt_bytes(u), fmt_bytes(t)),
        (Some(u), None) => format!("{}/—", fmt_bytes(u)),
        (None, Some(t)) => format!("—/{}", fmt_bytes(t)),
        (None, None) => "—".to_string(),
    };
    let vram_val = if k.wddm_spill_alert {
        format!("{vram_base} !")
    } else if k.stuck_vram_alert {
        format!("{vram_base} STUCK")
    } else {
        vram_base
    };
    let (vram_style, vram_border) = if k.wddm_spill_alert || k.stuck_vram_alert {
        (
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
            Color::Yellow,
        )
    } else if let Some(pct) = current_vram_pct(&app.snapshot) {
        let c = vram_severity_color(pct);
        (
            Style::default().fg(c).add_modifier(Modifier::BOLD),
            if pct > 85 {
                Color::Red
            } else {
                Color::DarkGray
            },
        )
    } else {
        (
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
            Color::DarkGray,
        )
    };
    render_card(f, cols[3], "VRAM/WDDM", vram_val, vram_style, vram_border);
}

fn render_card(
    f: &mut Frame,
    area: Rect,
    title: &str,
    value: String,
    style: Style,
    border_color: Color,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(Color::Gray),
        ));
    let para = Paragraph::new(Line::from(Span::styled(value, style)))
        .block(block)
        .alignment(Alignment::Center);
    f.render_widget(para, area);
}

fn row_metric(sort: Sort, node: &CollapsedNode, total: u64) -> String {
    match sort {
        Sort::Ram => format!("{} RSS", fmt_bytes(node.rss_bytes)),
        Sort::Vram => format!("{} VRAM", fmt_opt_bytes(node.gpu_dedicated_bytes)),
        Sort::Age => fmt_age(node.age_secs),
        Sort::Tree => fmt_bytes(total),
    }
}
fn render_left_tree(f: &mut Frame, area: Rect, app: &AppState) {
    let mode_tag = if app.mock_mode { " [MOCK]" } else { " [LIVE]" };
    let title = if app.editing || !app.filter.is_empty() {
        format!(
            " /{}{} · {} ",
            app.filter,
            if app.editing { "_" } else { "" },
            app.sort.label()
        )
    } else {
        format!(" Agent & MCP Tree{mode_tag} · {} ", app.sort.label())
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));

    let block = if !app.ports_focus {
        block.border_style(Style::default().fg(Color::Cyan))
    } else {
        block
    };
    let rows = app.rows();
    let list_items: Vec<ListItem> = if rows.is_empty() {
        vec![ListItem::new(Line::from(Span::styled(
            "No active AI agents or orphan MCP processes detected.",
            Style::default().fg(Color::DarkGray),
        )))]
    } else {
        rows.iter()
            .map(|row| match row {
                FlatRow::TreeNode {
                    depth,
                    has_children,
                    collapsed,
                    node,
                    ..
                } => {
                    let indent = "  ".repeat(*depth);
                    let marker = if *has_children {
                        if *collapsed {
                            "▸ "
                        } else {
                            "▾ "
                        }
                    } else if *depth > 0 {
                        "└ "
                    } else {
                        "• "
                    };
                    let state_color = match node.state {
                        ProcessState::Active => Color::Green,
                        ProcessState::Duplicate => Color::Yellow,
                        ProcessState::Detached => Color::Magenta,
                        ProcessState::Orphan => Color::Red,
                    };
                    let total_mem = node.rss_bytes.saturating_add(node.swap_bytes);
                    let mut spans = vec![
                        Span::raw(format!("{indent}{marker}")),
                        Span::styled(
                            node.display_name.clone(),
                            Style::default()
                                .fg(if node.role == NodeRole::WslVm {
                                    Color::Magenta
                                } else {
                                    Color::White
                                })
                                .add_modifier(if *depth == 0 {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::raw(" "),
                        Span::styled(
                            row_metric(app.sort, node, total_mem),
                            Style::default().fg(Color::Cyan),
                        ),
                    ];
                    if app.sort != Sort::Vram {
                        if let Some(vram) = node_vram_bytes(node, &app.snapshot) {
                            if vram >= 16 * 1024 * 1024 {
                                let vcolor = if node.wddm_spill {
                                    Color::Magenta
                                } else {
                                    Color::Yellow
                                };
                                spans.push(Span::styled(
                                    format!(" {} VRAM", fmt_bytes(vram)),
                                    Style::default().fg(vcolor),
                                ));
                            }
                        }
                    }
                    if !node.wrapper_chain.is_empty() && area.width >= 100 {
                        spans.push(Span::styled(
                            format!(" [{}]", fmt_wrapper_chain(&node.wrapper_chain)),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    if !node.ports.is_empty() {
                        spans.push(Span::styled(
                            format!(" {}", fmt_ports(&node.ports)),
                            Style::default().fg(Color::Blue),
                        ));
                    }
                    if node.role == NodeRole::WslVm {
                        spans.push(Span::styled(
                            " WSL2",
                            Style::default()
                                .fg(Color::Magenta)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    spans.push(Span::styled(
                        format!(" {}", state_label(node.state)),
                        Style::default().fg(state_color),
                    ));
                    ListItem::new(Line::from(spans))
                }
                FlatRow::OrphansHeader {
                    count,
                    reclaimable_bytes,
                } => ListItem::new(Line::from(vec![Span::styled(
                    format!(
                        "── ORPHANS ({count}) — reclaimable {} ──",
                        fmt_bytes(*reclaimable_bytes)
                    ),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )])),
                FlatRow::OrphanItem { node, .. } => {
                    let total_mem = node.rss_bytes.saturating_add(node.swap_bytes);
                    let mut spans = vec![
                        Span::styled("  ! ", Style::default().fg(Color::Red)),
                        Span::styled(
                            node.display_name.clone(),
                            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                        ),
                        Span::raw(format!(" ({}) ", agent_label(node.agent))),
                        Span::styled(
                            row_metric(app.sort, node, total_mem),
                            Style::default().fg(Color::Yellow),
                        ),
                        Span::styled(
                            format!(" {}", fmt_age(node.age_secs)),
                            Style::default().fg(Color::DarkGray),
                        ),
                    ];
                    if !node.wrapper_chain.is_empty() && area.width >= 100 {
                        spans.push(Span::styled(
                            format!(" [{}]", fmt_wrapper_chain(&node.wrapper_chain)),
                            Style::default().fg(Color::DarkGray),
                        ));
                    }
                    if !node.ports.is_empty() {
                        spans.push(Span::styled(
                            format!(" {}", fmt_ports(&node.ports)),
                            Style::default().fg(Color::Red),
                        ));
                    }
                    ListItem::new(Line::from(spans))
                }
            })
            .collect()
    };

    let list = List::new(list_items)
        .block(block)
        .highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("> ");

    let mut state = ListState::default();
    if !app.ports_focus && !rows.is_empty() {
        state.select(Some(app.selected_row.min(rows.len() - 1)));
    }
    f.render_stateful_widget(list, area, &mut state);
    let more = rows
        .len()
        .saturating_sub(state.offset() + area.height.saturating_sub(2) as usize);
    if more > 0 && area.height > 1 {
        let hint = format!(" \u{2193} {more} more ");
        let width = Line::raw(&hint).width() as u16;
        if area.width > width + 2 {
            f.render_widget(
                Paragraph::new(hint).style(Style::default().fg(Color::Cyan)),
                Rect::new(area.right() - width - 2, area.bottom() - 1, width, 1),
            );
        }
    }
}

fn render_ports_pane(f: &mut Frame, area: Rect, app: &AppState) {
    let (visible, hidden, hidden_exposed) = app.visible_ports();
    let title = if app.show_all_ports {
        " Listening Ports [All · p:AI/Dev] "
    } else if hidden > 0 {
        " Listening Ports [AI/Dev · p:All] "
    } else {
        " Listening Ports "
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    let block = if app.ports_focus {
        block.border_style(Style::default().fg(Color::Cyan))
    } else {
        block
    };

    if visible.is_empty() {
        let msg = if hidden > 0 {
            format!(
                "No AI/dev listeners · {hidden} other ({hidden_exposed} exp) · press p to show all"
            )
        } else {
            "No listening ports detected.".to_string()
        };
        let empty = Paragraph::new(msg)
            .block(block)
            .style(Style::default().fg(if hidden_exposed > 0 {
                Color::Yellow
            } else {
                Color::DarkGray
            }))
            .wrap(Wrap { trim: true });
        f.render_widget(empty, area);
        return;
    }

    let inner = block.inner(area);
    f.render_widget(block, area);
    let (table_area, hint_area) = if hidden > 0 && inner.height >= 3 {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(inner);
        (split[0], Some(split[1]))
    } else {
        (inner, None)
    };

    let header = Row::new(vec!["Bind", "Port", "Proc", "Flag"]).style(
        Style::default()
            .fg(Color::Gray)
            .add_modifier(Modifier::BOLD),
    );

    // Three column gaps, IPv4 bind, port and flag occupy 24 inner cells.
    let proc_width = table_area.width.saturating_sub(24);
    let table_rows: Vec<Row> = visible
        .iter()
        .map(|p| {
            let is_ai_dev = is_ai_or_dev_port(p, &app.snapshot);
            let style = if p.exposed {
                if is_ai_dev {
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::Yellow)
                }
            } else if is_ai_dev {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::DarkGray)
            };
            let flag = if p.exposed { "EXPOSED" } else { "local" };
            Row::new(vec![
                p.local_addr.clone(),
                p.port.to_string(),
                {
                    let mut name = p.process_name.clone();
                    if Line::raw(&name).width() > proc_width as usize {
                        while !name.is_empty() && Line::raw(&name).width() >= proc_width as usize {
                            name.pop();
                        }
                        name.push('\u{2026}');
                    }
                    name
                },
                flag.to_string(),
            ])
            .style(style)
        })
        .collect();

    let widths = [
        Constraint::Length(9),
        Constraint::Length(5),
        Constraint::Length(proc_width),
        Constraint::Length(7),
    ];

    let table = Table::new(table_rows, widths)
        .header(header)
        .row_highlight_style(
            Style::default()
                .fg(Color::White)
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );
    let mut state = ratatui::widgets::TableState::default();
    if app.ports_focus {
        state.select(Some(app.port_index.min(visible.len().saturating_sub(1))));
    }
    f.render_stateful_widget(table, table_area, &mut state);

    if let Some(hint_rect) = hint_area {
        let hint = if hidden_exposed > 0 {
            format!(" +{hidden} other ({hidden_exposed} exp) · p:show all ")
        } else {
            format!(" +{hidden} other · p:show all ")
        };
        let hint_style = if hidden_exposed > 0 {
            Style::default().fg(Color::Yellow)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(hint, hint_style))),
            hint_rect,
        );
    }
}

fn render_gpu_pane(f: &mut Frame, area: Rect, app: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(
            " GPU & Ollama ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let mut top_lines: Vec<Line> = Vec::new();
    let gpu = &app.snapshot.gpu;
    if let Some(mem) = &app.snapshot.system_memory {
        top_lines.push(Line::from(mem.summary()));
    }
    for s in &app.snapshot.inference {
        top_lines.push(Line::styled(s.summary(), Style::default().fg(Color::Cyan)));
    }

    let mut gauge_data: Option<(u64, String)> = None;
    if gpu.devices.is_empty() {
        top_lines.push(Line::from(vec![
            Span::styled("GPU: ", Style::default().fg(Color::Gray)),
            Span::styled("VRAM — (unavailable)", Style::default().fg(Color::DarkGray)),
        ]));
    } else {
        for dev in &gpu.devices {
            let vram = format!(
                "{} / {}",
                fmt_opt_bytes(dev.used_vram_bytes),
                fmt_opt_bytes(dev.total_vram_bytes)
            );
            top_lines.push(Line::from(vec![
                Span::styled(
                    format!("{} ", dev.name),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("[{}] ", dev.backend),
                    Style::default().fg(Color::DarkGray),
                ),
            ]));
            let mut detail = format!("  VRAM: {vram}");
            if let Some(util) = dev.utilization_pct {
                detail.push_str(&format!("  {util}%"));
            }
            if let Some(temp) = dev.temperature_c {
                detail.push_str(&format!("  {temp}°C"));
            }
            top_lines.push(Line::from(Span::styled(
                detail,
                Style::default().fg(Color::Cyan),
            )));
            if gauge_data.is_none() {
                if let (Some(u), Some(t)) = (dev.used_vram_bytes, dev.total_vram_bytes) {
                    if t > 0 {
                        let pct = u
                            .saturating_mul(100)
                            .saturating_add(t / 2)
                            .div_euclid(t)
                            .min(100);
                        gauge_data = Some((pct, format!("{pct}% · {vram}")));
                    }
                }
            }
            if let Some(note) = &dev.honesty_note {
                top_lines.push(Line::from(Span::styled(
                    if note.contains("PDH") {
                        "  NVML incl. reserve · PDH per PID".into()
                    } else {
                        format!("  {note}")
                    },
                    Style::default().fg(Color::DarkGray),
                )));
            }
        }
    }

    let mut bottom_lines: Vec<Line> = Vec::new();
    let spills: Vec<_> = gpu.per_process.iter().filter(|p| p.wddm_spill).collect();
    let detail = match spills.as_slice() {
        [] => String::new(),
        [p] => format!(" PID {}", p.pid),
        many => format!(" ({} PIDs)", many.len()),
    };
    if !spills.is_empty() || app.snapshot.kpis.wddm_spill_alert {
        bottom_lines.push(Line::from(vec![Span::styled(
            format!(
                "  ! SHARED GPU MEM: {}{detail}",
                fmt_bytes(app.snapshot.kpis.wddm_spill_bytes)
            ),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )]));
    }

    if !spills.is_empty() && area.height >= 14 {
        bottom_lines.push(Line::styled(
            "  POSSIBLE VRAM PRESSURE",
            Style::default().fg(Color::Yellow),
        ));
    }
    if !gpu.ollama_reachable {
        bottom_lines.push(Line::from(Span::styled(
            "Ollama: unreachable (:11434)",
            Style::default().fg(Color::DarkGray),
        )));
    } else if gpu.ollama_models.is_empty() {
        bottom_lines.push(Line::from(Span::styled(
            "Ollama: idle (0 models loaded)",
            Style::default().fg(Color::Green),
        )));
    } else {
        for model in &gpu.ollama_models {
            let mut spans = vec![
                Span::styled(
                    format!("• {} ", model.name),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        "{} ({:.0}% GPU)",
                        fmt_bytes(model.size_vram_bytes),
                        model.gpu_pct
                    ),
                    Style::default().fg(Color::Cyan),
                ),
            ];
            if let Some(ctx) = model.context_length {
                spans.push(Span::styled(
                    format!(" ctx {ctx}"),
                    Style::default().fg(Color::Gray),
                ));
            }
            if model.stuck_vram {
                spans.push(Span::styled(
                    " STUCK-VRAM",
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                ));
            }
            bottom_lines.push(Line::from(spans));
        }
    }

    if let Some(first_warn) = app.snapshot.warnings.iter().find(|w| {
        !w.contains("SHARED GPU MEM") && !w.contains("STUCK-VRAM") && !w.contains("EXPOSED PORT")
    }) {
        bottom_lines.push(Line::from(Span::styled(
            format!("! {first_warn}"),
            Style::default().fg(Color::Yellow),
        )));
    }

    let top_h = wrapped_line_count(&top_lines, inner.width).min(inner.height);
    let remaining_after_top = inner.height.saturating_sub(top_h);
    // Prioritize alerts and Ollama model rows (incl. STUCK-VRAM) over gauge/sparklines on tiny panes.
    let bottom_h = wrapped_line_count(&bottom_lines, inner.width).min(remaining_after_top);
    let extra_h = remaining_after_top.saturating_sub(bottom_h);
    let gauge_h = if gauge_data.is_some() && extra_h >= 1 {
        1
    } else {
        0
    };
    let charts_h = extra_h.saturating_sub(gauge_h);
    let top_para = Paragraph::new(top_lines).wrap(Wrap { trim: true });
    let bottom_para = Paragraph::new(bottom_lines).wrap(Wrap { trim: true });

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_h),
            Constraint::Length(gauge_h),
            Constraint::Length(bottom_h),
            Constraint::Min(charts_h),
        ])
        .split(inner);

    f.render_widget(top_para, sections[0]);

    if gauge_h > 0 {
        if let Some((pct, label)) = gauge_data {
            let color = vram_severity_color(pct);
            let gauge = Gauge::default()
                .gauge_style(
                    Style::default()
                        .fg(color)
                        .bg(Color::DarkGray)
                        .add_modifier(Modifier::BOLD),
                )
                .percent(pct as u16)
                .label(Span::styled(
                    label,
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ));
            f.render_widget(gauge, sections[1]);
        }
    }

    f.render_widget(bottom_para, sections[2]);

    if charts_h >= 3 && (!app.vram_history.is_empty() || !app.ram_history.is_empty()) {
        let chart_area = sections[3];
        let show_both =
            charts_h >= 6 && !app.vram_history.is_empty() && !app.ram_history.is_empty();
        if show_both {
            // Reserve 1 blank spacer row at top if height allows for cleaner visual separation.
            let (pad, body_h) = if charts_h >= 7 {
                (1, charts_h - 1)
            } else {
                (0, charts_h)
            };
            let vram_h = (body_h / 2).max(3);
            let ram_h = body_h.saturating_sub(vram_h);
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(pad),
                    Constraint::Length(1),
                    Constraint::Length(vram_h.saturating_sub(1)),
                    Constraint::Length(1),
                    Constraint::Length(ram_h.saturating_sub(1)),
                ])
                .split(chart_area);

            let cur_pct = app.vram_history.back().copied().unwrap_or(0);
            let vcolor = vram_severity_color(cur_pct);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("VRAM History ", Style::default().fg(Color::Gray)),
                    Span::styled(
                        format!("{cur_pct}%"),
                        Style::default().fg(vcolor).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(" ({} samples)", app.vram_history.len()),
                        Style::default().fg(Color::DarkGray),
                    ),
                ])),
                rows[1],
            );
            let vdata = pad_sparkline(&app.vram_history, rows[2].width as usize);
            f.render_widget(
                Sparkline::default()
                    .data(&vdata)
                    .max(100)
                    .bar_set(CONSOLE_SAFE_BAR)
                    .style(Style::default().fg(vcolor)),
                rows[2],
            );

            let cur_ram_bytes = app
                .snapshot
                .kpis
                .total_ai_rss_bytes
                .saturating_add(app.snapshot.kpis.total_ai_swap_bytes);
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("AI RAM History ", Style::default().fg(Color::Gray)),
                    Span::styled(
                        fmt_bytes(cur_ram_bytes),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                rows[3],
            );
            let rdata = pad_sparkline(&app.ram_history, rows[4].width as usize);
            let rmax = rdata.iter().copied().max().unwrap_or(1).max(1);
            f.render_widget(
                Sparkline::default()
                    .data(&rdata)
                    .max(rmax)
                    .bar_set(CONSOLE_SAFE_BAR)
                    .style(Style::default().fg(Color::Cyan)),
                rows[4],
            );
        } else {
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(charts_h.saturating_sub(1)),
                ])
                .split(chart_area);
            if !app.vram_history.is_empty() {
                let cur_pct = app.vram_history.back().copied().unwrap_or(0);
                let vcolor = vram_severity_color(cur_pct);
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("VRAM History ", Style::default().fg(Color::Gray)),
                        Span::styled(
                            format!("{cur_pct}%"),
                            Style::default().fg(vcolor).add_modifier(Modifier::BOLD),
                        ),
                    ])),
                    rows[0],
                );
                let vdata = pad_sparkline(&app.vram_history, rows[1].width as usize);
                f.render_widget(
                    Sparkline::default()
                        .data(&vdata)
                        .max(100)
                        .bar_set(CONSOLE_SAFE_BAR)
                        .style(Style::default().fg(vcolor)),
                    rows[1],
                );
            } else {
                let cur_ram_bytes = app
                    .snapshot
                    .kpis
                    .total_ai_rss_bytes
                    .saturating_add(app.snapshot.kpis.total_ai_swap_bytes);
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("AI RAM History ", Style::default().fg(Color::Gray)),
                        Span::styled(
                            fmt_bytes(cur_ram_bytes),
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ])),
                    rows[0],
                );
                let rdata = pad_sparkline(&app.ram_history, rows[1].width as usize);
                let rmax = rdata.iter().copied().max().unwrap_or(1).max(1);
                f.render_widget(
                    Sparkline::default()
                        .data(&rdata)
                        .max(rmax)
                        .bar_set(CONSOLE_SAFE_BAR)
                        .style(Style::default().fg(Color::Cyan)),
                    rows[1],
                );
            }
        }
    }
}

fn wrapped_line_count(lines: &[Line], width: u16) -> u16 {
    let w = width.max(1) as usize;
    lines
        .iter()
        .map(|l| {
            let len = l.width();
            if len == 0 {
                1usize
            } else {
                len.div_ceil(w)
            }
        })
        .sum::<usize>()
        .min(u16::MAX as usize) as u16
}

fn pad_sparkline(history: &VecDeque<u64>, width: usize) -> Vec<u64> {
    if width == 0 {
        return Vec::new();
    }
    let slice: Vec<u64> = history.iter().copied().collect();
    if slice.len() >= width {
        slice[slice.len() - width..].to_vec()
    } else {
        let mut out = vec![0u64; width - slice.len()];
        out.extend(slice);
        out
    }
}

fn render_footer(f: &mut Frame, area: Rect, app: &AppState) {
    let legend = if app.editing {
        " / Filter by name, agent or :port    Enter:Apply    Esc:Clear "
    } else if area.width >= 114 {
        " j/k:Move  Tab:Focus  i:Inspect  /:Filter  s:Sort  p:Ports  b/v:Diff  d:Dry-run  x:Kill  X:Reap  ?:Help  q:Quit "
    } else {
        " j/k Tab i /:Filter s:Sort p:Ports b/v d:Dry X:Reap ?:Help q:Quit "
    };
    let bar_style = Style::default().bg(Color::DarkGray).fg(Color::White);

    if let Some(msg) = &app.status_message {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Length(1)])
            .split(area);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                msg.clone(),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ))),
            rows[0],
        );
        f.render_widget(Paragraph::new(legend).style(bar_style), rows[1]);
    } else {
        f.render_widget(Paragraph::new(legend).style(bar_style), area);
    }
}

fn centered_rect(area: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let w = ((u32::from(area.width) * u32::from(pct_x)) / 100)
        .max(40)
        .min(u32::from(area.width)) as u16;
    let h = ((u32::from(area.height) * u32::from(pct_y)) / 100)
        .max(10)
        .min(u32::from(area.height)) as u16;
    let x = area.x.saturating_add(area.width.saturating_sub(w) / 2);
    let y = area.y.saturating_add(area.height.saturating_sub(h) / 2);
    Rect::new(x, y, w, h)
}

fn render_dry_run_modal(f: &mut Frame, area: Rect, app: &AppState) {
    let popup = centered_rect(area, 94, 90);
    f.render_widget(Clear, popup);

    let plan = app.dry_run_plan();
    let mut lines: Vec<Line> = vec![
        Line::from(vec![Span::styled(
            format!(
                "Candidates: {}  |  Reclaimable: {}  |  Protected: {}",
                plan.candidates.len(),
                fmt_bytes(
                    plan.candidates
                        .iter()
                        .map(|c| c.rss_bytes.saturating_add(c.swap_bytes))
                        .sum()
                ),
                plan.protected.len()
            ),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )]),
        Line::from(""),
        Line::from(Span::styled(
            if app.mock_mode {
                "ORPHAN CANDIDATES   dead parent + MCP signature + session marker + age >= 90s + 2 snapshots"
            } else {
                "ORPHAN CANDIDATES (origin proof):"
            },
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )),
    ];

    if plan.candidates.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (none eligible)",
            Style::default().fg(Color::DarkGray),
        )));
    } else {
        let capacity = (popup.height as usize).saturating_sub(10 + plan.protected.len().min(6));
        for cand in plan.candidates.iter().take(capacity) {
            if app.mock_mode {
                if let Some(node) = app
                    .snapshot
                    .orphans
                    .iter()
                    .find(|n| n.pid == cand.identity.pid)
                {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("  {} {:<29} ", node.pid, node.display_name),
                            Style::default().fg(Color::Red),
                        ),
                        Span::styled(
                            format!("{:>8}  ", fmt_bytes(node.rss_bytes + node.swap_bytes)),
                            Style::default().fg(Color::Yellow),
                        ),
                        Span::raw(format!(
                            "{:<26} {}",
                            fmt_wrapper_chain(&node.wrapper_chain),
                            fmt_age(node.age_secs)
                        )),
                    ]));
                    continue;
                }
            }
            let proof = if cand.evidence.is_empty() {
                "verified orphan".to_string()
            } else {
                cand.evidence.join(", ")
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  PID {} {} ", cand.identity.pid, cand.display_name),
                    Style::default().fg(Color::Red),
                ),
                Span::styled(
                    format!(
                        "{} ",
                        fmt_bytes(cand.rss_bytes.saturating_add(cand.swap_bytes))
                    ),
                    Style::default().fg(Color::Yellow),
                ),
                Span::styled(proof, Style::default().fg(Color::Gray)),
            ]));
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "PROTECTED (never touched):",
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    )));
    for p in plan.protected.iter().take(6) {
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "  [PROTECTED] {} {} (PID {}) — ",
                    p.name,
                    fmt_ports(&p.ports),
                    p.pid
                ),
                Style::default().fg(Color::Green),
            ),
            Span::styled(reason_label(&p.reason), Style::default().fg(Color::Gray)),
        ]));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[X] Proceed to reap confirmation    [Esc/d] Close",
        Style::default().fg(Color::Cyan),
    )));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .title(Span::styled(
            " Dry-Run Reap Plan (Fail-Closed) ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    f.render_widget(
        Paragraph::new(lines).block(block).wrap(Wrap { trim: true }),
        popup,
    );
}

fn render_confirm_kill_modal(f: &mut Frame, area: Rect, app: &AppState) {
    let popup = centered_rect(area, 72, 48);
    f.render_widget(Clear, popup);

    let lines = if let Some(node) = app.selected_node() {
        let total = node.rss_bytes.saturating_add(node.swap_bytes);
        let mode = if app.mock_mode {
            "MOCK (simulated)"
        } else {
            "LIVE (anti-TOCTOU terminate_tree_checked)"
        };
        vec![
            Line::from(Span::styled(
                format!("Target: {} (PID {})", node.display_name, node.pid),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )),
            Line::from(format!(
                "Agent: {}  |  Role: {}  |  Memory: {}",
                agent_label(node.agent),
                role_label(node.role),
                fmt_bytes(total)
            )),
            Line::from(format!(
                "Wrappers: {}",
                fmt_wrapper_chain(&node.wrapper_chain)
            )),
            Line::from(format!(
                "Children: {}  |  Mode: {mode}",
                node.children.len()
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Identity (pid, creation_time_raw) is re-verified before termination.",
                Style::default().fg(Color::Gray),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "[y] Confirm terminate    [Esc/n] Cancel",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )),
        ]
    } else {
        vec![Line::from("No row selected. Press [Esc] to close.")]
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .title(Span::styled(
            " Confirm Terminate Selected ",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(
        Paragraph::new(lines).block(block).wrap(Wrap { trim: true }),
        popup,
    );
}

fn render_confirm_reap_modal(f: &mut Frame, area: Rect, app: &AppState) {
    let popup = centered_rect(area, 72, 48);
    f.render_widget(Clear, popup);

    let count = app.snapshot.orphans.len();
    let reclaimable: u64 = app
        .snapshot
        .orphans
        .iter()
        .map(|o| o.rss_bytes.saturating_add(o.swap_bytes))
        .sum();
    let mode = if app.mock_mode {
        "MOCK (updates KPIs without killing real PIDs)"
    } else {
        "LIVE (execute_reap with anti-TOCTOU checks)"
    };

    let lines = vec![
        Line::from(Span::styled(
            format!(
                "Reap {count} verified orphan MCP process(es) (~{} reclaimable)?",
                fmt_bytes(reclaimable)
            ),
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        )),
        Line::from(format!("Mode: {mode}")),
        Line::from(format!(
            "Min age gate: {}s  |  Active sessions protected: {}",
            app.reap_config.min_age_secs,
            app.snapshot.trees.len()
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Re-checks (pid, creation_time_raw) & immutable exclusions per PID.",
            Style::default().fg(Color::Green),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "[Enter/y] Reap verified orphans    [Esc/n] Cancel",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .title(Span::styled(
            " Confirm Reap Verified ORPHANS ",
            Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    f.render_widget(
        Paragraph::new(lines).block(block).wrap(Wrap { trim: true }),
        popup,
    );
}

fn render_help_modal(f: &mut Frame, area: Rect) {
    let popup = centered_rect(area, 96, 93);
    f.render_widget(Clear, popup);

    let lines = vec![
        Line::from(Span::styled(
            "Fail-Closed Safety Contract:",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  1. Inverted ownership: live sessions & valid descendants protected first."),
        Line::from("  2. Immutable exclusions: editors, browsers, DBs, Docker, Ollama, WSL2."),
        Line::from("  3. Access-denied (vm_read_denied) processes are ALWAYS protected."),
        Line::from("  4. Orphan requires: dead/reparented parent + MCP signature + min age."),
        Line::from("  5. Double-snapshot confirms identical (pid, creation_time_raw)."),
        Line::from("  6. Anti-TOCTOU re-queries identity immediately before kill."),
        Line::from("  7. Unavailable GPU VRAM (e.g. macOS) renders '—', never '0 MB'."),
        Line::from(""),
        Line::from(Span::styled(
            "Keybinds:",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  ↑/↓ or j/k : move selection     Enter/Space/←/→ : fold/unfold root"),
        Line::from("  b save baseline in RAM   v compare changes   B clear baseline"),
        Line::from("  Tab : focus   i : inspect   / : filter   Esc : clear   s : sort   p : ports"),
        Line::from("  d : dry-run proof modal         x : kill selected tree (confirm)"),
        Line::from("  X : reap verified ORPHANS       r : refresh   ? : help   q : quit"),
        Line::from(""),
        Line::from(Span::styled(
            "[Esc/?] Close",
            Style::default().fg(Color::Cyan),
        )),
    ];

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .title(Span::styled(
            " Safety Contract & Keybinds ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    f.render_widget(
        Paragraph::new(lines).block(block).wrap(Wrap { trim: true }),
        popup,
    );
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn init() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen)?;
        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;
        Ok(Self { terminal })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}

fn install_panic_hook() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, LeaveAlternateScreen);
        original(info);
    }));
}

pub fn run_tui(
    mock_mode: bool,
    interval_ms: u64,
    min_age_secs: u64,
    lm_studio: bool,
) -> io::Result<()> {
    install_panic_hook();

    let reap_config = ReapConfig {
        min_age_secs,
        ..ReapConfig::default()
    };
    let snapshot = if mock_mode {
        localtop_core::collect_mock_snapshot()
    } else {
        localtop_core::collect_with_options(&reap_config, lm_studio)
    };
    let mut app = AppState::new(snapshot, mock_mode, reap_config, interval_ms);
    app.lm_studio = lm_studio;
    let mut guard = TerminalGuard::init()?;
    // Keep at most one read-only scan in flight. Drop stale results after a modal or a manual action.
    let mut pending: Option<std::sync::mpsc::Receiver<Snapshot>> = None;

    loop {
        guard.terminal.draw(|f| render_frame(f, &app))?;

        let poll_limit = Duration::from_millis(200);
        let timeout = if app.mock_mode || app.modal != ModalState::None || pending.is_some() {
            poll_limit
        } else {
            app.interval
                .saturating_sub(app.last_refresh.elapsed())
                .min(poll_limit)
        };
        if event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                app.handle_key(key);
            }
        }

        if app.should_quit {
            break;
        }
        if app.mock_mode {
            continue;
        }
        if app.modal != ModalState::None || app.last_refresh.elapsed() < app.interval {
            pending = None;
            continue;
        }
        if let Some(rx) = &pending {
            match rx.try_recv() {
                Ok(snapshot) => {
                    app.replace_snapshot(snapshot);
                    pending = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => pending = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        } else {
            let (tx, rx) = std::sync::mpsc::channel();
            let config = app.reap_config.clone();
            std::thread::spawn(move || {
                let _ = tx.send(localtop_core::collect_with_options(&config, lm_studio));
            });
            pending = Some(rx);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use localtop_core::{
        AgentKind, GpuDeviceInfo, GpuProcessUsage, GpuSnapshot, KpiSummary, OllamaModelInfo,
        PortBinding, ProtectedSummary, ProtectionReason, SCHEMA_VERSION,
    };
    use ratatui::backend::TestBackend;

    fn test_snapshot(gpu_none: bool) -> Snapshot {
        let child_mcp = CollapsedNode {
            pid: 2101,
            ppid: 2100,
            creation_time_raw: 1002,
            display_name: "mcp-server-filesystem".to_string(),
            agent: AgentKind::ClaudeCode,
            role: NodeRole::McpServer,
            state: ProcessState::Active,
            protection: Some(ProtectionReason::LiveAncestor),
            evidence: vec!["child of live session".to_string()],
            rss_bytes: 220 * 1024 * 1024,
            swap_bytes: 80 * 1024 * 1024,
            wrapper_pids: vec![2099],
            wrapper_chain: vec!["cmd.exe".to_string(), "npx".to_string()],
            age_secs: 900,
            cmdline_preview: "node mcp-server-filesystem".to_string(),
            ports: vec![3000],
            gpu_dedicated_bytes: None,
            gpu_shared_bytes: None,
            wddm_spill: false,
            children: vec![],
        };
        let claude_root = CollapsedNode {
            pid: 2100,
            ppid: 100,
            creation_time_raw: 1001,
            display_name: "claude.exe".to_string(),
            agent: AgentKind::ClaudeCode,
            role: NodeRole::AgentRoot,
            state: ProcessState::Active,
            protection: Some(ProtectionReason::LiveAncestor),
            evidence: vec!["active session".to_string()],
            rss_bytes: 480 * 1024 * 1024,
            swap_bytes: 120 * 1024 * 1024,
            wrapper_pids: vec![],
            wrapper_chain: vec![],
            age_secs: 1800,
            cmdline_preview: "claude".to_string(),
            ports: vec![],
            gpu_dedicated_bytes: None,
            gpu_shared_bytes: None,
            wddm_spill: false,
            children: vec![child_mcp],
        };
        let vmmem = CollapsedNode {
            pid: 5500,
            ppid: 4,
            creation_time_raw: 500,
            display_name: "vmmemWSL".to_string(),
            agent: AgentKind::Unknown,
            role: NodeRole::WslVm,
            state: ProcessState::Active,
            protection: Some(ProtectionReason::ImmutableExclusion("vmmemwsl".to_string())),
            evidence: vec!["WSL2 memory balloon".to_string()],
            rss_bytes: 2 * 1024 * 1024 * 1024,
            swap_bytes: 256 * 1024 * 1024,
            wrapper_pids: vec![],
            wrapper_chain: vec![],
            age_secs: 7200,
            cmdline_preview: "vmmemWSL".to_string(),
            ports: vec![],
            gpu_dedicated_bytes: None,
            gpu_shared_bytes: None,
            wddm_spill: false,
            children: vec![],
        };
        let orphan = CollapsedNode {
            pid: 9100,
            ppid: 9000,
            creation_time_raw: 2000,
            display_name: "playwright-mcp".to_string(),
            agent: AgentKind::Cursor,
            role: NodeRole::McpServer,
            state: ProcessState::Orphan,
            protection: None,
            evidence: vec![
                "dead parent PID 9000".to_string(),
                "MCP signature".to_string(),
            ],
            rss_bytes: 512 * 1024 * 1024,
            swap_bytes: 384 * 1024 * 1024,
            wrapper_pids: vec![9099],
            wrapper_chain: vec!["npx".to_string(), "node".to_string()],
            age_secs: 4200,
            cmdline_preview: "node playwright-mcp".to_string(),
            ports: vec![35535],
            gpu_dedicated_bytes: None,
            gpu_shared_bytes: None,
            wddm_spill: false,
            children: vec![],
        };

        let gpu = if gpu_none {
            GpuSnapshot {
                devices: vec![GpuDeviceInfo {
                    name: "Apple Silicon".to_string(),
                    backend: "macos-unified".to_string(),
                    total_vram_bytes: None,
                    used_vram_bytes: None,
                    utilization_pct: None,
                    temperature_c: None,
                    honesty_note: Some("Unified memory VRAM unavailable without root.".to_string()),
                }],
                per_process: vec![],
                ollama_reachable: false,
                ollama_models: vec![],
                wddm_spill_count: 0,
                stuck_vram_count: 0,
            }
        } else {
            GpuSnapshot {
                devices: vec![GpuDeviceInfo {
                    name: "RTX 5060".to_string(),
                    backend: "nvml+pdh-wddm".to_string(),
                    total_vram_bytes: Some(8151 * 1024 * 1024),
                    used_vram_bytes: Some(6400 * 1024 * 1024),
                    utilization_pct: Some(72),
                    temperature_c: Some(66),
                    honesty_note: Some(
                        "WDDM PDH may slightly overcount shared surfaces.".to_string(),
                    ),
                }],
                per_process: vec![GpuProcessUsage {
                    source: "mock".into(),
                    pid: 7700,
                    dedicated_bytes: Some(5 * 1024 * 1024 * 1024),
                    shared_bytes: Some(1433 * 1024 * 1024),
                    wddm_spill: true,
                }],
                ollama_reachable: true,
                ollama_models: vec![
                    OllamaModelInfo {
                        context_length: Some(8192),
                        name: "qwen3.8:27b".to_string(),
                        size_bytes: 16 * 1024 * 1024 * 1024,
                        size_vram_bytes: 6 * 1024 * 1024 * 1024,
                        size_cpu_bytes: 10 * 1024 * 1024 * 1024,
                        gpu_pct: 37.5,
                        expires_at: None,
                        status: Some("running".to_string()),
                        stuck_vram: false,
                        runner_pid: Some(7700),
                    },
                    OllamaModelInfo {
                        context_length: Some(8192),
                        name: "llama3.2:8b".to_string(),
                        size_bytes: 4 * 1024 * 1024 * 1024,
                        size_vram_bytes: 2 * 1024 * 1024 * 1024,
                        size_cpu_bytes: 2 * 1024 * 1024 * 1024,
                        gpu_pct: 50.0,
                        expires_at: None,
                        status: Some("Stopping...".to_string()),
                        stuck_vram: true,
                        runner_pid: Some(7701),
                    },
                ],
                wddm_spill_count: 1,
                stuck_vram_count: 1,
            }
        };

        Snapshot {
            inference: vec![],
            system_memory: None,
            details: Default::default(),
            schema_version: SCHEMA_VERSION,
            timestamp_utc: "2026-12-30T12:00:00Z".to_string(),
            platform: if gpu_none { "macos" } else { "windows" }.to_string(),
            mock_mode: true,
            kpis: KpiSummary {
                total_ai_rss_bytes: 3_260 * 1024 * 1024,
                total_ai_swap_bytes: 840 * 1024 * 1024,
                active_mcp_count: 1,
                duplicate_mcp_count: 0,
                detached_mcp_count: 0,
                orphan_mcp_count: 1,
                orphan_reclaimable_bytes: 896 * 1024 * 1024,
                local_ports_count: 2,
                exposed_ports_count: 1,
                vram_used_bytes: if gpu_none {
                    None
                } else {
                    Some(6400 * 1024 * 1024)
                },
                vram_total_bytes: if gpu_none {
                    None
                } else {
                    Some(8151 * 1024 * 1024)
                },
                wddm_spill_bytes: if gpu_none { 0 } else { 1433 * 1024 * 1024 },
                wddm_spill_alert: !gpu_none,
                stuck_vram_alert: !gpu_none,
                wsl_vmmem_bytes: 2304 * 1024 * 1024,
            },
            trees: vec![claude_root, vmmem],
            orphans: vec![orphan],
            protected: vec![
                ProtectedSummary {
                    pid: 1001,
                    name: "Code.exe".to_string(),
                    reason: ProtectionReason::ImmutableExclusion("code".to_string()),
                    rss_bytes: 420 * 1024 * 1024,
                    ports: vec![],
                },
                ProtectedSummary {
                    pid: 1002,
                    name: "codex-windows-sandbox-service.exe".to_string(),
                    reason: ProtectionReason::AccessDeniedFailClosed,
                    rss_bytes: 18 * 1024 * 1024,
                    ports: vec![],
                },
            ],
            ports: vec![
                PortBinding {
                    port: 5173,
                    local_addr: "127.0.0.1".to_string(),
                    protocol: "tcp".to_string(),
                    pid: 3001,
                    process_name: "node.exe".to_string(),
                    exposed: false,
                    owner_state: ProcessState::Active,
                    agent: AgentKind::Unknown,
                },
                PortBinding {
                    port: 11434,
                    local_addr: "127.0.0.1".to_string(),
                    protocol: "tcp".to_string(),
                    pid: 3002,
                    process_name: "ollama.exe".to_string(),
                    exposed: false,
                    owner_state: ProcessState::Active,
                    agent: AgentKind::Unknown,
                },
                PortBinding {
                    port: 35535,
                    local_addr: "0.0.0.0".to_string(),
                    protocol: "tcp".to_string(),
                    pid: 9100,
                    process_name: "playwright-mcp".to_string(),
                    exposed: true,
                    owner_state: ProcessState::Orphan,
                    agent: AgentKind::Cursor,
                },
            ],
            gpu,
            warnings: if gpu_none {
                vec![]
            } else {
                vec!["SHARED GPU MEM active (1.4 GiB); exposed 0.0.0.0:35535".to_string()]
            },
        }
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn filter_sort_and_inspect_are_read_only() {
        let mut app = AppState::new(
            localtop_core::collect_mock_snapshot(),
            true,
            Default::default(),
            1000,
        );
        let original = app.snapshot.clone();
        let press =
            |app: &mut AppState, code| app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        for query in ["Claude Code", "mcp-remote", ":35535"] {
            press(&mut app, KeyCode::Char('/'));
            for c in query.chars() {
                press(&mut app, KeyCode::Char(c));
            }
            assert!(!app.rows().is_empty());
            press(&mut app, KeyCode::Enter);
            press(&mut app, KeyCode::Esc);
            assert!(app.filter.is_empty());
        }
        for sort in [Sort::Ram, Sort::Vram, Sort::Age, Sort::Tree] {
            press(&mut app, KeyCode::Char('s'));
            assert!(app.sort == sort);
            if sort != Sort::Tree {
                let rows = app.rows();
                let metric = |row: &FlatRow| {
                    let n = row.node().unwrap();
                    match sort {
                        Sort::Ram => n.rss_bytes,
                        Sort::Vram => n.gpu_dedicated_bytes.unwrap_or(0),
                        _ => n.age_secs,
                    }
                };
                assert!(rows
                    .windows(2)
                    .all(|pair| metric(&pair[0]) >= metric(&pair[1])));
            }
        }
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('i'));
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| render_frame(f, &app)).unwrap();
        let text = buffer_text(&term);
        assert!(text.contains("5173") && text.contains("PROTECTED") && text.contains("9320"));
        for c in ['x', 'X'] {
            press(&mut app, KeyCode::Char(c));
            assert_eq!(app.modal, ModalState::Inspect);
        }
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(app.modal, ModalState::None);
        assert_eq!(app.snapshot, original);
    }

    #[test]
    fn windows_live_uses_resident_memory_and_portable_marker() {
        let mut s = test_snapshot(false);
        s.mock_mode = false;
        let app = AppState::new(s, false, ReapConfig::default(), 1000);
        let mut term = Terminal::new(TestBackend::new(130, 36)).unwrap();
        term.draw(|f| render_frame(f, &app)).unwrap();
        let text = buffer_text(&term);
        assert!(text.contains("AI RAM (RSS)") && !text.contains("RAM+Swap"));
        assert_eq!(term.backend().buffer()[(1, 4)].symbol(), ">");
    }
    #[test]
    fn mock_dashboard_and_reap_totals() {
        let mut app = AppState::new(
            localtop_core::collect_mock_snapshot(),
            true,
            ReapConfig::default(),
            1000,
        );
        let mut term = Terminal::new(TestBackend::new(120, 30)).unwrap();
        term.draw(|f| render_frame(f, &app)).unwrap();
        let text = buffer_text(&term);
        assert!(text.contains("more") && text.contains("mcp-remote"));
        assert_eq!(text.matches("SHARED GPU MEM").count(), 1);
        assert!(text.contains("PID 19204"));
        assert_eq!(term.backend().buffer()[(17, 4)].fg, Color::White);
        app.snapshot.ports.last_mut().unwrap().process_name =
            "long_process_name_for_truncation".into();
        term.draw(|f| render_frame(f, &app)).unwrap();
        assert!(buffer_text(&term).contains("\u{2026} EXPOSED"));
        let k = &app.snapshot.kpis;
        let expected = k.total_ai_rss_bytes + k.total_ai_swap_bytes - k.orphan_reclaimable_bytes;
        app.execute_reap_orphans();
        let k = &app.snapshot.kpis;
        assert_eq!(k.total_ai_rss_bytes + k.total_ai_swap_bytes, expected);
        assert_eq!(k.orphan_mcp_count, 0);
    }

    #[test]
    fn renders_all_modals_at_supported_sizes() {
        let modals = [
            ModalState::None,
            ModalState::DryRun,
            ModalState::ConfirmKillSelected,
            ModalState::ConfirmReapOrphans,
            ModalState::Help,
            ModalState::Baseline,
            ModalState::Inspect,
        ];
        for (w, h) in [(80, 24), (120, 35), (120, 36), (160, 45)] {
            for modal in modals {
                let mut app =
                    AppState::new(test_snapshot(false), true, ReapConfig::default(), 1000);
                app.modal = modal;
                let backend = TestBackend::new(w, h);
                let mut term = Terminal::new(backend).unwrap();
                term.draw(|f| render_frame(f, &app)).unwrap();
                let txt = buffer_text(&term);
                assert!(txt.contains("RAM+Swap AI"), "missing KPI bar at {w}x{h}");
                match modal {
                    ModalState::None => {
                        assert!(
                            txt.contains("ORPHANS"),
                            "missing ORPHANS section at {w}x{h}"
                        );
                        assert!(
                            txt.contains("EXPOSED"),
                            "missing EXPOSED port flag at {w}x{h}"
                        );
                        assert!(
                            txt.contains("SHARED GPU MEM"),
                            "missing SHARED GPU MEM at {w}x{h}"
                        );
                        assert!(txt.contains("STUCK-VRAM"), "missing STUCK-VRAM at {w}x{h}");
                    }
                    ModalState::DryRun => {
                        assert!(txt.contains("PROTECTED"), "missing PROTECTED at {w}x{h}");
                    }
                    ModalState::ConfirmKillSelected => {
                        assert!(
                            txt.contains("Confirm Terminate"),
                            "missing kill modal at {w}x{h}"
                        );
                    }
                    ModalState::ConfirmReapOrphans => {
                        assert!(txt.contains("Reap"), "missing reap modal at {w}x{h}");
                    }
                    ModalState::Baseline => assert!(txt.contains("Baseline")),
                    ModalState::Inspect => assert!(txt.contains("Process inspector")),
                    ModalState::Help => {
                        assert!(
                            txt.contains("Fail-Closed"),
                            "missing safety contract at {w}x{h}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn renders_em_dash_when_vram_is_none() {
        let app = AppState::new(test_snapshot(true), true, ReapConfig::default(), 1000);
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| render_frame(f, &app)).unwrap();
        let txt = buffer_text(&term);
        assert!(txt.contains('—'), "expected em dash for None VRAM");
        assert!(
            txt.contains("VRAM: — / —"),
            "expected honest 'VRAM: — / —' line in GPU pane, got:\n{txt}"
        );
        assert!(!txt.contains("VRAM: 0"));
        assert!(!txt.contains("0 MB"));
    }

    #[test]
    fn fold_and_mock_reap_update_state_and_kpis() {
        let mut app = AppState::new(test_snapshot(false), true, ReapConfig::default(), 1000);
        let initial_rows = app.rows().len();
        app.toggle_fold();
        assert!(app.rows().len() < initial_rows);
        app.toggle_fold();
        assert_eq!(app.rows().len(), initial_rows);

        let ram_before =
            app.snapshot.kpis.total_ai_rss_bytes + app.snapshot.kpis.total_ai_swap_bytes;
        app.execute_reap_orphans();
        let ram_after =
            app.snapshot.kpis.total_ai_rss_bytes + app.snapshot.kpis.total_ai_swap_bytes;
        assert_eq!(app.snapshot.orphans.len(), 0);
        assert_eq!(app.snapshot.kpis.orphan_mcp_count, 0);
        assert!(ram_after < ram_before);
        let msg = app.status_message.unwrap();
        assert!(msg.contains("0 active sessions harmed"));
    }

    #[test]
    fn vram_gauge_and_sparkline_render_and_respect_honest_none() {
        let app = AppState::new(test_snapshot(false), true, ReapConfig::default(), 1000);
        let mut term = Terminal::new(TestBackend::new(130, 36)).unwrap();
        term.draw(|f| render_frame(f, &app)).unwrap();
        let txt = buffer_text(&term);
        assert!(txt.contains("79%"), "expected VRAM gauge pct in:\n{txt}");
        assert!(txt.contains("VRAM History"));
        assert!(txt.contains("AI RAM History"));
        for forbidden in ['▁', '▂', '▃', '▅', '▆', '▇'] {
            assert!(
                !txt.contains(forbidden),
                "console-unsafe bar glyph {forbidden:?} rendered"
            );
        }

        let none_app = AppState::new(test_snapshot(true), true, ReapConfig::default(), 1000);
        let mut term_none = Terminal::new(TestBackend::new(120, 35)).unwrap();
        term_none.draw(|f| render_frame(f, &none_app)).unwrap();
        let none_txt = buffer_text(&term_none);
        assert!(none_txt.contains("VRAM: — / —"));
        assert!(!none_txt.contains("VRAM History"));
        assert!(!none_txt.contains("0%"));
        assert!(!none_txt.contains("0 MB"));
    }

    #[test]
    fn ports_noise_filter_prioritizes_ai_dev_and_toggles_with_p() {
        let mut s = test_snapshot(false);
        s.ports.push(PortBinding {
            port: 7768,
            local_addr: "127.0.0.1".into(),
            protocol: "tcp".into(),
            pid: 4001,
            process_name: "Spotify.exe".into(),
            exposed: false,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        });
        s.ports.push(PortBinding {
            port: 49701,
            local_addr: "0.0.0.0".into(),
            protocol: "tcp".into(),
            pid: 4002,
            process_name: "OVRServer_x64.exe".into(),
            exposed: true,
            owner_state: ProcessState::Active,
            agent: AgentKind::Unknown,
        });
        let mut app = AppState::new(s, true, ReapConfig::default(), 1000);
        let mut term = Terminal::new(TestBackend::new(130, 36)).unwrap();
        term.draw(|f| render_frame(f, &app)).unwrap();
        let txt = buffer_text(&term);
        assert!(!txt.contains("OVRServer_x64.exe"));
        assert!(!txt.contains("Spotify.exe"));
        assert!(txt.contains("ollama.exe"));
        assert!(txt.contains("+2 other (1 exp)"));

        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(app.show_all_ports);
        term.draw(|f| render_frame(f, &app)).unwrap();
        let txt_all = buffer_text(&term);
        assert!(txt_all.contains("OVRServer_x64.exe"));
        assert!(txt_all.contains("Spotify.exe"));
        assert!(txt_all.contains("[All · p:AI/Dev]"));

        // Inspecting last visible port targets OVRServer_x64.exe (PID 4002).
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        for _ in 0..4 {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        term.draw(|f| render_frame(f, &app)).unwrap();
        assert!(buffer_text(&term).contains("4002"));
    }

    #[test]
    fn tree_displays_vram_badge_for_gpu_process() {
        let mut s = test_snapshot(false);
        s.trees.push(CollapsedNode {
            pid: 7700,
            ppid: 3002,
            creation_time_raw: 1009,
            display_name: "llama-server.exe".into(),
            agent: AgentKind::Unknown,
            role: NodeRole::OllamaRunner,
            state: ProcessState::Active,
            protection: Some(ProtectionReason::ImmutableExclusion("llama-server".into())),
            evidence: vec![],
            rss_bytes: 745 * 1024 * 1024,
            swap_bytes: 0,
            wrapper_pids: vec![],
            wrapper_chain: vec![],
            age_secs: 600,
            cmdline_preview: "llama-server".into(),
            ports: vec![61153],
            gpu_dedicated_bytes: None,
            gpu_shared_bytes: None,
            wddm_spill: false,
            children: vec![],
        });
        let app = AppState::new(s, true, ReapConfig::default(), 1000);
        let mut term = Terminal::new(TestBackend::new(130, 36)).unwrap();
        term.draw(|f| render_frame(f, &app)).unwrap();
        let txt = buffer_text(&term);
        assert!(txt.contains("5.0 GiB VRAM"), "expected VRAM badge:\n{txt}");
    }

    #[test]
    fn footer_fills_full_terminal_width() {
        let app = AppState::new(test_snapshot(false), true, ReapConfig::default(), 1000);
        for (w, h) in [(80, 24), (120, 35), (160, 45)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| render_frame(f, &app)).unwrap();
            let buf = term.backend().buffer();
            assert_eq!(
                buf[(w - 1, h - 1)].bg,
                Color::DarkGray,
                "footer gap at {w}x{h}"
            );
        }
    }
}

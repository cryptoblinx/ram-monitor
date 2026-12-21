//! Layout of the console screen, as plain data: lines made of styled pieces of text.
//! No terminal calls here, so everything can be tested as text. `tui.rs` draws it.
//!
//! Rules: numbers in view, no paths and no process ids, alerts only when something is wrong.

use crate::snapshot::{GroupView, SessionView, Snapshot};
use std::collections::HashSet;

const MIN_WIDTH: usize = 72;
const MAX_WIDTH: usize = 110;
const ALERT_PCT: u64 = 85;
const PAGE_STEP: usize = 5;
const BAR_CELLS: usize = 14;
const MIN_GROUP_MB: u64 = 20;
const MAX_GROUPS: usize = 18;
const MAX_CONTAINERS: usize = 14;
const UNATTRIBUTED_LABEL: &str = "Inside Windows (kernel, drivers, shared memory)";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    Plain,
    Dim,
    Heading,
    Accent,
    Ok,
    Alert,
    Bold,
}

#[derive(Clone, Debug)]
pub struct Seg {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub segs: Vec<Seg>,
    /// Key of the session or group this line opens, when it can be selected.
    pub item: Option<String>,
    pub selected: bool,
}

impl Line {
    fn new() -> Self {
        Self::default()
    }

    fn with(mut self, text: impl Into<String>, style: Style) -> Self {
        self.segs.push(Seg {
            text: text.into(),
            style,
        });
        self
    }

    fn item(mut self, key: String) -> Self {
        self.item = Some(key);
        self
    }

    pub fn plain(&self) -> String {
        self.segs.iter().map(|s| s.text.as_str()).collect()
    }

    #[cfg(test)]
    pub fn width(&self) -> usize {
        self.segs.iter().map(|s| s.text.chars().count()).sum()
    }
}

pub struct Layout {
    /// Always visible at the top.
    pub pinned: Vec<Line>,
    /// Scrollable part.
    pub body: Vec<Line>,
    /// Always visible at the bottom.
    pub footer: Line,
    /// Body line index of each selectable item, in order.
    pub item_lines: Vec<usize>,
    pub item_keys: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Toggle,
}

#[derive(Default)]
pub struct UiState {
    pub selected: usize,
    pub expanded: HashSet<String>,
    pub scroll: usize,
}

impl UiState {
    pub fn apply(&mut self, action: Action, layout: &Layout, view_h: usize) {
        let n = layout.item_keys.len();
        if n == 0 {
            self.scroll = 0;
            return;
        }
        self.selected = self.selected.min(n - 1);
        match action {
            Action::Up => self.selected = self.selected.saturating_sub(1),
            Action::Down => self.selected = (self.selected + 1).min(n - 1),
            Action::PageUp => self.selected = self.selected.saturating_sub(PAGE_STEP),
            Action::PageDown => self.selected = (self.selected + PAGE_STEP).min(n - 1),
            Action::Home => self.selected = 0,
            Action::End => self.selected = n - 1,
            Action::Toggle => {
                let key = &layout.item_keys[self.selected];
                if !self.expanded.remove(key) {
                    self.expanded.insert(key.clone());
                }
            }
        }
        self.follow(layout, view_h);
    }

    /// Keeps the selected line inside the visible part of the body.
    pub fn follow(&mut self, layout: &Layout, view_h: usize) {
        let n = layout.item_lines.len();
        if n == 0 || view_h == 0 {
            self.scroll = 0;
            return;
        }
        self.selected = self.selected.min(n - 1);
        let line = layout.item_lines[self.selected];
        if self.selected == 0 {
            self.scroll = 0; // show the headings above the first item
        } else if line < self.scroll {
            self.scroll = line;
        } else if line >= self.scroll + view_h {
            self.scroll = line + 1 - view_h;
        }
        self.scroll = self.scroll.min(layout.body.len().saturating_sub(view_h));
    }
}

// ---------- number and text helpers ----------

pub fn gb(mb: u64) -> String {
    format!("{:.1}", mb as f64 / 1024.0)
}

pub fn size(mb: u64) -> String {
    if mb >= 1024 {
        format!("{} GB", gb(mb))
    } else {
        format!("{mb} MB")
    }
}

pub fn duration(min: u64) -> String {
    if min < 60 {
        format!("{min} min")
    } else if min.is_multiple_of(60) {
        format!("{} h", min / 60)
    } else {
        format!("{} h {} min", min / 60, min % 60)
    }
}

fn fit(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n > w {
        let mut t: String = s.chars().take(w.saturating_sub(1)).collect();
        t.push('…');
        t
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

fn right(s: &str, w: usize) -> String {
    let n = s.chars().count();
    format!("{}{s}", " ".repeat(w.saturating_sub(n)))
}

fn bar(fraction: f64, cells: usize) -> String {
    let filled = ((fraction.clamp(0.0, 1.0) * cells as f64).round() as usize).min(cells);
    format!("{}{}", "█".repeat(filled), "░".repeat(cells - filled))
}

/// Session titles; the same title twice gets "#1", "#2", numbered by age (oldest first) so names stay stable.
fn session_names(sessions: &[SessionView]) -> Vec<String> {
    let mut order: Vec<usize> = (0..sessions.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(sessions[i].age_min));
    let mut totals: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for s in sessions {
        *totals.entry(s.label.as_str()).or_insert(0) += 1;
    }
    let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut names = vec![String::new(); sessions.len()];
    for i in order {
        let label = sessions[i].label.as_str();
        let n = seen.entry(label).or_insert(0);
        *n += 1;
        names[i] = if totals[label] > 1 {
            format!("{label} #{n}")
        } else {
            label.to_string()
        };
    }
    names
}

fn heading(text: &str) -> Line {
    Line::new().with(text.to_uppercase(), Style::Heading)
}

// ---------- layout ----------

pub fn layout(snap: &Snapshot, ui: &UiState, width: usize, age_secs: u64) -> Layout {
    let w = width.clamp(MIN_WIDTH, MAX_WIDTH);
    let mut body: Vec<Line> = Vec::new();
    waste_section(snap, &mut body, w);
    sessions_section(snap, ui, &mut body, w);
    hidden_section(snap, &mut body, w);
    groups_section(snap, ui, &mut body, w);

    let item_lines: Vec<usize> = body
        .iter()
        .enumerate()
        .filter(|(_, l)| l.item.is_some())
        .map(|(i, _)| i)
        .collect();
    let item_keys: Vec<String> = item_lines
        .iter()
        .filter_map(|&i| body[i].item.clone())
        .collect();
    if let Some(&line) = item_lines.get(ui.selected.min(item_lines.len().saturating_sub(1))) {
        body[line].selected = true;
    }

    let left = " ↑↓ move · Enter open · r refresh · q quit";
    let right = format!("{age_secs} s ago · monitor {}", size(snap.monitor_mb));
    let gap = w.saturating_sub(left.chars().count() + right.chars().count());
    let footer_text = if gap >= 2 {
        format!("{left}{}{right}", " ".repeat(gap))
    } else {
        left.to_string()
    };
    let footer = Line::new().with(footer_text, Style::Dim);
    Layout {
        pinned: header(snap, w),
        body,
        footer,
        item_lines,
        item_keys,
    }
}

fn header(snap: &Snapshot, w: usize) -> Vec<Line> {
    let pct = (100 * snap.used_mb).checked_div(snap.total_mb).unwrap_or(0);
    let hot = pct >= ALERT_PCT;
    let mut lines = vec![
        Line::new()
            .with("MEMORY  ", Style::Heading)
            .with(format!("{} GB", gb(snap.used_mb)), Style::Bold)
            .with(
                format!(
                    " in use of {} GB ({pct}%)   {} GB available",
                    gb(snap.total_mb),
                    gb(snap.available_mb)
                ),
                Style::Plain,
            ),
    ];
    let cells = w.saturating_sub(2);
    let fraction = snap.used_mb as f64 / snap.total_mb.max(1) as f64;
    let filled = ((fraction.clamp(0.0, 1.0) * cells as f64).round() as usize).min(cells);
    lines.push(
        Line::new()
            .with(
                "█".repeat(filled),
                if hot { Style::Alert } else { Style::Plain },
            )
            .with("░".repeat(cells - filled), Style::Dim),
    );
    if hot {
        lines.push(Line::new().with(
            format!(
                "Memory is almost full: {} GB available.",
                gb(snap.available_mb)
            ),
            Style::Alert,
        ));
    }
    lines
}

fn waste_section(snap: &Snapshot, body: &mut Vec<Line>, w: usize) {
    let waste = &snap.waste;
    body.push(Line::new());
    let mut title = heading("Wasted memory");
    title = if waste.total_mb == 0 {
        title.with("   nothing right now", Style::Ok)
    } else {
        title.with(
            format!(
                "   {}  (closing what is marked would free it)",
                size(waste.total_mb)
            ),
            Style::Accent,
        )
    };
    body.push(title);
    let rows = [
        (
            "Unused connectors",
            waste.unused_connectors_mb,
            "loaded in active sessions, 0 calls".to_string(),
        ),
        (
            "Idle sessions",
            waste.idle_sessions_mb,
            format!("more than {} h without activity", snap.idle_threshold_h),
        ),
        (
            "Untouched sessions",
            waste.untouched_sessions_mb,
            "open 15+ min, no activity since they started".to_string(),
        ),
        (
            "Orphaned processes",
            waste.orphans_mb,
            format!(
                "{} {} with no session or app",
                waste.orphan_procs,
                if waste.orphan_procs == 1 {
                    "process"
                } else {
                    "processes"
                }
            ),
        ),
    ];
    for (label, mb, hint) in rows {
        let amount = if mb == 0 { "0".to_string() } else { size(mb) };
        let hint_room = w.saturating_sub(2 + 22 + 10 + 2);
        body.push(
            Line::new()
                .with(format!("  {}", fit(label, 22)), Style::Plain)
                .with(
                    right(&amount, 10),
                    if mb == 0 { Style::Ok } else { Style::Accent },
                )
                .with(
                    format!("  {}", fit(&hint, hint_room).trim_end()),
                    Style::Dim,
                ),
        );
    }
}

fn state_word(state: &str) -> (&'static str, Style) {
    match state {
        "idle" => ("idle", Style::Accent),
        "loading" => ("loading", Style::Dim),
        _ => ("active", Style::Ok),
    }
}

fn origin_word(s: &SessionView) -> String {
    match s.origin {
        "scheduled" => "task".to_string(),
        "restored" => "at startup".to_string(),
        _ => "later".to_string(),
    }
}

fn sessions_section(snap: &Snapshot, ui: &UiState, body: &mut Vec<Line>, w: usize) {
    body.push(Line::new());
    body.push(heading(&format!(
        "Claude sessions ({})",
        snap.sessions.len()
    )));
    if snap.sessions.is_empty() {
        body.push(Line::new().with("  No Claude sessions are open.", Style::Dim));
        return;
    }
    let names = session_names(&snap.sessions);
    let title_w = w.saturating_sub(2 + 9 + 12 + 9 + 22 + 2).max(16);
    for (s, name) in snap.sessions.iter().zip(&names) {
        let key = format!("s:{name}");
        let open = ui.expanded.contains(&key);
        let (state, state_style) = state_word(s.state);
        let unused: Vec<_> = s.connectors.iter().filter(|c| c.unused).collect();
        let mut flags = String::new();
        if s.untouched {
            flags.push_str("untouched");
        }
        if !unused.is_empty() {
            if !flags.is_empty() {
                flags.push_str("  ");
            }
            flags.push_str(&format!("{} unused", unused.len()));
        }
        body.push(
            Line::new()
                .with(if open { "- " } else { "+ " }, Style::Dim)
                .with(fit(name, title_w), Style::Bold)
                .with(format!(" {}", fit(state, 8)), state_style)
                .with(format!(" {}", fit(&origin_word(s), 11)), Style::Dim)
                .with(right(&size(s.mb), 9), Style::Plain)
                .with(format!("  {}", flags), Style::Accent)
                .item(key),
        );
        if open {
            session_detail(s, body, w);
        }
    }
}

fn session_detail(s: &SessionView, body: &mut Vec<Line>, w: usize) {
    let origin = match (s.origin, &s.scheduled_task) {
        ("scheduled", Some(task)) => format!("scheduled task: {task}"),
        ("scheduled", None) => "scheduled task".to_string(),
        ("restored", _) => "restored when the app started".to_string(),
        _ => "opened after the app started".to_string(),
    };
    let idle = s.idle_min.map_or("no transcript".to_string(), |m| {
        format!("last activity {} ago", duration(m))
    });
    let project = s
        .project
        .as_ref()
        .map_or(String::new(), |p| format!("{p} · "));
    let mut how = format!("    {origin}");
    if s.untouched {
        how.push_str(" · nobody has written to it since it started");
    }
    for text in [
        format!("    {project}open for {} · {idle}", duration(s.age_min)),
        how,
    ] {
        body.push(Line::new().with(fit(&text, w).trim_end().to_string(), Style::Dim));
    }
    for c in &s.connectors {
        let calls = if c.unused {
            "unused".to_string()
        } else {
            format!(
                "{} {}",
                c.calls,
                if c.calls == 1 { "call" } else { "calls" }
            )
        };
        body.push(
            Line::new()
                .with(format!("      {}", fit(c.name, 30)), Style::Plain)
                .with(right(&size(c.mb), 9), Style::Plain)
                .with(
                    format!("   {calls}"),
                    if c.unused { Style::Accent } else { Style::Dim },
                ),
        );
    }
}

fn hidden_section(snap: &Snapshot, body: &mut Vec<Line>, w: usize) {
    body.push(Line::new());
    body.push(heading("Hidden: no window"));
    if snap.hidden.is_empty() {
        body.push(Line::new().with(
            "  No user programs are running without a window.",
            Style::Dim,
        ));
        return;
    }
    body.push(
        Line::new().with(
            fit("  Yours, with no visible window: tray or background. Closing the window does not always quit them.", w).trim_end().to_string(),
            Style::Dim,
        ),
    );
    for h in &snap.hidden {
        let name = if h.procs > 1 {
            format!("{} ×{}", h.name, h.procs)
        } else {
            h.name.clone()
        };
        let mut line = Line::new()
            .with(format!("  {}", fit(&name, 30)), Style::Plain)
            .with(
                fit(&h.group, w.saturating_sub(2 + 30 + 9 + 11).max(6)),
                Style::Dim,
            )
            .with(right(&size(h.mb), 9), Style::Plain);
        if h.no_parent {
            line = line.with("  no parent", Style::Dim);
        }
        body.push(line);
    }
}

fn groups_section(snap: &Snapshot, ui: &UiState, body: &mut Vec<Line>, w: usize) {
    body.push(Line::new());
    body.push(heading("What is using the memory"));
    // One scale for every bar, the line for memory no program owns included.
    let max = snap
        .groups
        .iter()
        .map(|g| g.mb)
        .chain(std::iter::once(snap.unattributed_mb))
        .max()
        .unwrap_or(1)
        .max(1);
    let name_w = w.saturating_sub(2 + BAR_CELLS + 10 + 6 + 3).max(16);
    let shown: Vec<&GroupView> = snap
        .groups
        .iter()
        .filter(|g| g.mb >= MIN_GROUP_MB)
        .take(MAX_GROUPS)
        .collect();
    for g in shown {
        let key = format!("g:{}", g.name);
        let open = ui.expanded.contains(&key);
        body.push(
            Line::new()
                .with(if open { "- " } else { "+ " }, Style::Dim)
                .with(fit(&g.name, name_w), Style::Plain)
                .with(
                    format!(" {} ", bar(g.mb as f64 / max as f64, BAR_CELLS)),
                    Style::Dim,
                )
                .with(right(&size(g.mb), 9), Style::Plain)
                .with(right(&g.procs.to_string(), 5), Style::Dim)
                .item(key),
        );
        if open {
            for p in &g.top {
                let name = if p.procs > 1 {
                    format!("{} ×{}", p.name, p.procs)
                } else {
                    p.name.clone()
                };
                let mut line = Line::new()
                    .with(format!("      {}", fit(&name, 30)), Style::Plain)
                    .with(right(&size(p.mb), 9), Style::Plain);
                if g.tagged && !p.windowed {
                    line = line.with("  no window", Style::Accent);
                }
                if g.tagged && p.no_parent {
                    line = line.with("  no parent", Style::Dim);
                }
                body.push(line);
            }
            container_lines(g, body, w);
        }
    }
    // What no program owns. Not a group (nothing to expand, nothing to close): one plain line,
    // so the rows above plus this one add up to the "in use" figure of the header.
    if snap.unattributed_mb >= MIN_GROUP_MB {
        body.push(
            Line::new()
                .with("  ", Style::Dim)
                .with(fit(UNATTRIBUTED_LABEL, name_w), Style::Dim)
                .with(
                    format!(
                        " {} ",
                        bar(snap.unattributed_mb as f64 / max as f64, BAR_CELLS)
                    ),
                    Style::Dim,
                )
                .with(right(&size(snap.unattributed_mb), 9), Style::Dim),
        );
    }
}

/// What each Docker container really uses, under the Docker/WSL group (only that group has any).
fn container_lines(g: &GroupView, body: &mut Vec<Line>, w: usize) {
    if g.containers.is_empty() {
        return;
    }
    let stale = match g.containers_age_s {
        Some(age) if age >= 60 => format!(" (reading from {} ago)", duration(age / 60)),
        _ => String::new(),
    };
    let dim = |text: String| Line::new().with(fit(&text, w).trim_end().to_string(), Style::Dim);
    body.push(dim(format!("      Docker containers, real RAM{stale}")));
    for c in g.containers.iter().take(MAX_CONTAINERS) {
        body.push(
            Line::new()
                .with(format!("        {}", fit(&c.name, 32)), Style::Plain)
                .with(right(&size(c.mb), 9), Style::Plain),
        );
    }
    if g.containers.len() > MAX_CONTAINERS {
        body.push(dim(format!(
            "        (and {} more)",
            g.containers.len() - MAX_CONTAINERS
        )));
    }
    let total: u64 = g.containers.iter().map(|c| c.mb).sum();
    body.push(dim(format!(
        "      They add up to {} · Windows counts the virtual machine as {}",
        size(total),
        size(g.mb)
    )));
}

/// The whole screen as text (no scrolling, no colours): used by `--frame` and by the tests.
pub fn render_plain(layout: &Layout) -> String {
    layout
        .pinned
        .iter()
        .chain(layout.body.iter())
        .chain(std::iter::once(&layout.footer))
        .map(|l| l.plain().trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{ConnectorView, ContainerView, HiddenView, ProgramView, Waste};

    fn connector(name: &'static str, mb: u64, calls: u32) -> ConnectorView {
        ConnectorView {
            name,
            mb,
            calls,
            unused: calls == 0,
        }
    }

    fn session(label: &str, origin: &'static str, untouched: bool, age: u64) -> SessionView {
        SessionView {
            label: label.into(),
            project: Some("my-app".into()),
            state: "active",
            origin,
            scheduled_task: None,
            untouched,
            age_min: age,
            idle_min: Some(3),
            mb: 954,
            connectors: vec![
                connector("desktop-commander", 277, 0),
                connector("obsidian", 57, 4),
            ],
        }
    }

    fn group(name: &str, mb: u64, tagged: bool, top: Vec<ProgramView>) -> GroupView {
        GroupView {
            name: name.into(),
            mb,
            procs: 3,
            tagged,
            top,
            containers: Vec::new(),
            containers_age_s: None,
        }
    }

    fn docker_group(age: Option<u64>, names: &[(&str, u64)]) -> GroupView {
        GroupView {
            containers: names
                .iter()
                .map(|(n, mb)| ContainerView {
                    name: (*n).into(),
                    mb: *mb,
                })
                .collect(),
            containers_age_s: age,
            ..group(
                "Docker / WSL (virtual machine)",
                2_100,
                false,
                vec![program("vmmemWSL", 2_100, false, false)],
            )
        }
    }

    fn with_docker(age: Option<u64>, names: &[(&str, u64)]) -> (Snapshot, UiState) {
        let mut snap = sample();
        snap.groups.push(docker_group(age, names));
        let mut ui = UiState::default();
        ui.expanded
            .insert("g:Docker / WSL (virtual machine)".into());
        (snap, ui)
    }

    #[test]
    fn opening_the_docker_group_lists_each_container_and_the_comparison() {
        let (snap, ui) = with_docker(Some(5), &[("worker-1", 978), ("db-1", 243), ("tiny", 3)]);
        let out = text(&snap, &ui, 100);
        assert!(out.contains("Docker containers, real RAM"), "{out}");
        assert!(
            !out.contains("reading from"),
            "a fresh reading says nothing about its age"
        );
        assert!(
            out.lines()
                .any(|l| l.contains("worker-1") && l.contains("978 MB"))
        );
        assert!(
            out.lines()
                .any(|l| l.contains("db-1") && l.contains("243 MB"))
        );
        assert!(
            out.contains("They add up to 1.2 GB · Windows counts the virtual machine as 2.1 GB"),
            "{out}"
        );
    }

    #[test]
    fn an_old_docker_reading_says_how_old_it_is() {
        let (snap, ui) = with_docker(Some(125), &[("x", 10)]);
        assert!(text(&snap, &ui, 100).contains("(reading from 2 min ago)"));
    }

    #[test]
    fn containers_stay_hidden_until_the_group_is_open_or_when_there_are_none() {
        let (snap, _) = with_docker(Some(5), &[("worker-1", 978)]);
        assert!(!text(&snap, &UiState::default(), 100).contains("worker-1"));
        let (snap, ui) = with_docker(None, &[]);
        assert!(!text(&snap, &ui, 100).contains("Docker containers"));
    }

    #[test]
    fn a_long_container_list_is_capped_and_fits_a_narrow_screen() {
        let many: Vec<(String, u64)> = (0..20)
            .map(|i| (format!("c-{i:02}-long-container-name"), 100 - i))
            .collect();
        let refs: Vec<(&str, u64)> = many.iter().map(|(n, m)| (n.as_str(), *m)).collect();
        let (snap, ui) = with_docker(Some(90), &refs);
        let l = layout(&snap, &ui, 72, 0);
        for line in l
            .pinned
            .iter()
            .chain(&l.body)
            .chain(std::iter::once(&l.footer))
        {
            assert!(
                line.width() <= 72,
                "{} chars in {:?}",
                line.width(),
                line.plain()
            );
        }
        let out = render_plain(&l);
        assert!(out.contains("(and 6 more)"));
        assert!(out.contains("c-13-long-container-name"));
        assert!(!out.contains("c-14-"), "only the first 14 are listed");
    }

    fn program(name: &str, mb: u64, windowed: bool, no_parent: bool) -> ProgramView {
        ProgramView {
            name: name.into(),
            mb,
            procs: 1,
            windowed,
            no_parent,
        }
    }

    fn sample() -> Snapshot {
        Snapshot {
            at: 0,
            total_mb: 32_370,
            used_mb: 20_900,
            available_mb: 11_470,
            monitor_mb: 9,
            unattributed_mb: 5_200,
            idle_threshold_h: 3,
            waste: Waste {
                unused_connectors_mb: 2_360,
                idle_sessions_mb: 0,
                untouched_sessions_mb: 712,
                orphans_mb: 12,
                orphan_procs: 1,
                total_mb: 3_084,
            },
            sessions: vec![
                session("Refactor the billing module", "later", false, 22),
                session("Write the release notes", "later", true, 59),
                session("Explain the build error", "restored", false, 70),
            ],
            hidden: vec![
                HiddenView {
                    name: "SyncTool".into(),
                    group: "Other".into(),
                    mb: 130,
                    procs: 2,
                    no_parent: true,
                },
                HiddenView {
                    name: "TrayHelper".into(),
                    group: "Other".into(),
                    mb: 79,
                    procs: 1,
                    no_parent: false,
                },
            ],
            groups: vec![
                group(
                    "Other",
                    1_400,
                    true,
                    vec![
                        program("SyncTool", 130, false, true),
                        program("Notepad", 50, true, false),
                    ],
                ),
                group(
                    "Claude app (window)",
                    2_100,
                    false,
                    vec![program("claude", 2_100, true, false)],
                ),
                group("Tiny", 5, false, vec![]),
            ],
        }
    }

    fn text(snap: &Snapshot, ui: &UiState, width: usize) -> String {
        render_plain(&layout(snap, ui, width, 2))
    }

    #[test]
    fn header_shows_numbers_and_no_alert_below_85_percent() {
        let out = text(&sample(), &UiState::default(), 100);
        assert!(
            out.contains("MEMORY  20.4 GB in use of 31.6 GB (64%)   11.2 GB available"),
            "{out}"
        );
        assert!(!out.contains("almost full"));
        let mut hot = sample();
        hot.used_mb = 28_000;
        hot.available_mb = 4_370;
        assert!(
            text(&hot, &UiState::default(), 100)
                .contains("Memory is almost full: 4.3 GB available.")
        );
    }

    #[test]
    fn waste_section_lists_the_four_kinds_and_the_total() {
        let out = text(&sample(), &UiState::default(), 100);
        assert!(out.contains("WASTED MEMORY   3.0 GB"), "{out}");
        assert!(out.contains("Unused connectors") && out.contains("2.3 GB"));
        assert!(out.contains("Idle sessions") && out.contains("more than 3 h without activity"));
        assert!(out.contains("Untouched sessions") && out.contains("712 MB"));
        assert!(
            out.contains("Orphaned processes") && out.contains("1 process with no session or app")
        );
        let mut clean = sample();
        clean.waste = Waste::default();
        assert!(text(&clean, &UiState::default(), 100).contains("nothing right now"));
    }

    #[test]
    fn session_rows_show_title_state_origin_size_and_flags() {
        let out = text(&sample(), &UiState::default(), 100);
        assert!(out.contains("CLAUDE SESSIONS (3)"));
        let scraper = out
            .lines()
            .find(|l| l.contains("Write the release notes"))
            .unwrap();
        assert!(
            scraper.contains("active") && scraper.contains("later") && scraper.contains("954 MB"),
            "{scraper}"
        );
        assert!(
            scraper.contains("untouched") && scraper.contains("1 unused"),
            "{scraper}"
        );
        let restored = out
            .lines()
            .find(|l| l.contains("Explain the build"))
            .unwrap();
        assert!(restored.contains("at startup"), "{restored}");
        assert!(
            !out.contains("desktop-commander"),
            "collapsed rows do not list connectors"
        );
    }

    #[test]
    fn same_title_twice_is_numbered_by_age_oldest_first() {
        let mut snap = sample();
        snap.sessions = vec![
            session("my-app", "later", false, 10),
            session("my-app", "later", false, 90),
        ];
        let out = text(&snap, &UiState::default(), 100);
        let rows: Vec<&str> = out.lines().filter(|l| l.contains("my-app #")).collect();
        assert_eq!(rows.len(), 2);
        assert!(
            rows[0].contains("my-app #2") && rows[1].contains("my-app #1"),
            "{rows:?}"
        );
    }

    #[test]
    fn expanding_a_session_shows_its_connectors_and_why() {
        let mut ui = UiState::default();
        ui.expanded.insert("s:Write the release notes".into());
        let out = text(&sample(), &ui, 100);
        assert!(out.contains("- Write the release notes"));
        assert!(out.contains("my-app · open for 59 min · last activity 3 min ago"));
        assert!(out.contains("nobody has written to it since it started"));
        assert!(out.lines().any(|l| l.contains("desktop-commander")
            && l.contains("277 MB")
            && l.contains("unused")));
        assert!(
            out.lines()
                .any(|l| l.contains("obsidian") && l.contains("4 calls"))
        );
    }

    #[test]
    fn hidden_section_lists_programs_with_the_parent_tag() {
        let out = text(&sample(), &UiState::default(), 100);
        assert!(out.contains("HIDDEN: NO WINDOW"));
        assert!(
            out.lines().any(|l| l.contains("SyncTool ×2")
                && l.contains("130 MB")
                && l.contains("no parent"))
        );
        let tabtip = out.lines().find(|l| l.contains("TrayHelper")).unwrap();
        assert!(!tabtip.contains("no parent"));
        let mut none = sample();
        none.hidden.clear();
        assert!(
            text(&none, &UiState::default(), 100)
                .contains("No user programs are running without a window.")
        );
    }

    #[test]
    fn groups_expand_to_programs_with_window_tags_only_where_they_matter() {
        let mut ui = UiState::default();
        ui.expanded.insert("g:Other".into());
        ui.expanded.insert("g:Claude app (window)".into());
        let out = text(&sample(), &ui, 100);
        let grok = out.lines().find(|l| l.contains("      SyncTool")).unwrap();
        assert!(
            grok.contains("no window") && grok.contains("no parent"),
            "{grok}"
        );
        let notepad = out.lines().find(|l| l.contains("Notepad")).unwrap();
        assert!(!notepad.contains("no window"), "{notepad}");
        let claude = out.lines().find(|l| l.contains("      claude")).unwrap();
        assert!(
            !claude.contains("no window"),
            "untagged groups never show window tags: {claude}"
        );
        assert!(!out.contains("Tiny"), "tiny groups are left out");
    }

    #[test]
    fn memory_no_program_owns_gets_its_own_line_under_the_groups() {
        let out = text(&sample(), &UiState::default(), 100);
        let line = out
            .lines()
            .find(|l| l.contains("Inside Windows"))
            .expect("the line for memory no program owns");
        assert!(line.contains("5.1 GB"), "{line}");
        let groups_at = out.find("WHAT IS USING THE MEMORY").unwrap();
        assert!(out.find("Inside Windows").unwrap() > groups_at);

        let mut none = sample();
        none.unattributed_mb = 0;
        assert!(!text(&none, &UiState::default(), 100).contains("Inside Windows"));
    }

    #[test]
    fn nothing_is_wider_than_the_screen_and_no_paths_or_ids_leak() {
        for width in [40, 72, 80, 100, 140] {
            let l = layout(&sample(), &UiState::default(), width, 2);
            let limit = width.clamp(MIN_WIDTH, MAX_WIDTH);
            for line in l
                .pinned
                .iter()
                .chain(&l.body)
                .chain(std::iter::once(&l.footer))
            {
                assert!(
                    line.width() <= limit,
                    "width {width}: {} chars in {:?}",
                    line.width(),
                    line.plain()
                );
            }
        }
        let out = text(&sample(), &UiState::default(), 100);
        assert!(!out.contains('\\') && !out.to_lowercase().contains("pid"));
    }

    #[test]
    fn selection_moves_clamps_and_toggles() {
        let snap = sample();
        let mut ui = UiState::default();
        let l = layout(&snap, &ui, 100, 0);
        // 3 sessions + 2 groups (the tiny one is hidden)
        assert_eq!(l.item_keys.len(), 5);
        ui.apply(Action::Up, &l, 10);
        assert_eq!(ui.selected, 0, "cannot go above the first");
        ui.apply(Action::Down, &l, 10);
        ui.apply(Action::Toggle, &l, 10);
        assert!(ui.expanded.contains(&l.item_keys[1]));
        ui.apply(Action::Toggle, &l, 10);
        assert!(ui.expanded.is_empty(), "toggling twice closes it again");
        ui.apply(Action::End, &l, 10);
        assert_eq!(ui.selected, 4);
        ui.apply(Action::Down, &l, 10);
        assert_eq!(ui.selected, 4, "cannot go below the last");
        ui.apply(Action::PageUp, &l, 10);
        assert_eq!(ui.selected, 0);
        ui.apply(Action::PageDown, &l, 10);
        assert_eq!(ui.selected, 4);
        ui.apply(Action::Home, &l, 10);
        assert_eq!(ui.selected, 0);
    }

    #[test]
    fn exactly_one_line_is_marked_selected_and_it_is_the_selected_item() {
        let snap = sample();
        let ui = UiState {
            selected: 2,
            ..UiState::default()
        };
        let l = layout(&snap, &ui, 100, 0);
        let marked: Vec<usize> = l
            .body
            .iter()
            .enumerate()
            .filter(|(_, x)| x.selected)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(marked, vec![l.item_lines[2]]);
        // A selection past the end (the list shrank) lands on the last item.
        let ui = UiState {
            selected: 99,
            ..UiState::default()
        };
        let l = layout(&snap, &ui, 100, 0);
        assert!(l.body[*l.item_lines.last().unwrap()].selected);
    }

    #[test]
    fn scrolling_keeps_the_selected_line_visible() {
        let snap = sample();
        let mut ui = UiState::default();
        let l = layout(&snap, &ui, 100, 0);
        let view_h = 6;
        for _ in 0..4 {
            ui.apply(Action::Down, &l, view_h);
            let line = l.item_lines[ui.selected];
            assert!(
                line >= ui.scroll && line < ui.scroll + view_h,
                "line {line}, scroll {}",
                ui.scroll
            );
        }
        ui.apply(Action::Home, &l, view_h);
        assert_eq!(ui.scroll, 0, "back on the first item shows the headings");
        assert!(ui.scroll <= l.body.len().saturating_sub(view_h));
    }

    #[test]
    fn number_formatting_uses_decimal_points() {
        assert_eq!(gb(1536), "1.5");
        assert_eq!(size(512), "512 MB");
        assert_eq!(size(2048), "2.0 GB");
        assert_eq!(duration(5), "5 min");
        assert_eq!(duration(60), "1 h");
        assert_eq!(duration(69), "1 h 9 min");
    }
}

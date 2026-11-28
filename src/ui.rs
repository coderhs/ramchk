//! Interactive terminal UI.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Clear, Gauge, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::advise::{self, fmt_bytes};
use crate::collect::{self, AppGroup, Collector, Proc, Safety, Snapshot};
use crate::truncate;

const REFRESH: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Memory,
    Cpu,
    Name,
}

impl SortBy {
    fn next(self) -> Self {
        match self {
            SortBy::Memory => SortBy::Cpu,
            SortBy::Cpu => SortBy::Name,
            SortBy::Name => SortBy::Memory,
        }
    }
    fn label(self) -> &'static str {
        match self {
            SortBy::Memory => "memory",
            SortBy::Cpu => "cpu",
            SortBy::Name => "name",
        }
    }
}

#[derive(Clone, PartialEq)]
enum RowRef {
    Group(usize),
    Proc(usize, usize),
}

struct Confirm {
    title: String,
    pids: Vec<u32>,
    mem: u64,
    skipped: usize,
}

pub struct App {
    col: Collector,
    snap: Snapshot,
    groups: Vec<AppGroup>, // filtered + sorted view of snap.groups
    rows: Vec<RowRef>,
    expanded: HashSet<String>,
    state: TableState,
    sort: SortBy,
    filter: String,
    typing_filter: bool,
    confirm: Option<Confirm>,
    status: Option<(String, Instant)>,
    last_refresh: Instant,
    quit: bool,
}

pub fn run(col: Collector) -> anyhow::Result<()> {
    let mut app = App::new(col);
    let mut terminal = ratatui::init();
    let res = app.event_loop(&mut terminal);
    ratatui::restore();
    res
}

impl App {
    fn new(mut col: Collector) -> Self {
        col.refresh();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL); // CPU% needs two samples
        let snap = col.refresh();
        let mut app = App {
            col,
            snap,
            groups: Vec::new(),
            rows: Vec::new(),
            expanded: HashSet::new(),
            state: TableState::default().with_selected(0),
            sort: SortBy::Memory,
            filter: String::new(),
            typing_filter: false,
            confirm: None,
            status: None,
            last_refresh: Instant::now(),
            quit: false,
        };
        app.rebuild();
        app
    }

    fn event_loop(&mut self, terminal: &mut DefaultTerminal) -> anyhow::Result<()> {
        while !self.quit {
            terminal.draw(|f| self.draw(f))?;
            let timeout = REFRESH.saturating_sub(self.last_refresh.elapsed());
            if event::poll(timeout)? {
                if let Event::Key(k) = event::read()? {
                    if k.kind == KeyEventKind::Press {
                        self.on_key(k);
                    }
                }
            }
            if self.last_refresh.elapsed() >= REFRESH {
                self.refresh();
            }
        }
        Ok(())
    }

    fn refresh(&mut self) {
        self.snap = self.col.refresh();
        self.last_refresh = Instant::now();
        self.rebuild();
    }

    /// Re-derive the visible rows, keeping the cursor on the same app/process.
    fn rebuild(&mut self) {
        let selected = self.selected_identity();

        let f = self.filter.to_lowercase();
        let mut groups: Vec<AppGroup> = self
            .snap
            .groups
            .iter()
            .filter(|g| {
                f.is_empty()
                    || g.name.to_lowercase().contains(&f)
                    || g.procs.iter().any(|p| p.name.to_lowercase().contains(&f))
            })
            .cloned()
            .collect();
        match self.sort {
            SortBy::Memory => groups.sort_by(|a, b| b.mem.cmp(&a.mem)),
            SortBy::Cpu => groups.sort_by(|a, b| b.cpu.total_cmp(&a.cpu)),
            SortBy::Name => groups.sort_by_key(|g| g.name.to_lowercase()),
        }
        self.groups = groups;

        self.rows.clear();
        for (gi, g) in self.groups.iter().enumerate() {
            self.rows.push(RowRef::Group(gi));
            if self.expanded.contains(&g.key) {
                self.rows.extend((0..g.procs.len()).map(|pi| RowRef::Proc(gi, pi)));
            }
        }

        let idx = selected
            .and_then(|(key, pid)| {
                self.rows.iter().position(|r| match r {
                    RowRef::Group(gi) => pid.is_none() && self.groups[*gi].key == key,
                    RowRef::Proc(gi, pi) => {
                        self.groups[*gi].key == key && Some(self.groups[*gi].procs[*pi].pid) == pid
                    }
                })
                // process went away: fall back to its app
                .or_else(|| {
                    self.rows.iter().position(
                        |r| matches!(r, RowRef::Group(gi) if self.groups[*gi].key == key),
                    )
                })
            })
            .unwrap_or_else(|| self.state.selected().unwrap_or(0));
        self.state.select(Some(idx.min(self.rows.len().saturating_sub(1))));
    }

    fn selected_identity(&self) -> Option<(String, Option<u32>)> {
        match self.selected()? {
            RowRef::Group(gi) => Some((self.groups[*gi].key.clone(), None)),
            RowRef::Proc(gi, pi) => {
                let g = &self.groups[*gi];
                Some((g.key.clone(), Some(g.procs[*pi].pid)))
            }
        }
    }

    fn selected(&self) -> Option<&RowRef> {
        self.rows.get(self.state.selected()?)
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    // ---------------------------------------------------------------- input

    fn on_key(&mut self, k: KeyEvent) {
        if k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        if self.confirm.is_some() {
            return self.on_confirm_key(k);
        }
        if self.typing_filter {
            match k.code {
                KeyCode::Enter => self.typing_filter = false,
                KeyCode::Esc => {
                    self.typing_filter = false;
                    self.filter.clear();
                }
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) => self.filter.push(c),
                _ => return,
            }
            self.state.select(Some(0));
            self.rebuild();
            return;
        }

        let page = 10;
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => {
                if self.filter.is_empty() {
                    self.quit = true;
                } else {
                    self.filter.clear();
                    self.rebuild();
                }
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::Up => self.move_by(-1),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::Home => self.state.select(Some(0)),
            KeyCode::End | KeyCode::Char('G') => self.state.select(Some(self.rows.len().saturating_sub(1))),
            KeyCode::Enter | KeyCode::Char(' ') => self.toggle_expand(),
            KeyCode::Right | KeyCode::Char('l') => self.set_expand(true),
            KeyCode::Left | KeyCode::Char('h') => self.set_expand(false),
            KeyCode::Char('x') | KeyCode::Char('k') | KeyCode::Delete | KeyCode::Char('d') => self.ask_kill(),
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.rebuild();
                self.set_status(format!("sorted by {}", self.sort.label()));
            }
            KeyCode::Char('g') => {
                self.col.grouped = !self.col.grouped;
                self.expanded.clear();
                self.state.select(Some(0));
                self.refresh();
                let m = if self.col.grouped { "grouped by app" } else { "showing every process" };
                self.set_status(m);
            }
            KeyCode::Char('/') => {
                self.typing_filter = true;
            }
            KeyCode::Char('r') => self.refresh(),
            _ => {}
        }
    }

    fn move_by(&mut self, d: isize) {
        if self.rows.is_empty() {
            return;
        }
        let cur = self.state.selected().unwrap_or(0) as isize;
        let next = (cur + d).clamp(0, self.rows.len() as isize - 1);
        self.state.select(Some(next as usize));
    }

    fn toggle_expand(&mut self) {
        let gi = match self.selected() {
            Some(RowRef::Group(gi)) | Some(RowRef::Proc(gi, _)) => *gi,
            None => return,
        };
        let open = self.expanded.contains(&self.groups[gi].key);
        self.set_expand(!open);
    }

    fn set_expand(&mut self, open: bool) {
        let Some(r) = self.selected().cloned() else { return };
        let gi = match r {
            RowRef::Group(gi) | RowRef::Proc(gi, _) => gi,
        };
        let key = self.groups[gi].key.clone();
        if open {
            if self.groups[gi].procs.len() > 1 {
                self.expanded.insert(key);
            }
        } else {
            self.expanded.remove(&key);
            // move the cursor up to the app row so it doesn't vanish
            if let Some(pos) = self.rows.iter().position(|r| *r == RowRef::Group(gi)) {
                self.state.select(Some(pos));
            }
        }
        self.rebuild();
    }

    fn ask_kill(&mut self) {
        let Some(r) = self.selected().cloned() else { return };
        let (g, procs): (&AppGroup, Vec<&Proc>) = match r {
            RowRef::Group(gi) => (&self.groups[gi], self.groups[gi].procs.iter().collect()),
            RowRef::Proc(gi, pi) => (&self.groups[gi], vec![&self.groups[gi].procs[pi]]),
        };
        if !g.safety.killable() {
            let why = match g.safety {
                Safety::Session => "it's running this terminal session",
                _ => "it's a system process",
            };
            self.set_status(format!("Won't kill {}: {why}", g.name));
            return;
        }
        let own: Vec<&&Proc> = procs.iter().filter(|p| p.own).collect();
        if own.is_empty() {
            self.set_status("Those processes belong to another user (try sudo)");
            return;
        }
        let title = if let RowRef::Proc(..) = r {
            format!("{} (pid {})", procs[0].name, procs[0].pid)
        } else {
            g.name.clone()
        };
        self.confirm = Some(Confirm {
            title,
            pids: own.iter().map(|p| p.pid).collect(),
            mem: own.iter().map(|p| p.mem).sum(),
            skipped: procs.len() - own.len(),
        });
    }

    fn on_confirm_key(&mut self, k: KeyEvent) {
        let force = match k.code {
            KeyCode::Char('y') | KeyCode::Enter => false,
            KeyCode::Char('F') | KeyCode::Char('f') => true,
            KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => {
                self.confirm = None;
                return;
            }
            _ => return,
        };
        let c = self.confirm.take().unwrap();
        let (ok, failed) = collect::kill(&c.pids, force);
        let sig = if force { "SIGKILL" } else { "SIGTERM" };
        let mut msg = format!("Sent {sig} to {ok} process(es) of {}: ~{} freed", c.title, fmt_bytes(c.mem));
        if failed > 0 {
            msg.push_str(&format!(", {failed} failed"));
        }
        if !force {
            msg.push_str(". Still there? select it and press x/k then F to force");
        }
        self.set_status(msg);
        // Give processes a moment to exit before re-reading.
        std::thread::sleep(Duration::from_millis(300));
        self.refresh();
    }

    // ---------------------------------------------------------------- drawing

    fn draw(&mut self, f: &mut Frame) {
        let [header, body, footer] =
            Layout::vertical([Constraint::Length(4), Constraint::Min(5), Constraint::Length(1)])
                .areas(f.area());

        self.draw_header(f, header);

        let wide = body.width >= 110;
        if wide {
            let [left, right] =
                Layout::horizontal([Constraint::Min(60), Constraint::Length(46)]).areas(body);
            self.draw_table(f, left);
            self.draw_side(f, right);
        } else {
            self.draw_table(f, body);
        }

        self.draw_footer(f, footer);

        if let Some(c) = &self.confirm {
            draw_confirm(f, c);
        }
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let s = &self.snap;
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .title(Line::from(" ramchk ").bold())
            .title(Line::from(format!(" {} available ", fmt_bytes(s.available))).right_aligned());
        let inner = block.inner(area);
        f.render_widget(block, area);
        let [ram, swap] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(inner);

        let ratio = (s.used as f64 / s.total.max(1) as f64).clamp(0.0, 1.0);
        f.render_widget(
            Gauge::default()
                .ratio(ratio)
                .gauge_style(Style::new().fg(level_color(ratio)).bg(Color::DarkGray))
                .label(format!(
                    "RAM  {} / {}  ({:.0}%)",
                    fmt_bytes(s.used),
                    fmt_bytes(s.total),
                    ratio * 100.0
                )),
            ram,
        );
        let sratio = if s.swap_total == 0 { 0.0 } else { s.swap_used as f64 / s.swap_total as f64 };
        let swap_label = if s.swap_total == 0 {
            "Swap  none".to_string()
        } else {
            format!(
                "Swap {} / {}{}",
                fmt_bytes(s.swap_used),
                fmt_bytes(s.swap_total),
                if s.swap_used > (1 << 30) { "  (heavy swapping slows everything down)" } else { "" }
            )
        };
        f.render_widget(
            Gauge::default()
                .ratio(sratio.clamp(0.0, 1.0))
                .gauge_style(Style::new().fg(Color::Magenta).bg(Color::DarkGray))
                .label(swap_label),
            swap,
        );
    }

    fn draw_table(&mut self, f: &mut Frame, area: Rect) {
        let total = self.snap.total.max(1);
        let bar_w = 10usize;
        let rows = self.rows.iter().map(|r| match *r {
            RowRef::Group(gi) => {
                let g = &self.groups[gi];
                let arrow = if g.procs.len() <= 1 {
                    " "
                } else if self.expanded.contains(&g.key) {
                    "▾"
                } else {
                    "▸"
                };
                let share = g.mem as f64 / total as f64;
                Row::new(vec![
                    Cell::from(arrow),
                    Cell::from(g.name.clone()).bold(),
                    Cell::from(Line::from(g.procs.len().to_string()).right_aligned()),
                    Cell::from(Line::from(fmt_bytes(g.mem)).right_aligned()).bold(),
                    Cell::from(bar(share, bar_w)).fg(level_color(share * 3.0)),
                    Cell::from(Line::from(format!("{:.1}", g.cpu)).right_aligned()),
                    Cell::from(g.safety.label()).fg(safety_color(g.safety)),
                ])
            }
            RowRef::Proc(gi, pi) => {
                let g = &self.groups[gi];
                let p = &g.procs[pi];
                let last = pi + 1 == g.procs.len();
                let label = format!("{} {} ", if last { "└" } else { "├" }, p.pid);
                Row::new(vec![
                    Cell::from(""),
                    Cell::from(Line::from(vec![
                        Span::raw(label).dark_gray(),
                        Span::raw(short_cmd(p)),
                    ])),
                    Cell::from(""),
                    Cell::from(Line::from(fmt_bytes(p.mem)).right_aligned()),
                    Cell::from(bar(p.mem as f64 / total as f64, bar_w)).dark_gray(),
                    Cell::from(Line::from(format!("{:.1}", p.cpu)).right_aligned()),
                    Cell::from(if p.own { "" } else { "other user" }).dark_gray(),
                ])
                .style(Style::new().fg(Color::Gray))
            }
        });

        let header = Row::new(["", "App", "Procs", "Memory", "Share", "CPU%", "Kill?"])
            .style(Style::new().bold().fg(Color::Cyan))
            .bottom_margin(0);
        let title = format!(
            " {} {} · sorted by {}{} ",
            self.groups.len(),
            if self.col.grouped { "apps" } else { "processes" },
            self.sort.label(),
            if self.filter.is_empty() { String::new() } else { format!(" · filter \"{}\"", self.filter) }
        );
        let table = Table::new(
            rows,
            [
                Constraint::Length(1),
                Constraint::Min(20),
                Constraint::Length(5),
                Constraint::Length(9),
                Constraint::Length(bar_w as u16),
                Constraint::Length(6),
                Constraint::Length(10),
            ],
        )
        .header(header)
        .block(Block::bordered().border_type(BorderType::Rounded).title(title))
        .row_highlight_style(Style::new().bg(Color::Rgb(45, 55, 75)).add_modifier(Modifier::BOLD))
        .column_spacing(1);
        f.render_stateful_widget(table, area, &mut self.state);
    }

    fn draw_side(&self, f: &mut Frame, area: Rect) {
        let [sel_area, wins_area] =
            Layout::vertical([Constraint::Length(12), Constraint::Min(5)]).areas(area);

        // --- selected item details
        let mut lines: Vec<Line> = Vec::new();
        if let Some(r) = self.selected() {
            let (g, p) = match *r {
                RowRef::Group(gi) => (&self.groups[gi], None),
                RowRef::Proc(gi, pi) => (&self.groups[gi], Some(&self.groups[gi].procs[pi])),
            };
            match p {
                None => {
                    lines.push(Line::from(g.name.clone()).bold());
                    lines.push(Line::from(format!(
                        "{} process{} · {} · {:.1}% CPU",
                        g.procs.len(),
                        if g.procs.len() == 1 { "" } else { "es" },
                        fmt_bytes(g.mem),
                        g.cpu
                    )));
                }
                Some(p) => {
                    lines.push(Line::from(format!("{} (pid {})", p.name, p.pid)).bold());
                    lines.push(Line::from(format!("{} · {:.1}% CPU · part of {}", fmt_bytes(p.mem), p.cpu, g.name)));
                    lines.push(Line::from(truncate(&p.cmd.join(" "), 100)).dark_gray());
                }
            }
            lines.push(Line::from(vec![
                Span::raw(g.safety.label()).fg(safety_color(g.safety)).bold(),
                Span::raw(": "),
                Span::raw(g.reason),
            ]));
            if g.safety.killable() {
                let mem = p.map_or_else(|| g.killable_mem(), |p| p.mem);
                lines.push(Line::from(vec![
                    Span::raw("x/k").fg(Color::Yellow).bold(),
                    Span::raw(format!(
                        " to kill · frees ~{} → {} available",
                        fmt_bytes(mem),
                        fmt_bytes(self.snap.available + mem)
                    )),
                ]));
            }
        }
        f.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: true })
                .block(Block::bordered().border_type(BorderType::Rounded).title(" Selected ")),
            sel_area,
        );

        // --- biggest wins
        let cands = advise::candidates(&self.snap);
        let mut lines: Vec<Line> = vec![Line::from("Quit these, top to bottom:").dark_gray()];
        let mut avail = self.snap.available;
        let max_rows = wins_area.height.saturating_sub(4) as usize;
        for (i, g) in cands.iter().take(max_rows).enumerate() {
            avail += g.killable_mem();
            lines.push(Line::from(vec![
                Span::raw(format!("{:>2}. ", i + 1)).dark_gray(),
                Span::raw(format!("{:<18}", truncate(&g.name, 18))).fg(safety_color(g.safety)),
                Span::raw(format!("{:>8}", fmt_bytes(g.killable_mem()))).bold(),
                Span::raw(format!("  → {:>8}", fmt_bytes(avail))).dark_gray(),
            ]));
        }
        if cands.is_empty() {
            lines.push(Line::from("Nothing big and safe to quit. Nice and lean."));
        }
        lines.push(Line::from(""));
        lines.push(Line::from("→ column = available RAM after quitting").dark_gray().italic());
        f.render_widget(
            Paragraph::new(lines)
                .block(Block::bordered().border_type(BorderType::Rounded).title(" Free up RAM ")),
            wins_area,
        );
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let line = if self.typing_filter {
            Line::from(vec![
                Span::raw(" filter: ").fg(Color::Yellow).bold(),
                Span::raw(self.filter.clone()),
                Span::raw("▏").fg(Color::Yellow),
                Span::raw("   enter apply · esc clear").dark_gray(),
            ])
        } else if let Some((msg, _)) = self.status.as_ref().filter(|(_, at)| at.elapsed() < Duration::from_secs(6)) {
            Line::from(format!(" {msg}")).fg(Color::Yellow)
        } else {
            let keys = [
                ("↑↓", "move"),
                ("enter", "expand"),
                ("x/k", "kill"),
                ("s", "sort"),
                ("g", "group"),
                ("/", "filter"),
                ("r", "refresh"),
                ("q", "quit"),
            ];
            let mut spans = vec![Span::raw(" ")];
            for (k, d) in keys {
                spans.push(Span::raw(k).fg(Color::Cyan).bold());
                spans.push(Span::raw(format!(" {d}  ")).dark_gray());
            }
            Line::from(spans)
        };
        f.render_widget(Paragraph::new(line), area);
    }
}

fn draw_confirm(f: &mut Frame, c: &Confirm) {
    let area = centered(f.area(), 60, 9);
    f.render_widget(Clear, area);
    let mut lines = vec![
        Line::from(vec![Span::raw("Kill "), Span::raw(c.title.clone()).bold(), Span::raw("?")]),
        Line::from(format!(
            "{} process{} · frees ~{}",
            c.pids.len(),
            if c.pids.len() == 1 { "" } else { "es" },
            fmt_bytes(c.mem)
        )),
    ];
    if c.skipped > 0 {
        lines.push(Line::from(format!("({} owned by another user will be skipped)", c.skipped)).dark_gray());
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::raw(" y ").black().on_green().bold(),
        Span::raw(" quit gracefully   "),
        Span::raw(" F ").black().on_red().bold(),
        Span::raw(" force kill   "),
        Span::raw(" n ").black().on_gray().bold(),
        Span::raw(" cancel"),
    ]));
    lines.push(Line::from("Unsaved work in that app may be lost.").dark_gray().italic());
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(Color::Yellow))
                .title(" Confirm "),
        ),
        area,
    );
}

/// "node /Users/me/proj/server.js --port 3000" rather than just "node",
/// so identical-looking processes can be told apart.
fn short_cmd(p: &Proc) -> String {
    let Some((first, rest)) = p.cmd.split_first() else { return p.name.clone() };
    let base = if first.contains(".app/") { p.name.as_str() } else { first.rsplit('/').next().unwrap_or(first) };
    if rest.is_empty() { base.to_string() } else { format!("{base} {}", rest.join(" ")) }
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let [v] = Layout::vertical([Constraint::Length(h)]).flex(Flex::Center).areas(area);
    let [r] = Layout::horizontal([Constraint::Length(w.min(area.width))]).flex(Flex::Center).areas(v);
    r
}

fn bar(ratio: f64, width: usize) -> String {
    let eighths = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let total = (ratio.clamp(0.0, 1.0) * width as f64 * 8.0).round() as usize;
    let mut s = "█".repeat(total / 8);
    s.push_str(eighths[total % 8]);
    s
}

fn level_color(ratio: f64) -> Color {
    if ratio >= 0.85 {
        Color::Red
    } else if ratio >= 0.65 {
        Color::Yellow
    } else {
        Color::Green
    }
}

fn safety_color(s: Safety) -> Color {
    match s {
        Safety::Safe => Color::Green,
        Safety::Caution => Color::Yellow,
        Safety::Session => Color::Blue,
        Safety::System => Color::Red,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn renders_without_panicking() {
        let mut app = App::new(Collector::new(true));
        for (w, h) in [(140, 40), (80, 24), (40, 10)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| app.draw(f)).unwrap();
        }
        app.set_expand(true);
        app.move_by(3);
        app.ask_kill(); // may or may not open a dialog depending on what's selected
        let mut t = Terminal::new(TestBackend::new(140, 40)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        app.confirm = None; // never actually kill anything in tests
    }

    /// `cargo test dump -- --ignored --nocapture` prints the screen.
    #[test]
    #[ignore]
    fn dump() {
        let mut app = App::new(Collector::new(true));
        app.move_by(2);
        app.set_expand(true);
        app.move_by(1);
        let mut t = Terminal::new(TestBackend::new(150, 32)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let buf = t.backend().buffer();
        for y in 0..buf.area.height {
            let line: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect();
            println!("{line}");
        }
    }
}

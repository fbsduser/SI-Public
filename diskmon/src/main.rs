use anyhow::{Context, Result};
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols,
    text::{Line, Span},
    widgets::{
        BarChart, Block, Borders, Cell, Gauge, Paragraph, Row, Table, TableState, Wrap,
    },
    Frame, Terminal,
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::HashMap,
    fs,
    io::{self, Stdout},
    path::PathBuf,
    process::Command,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};


#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    refresh_ms: u64,
    show_disks: bool,
    show_memory: bool,
    show_swap: bool,
    show_process_io: bool,
    hide_idle_disks: bool,
    color_scheme: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            refresh_ms: 1000,
            show_disks: true,
            show_memory: true,
            show_swap: true,
            show_process_io: true,
            hide_idle_disks: false,
            color_scheme: "green-red".into(),
        }
    }
}
impl Config {
    fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("diskmon")
            .join("diskmon.toml")
    }
    fn load() -> Self {
        fs::read_to_string(Self::path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }
    fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }
}

#[derive(Clone, Default)]
struct DiskStat {
    name: String,
    read_kib_s: f64,
    write_kib_s: f64,
}
#[derive(Clone, Default)]
struct MemStat {
    total: u64,
    used: u64,
    cache: u64,
    buffers: u64,
    wired: u64,
    free: u64,
    swap_total: u64,
    swap_used: u64,
}
#[derive(Clone, Default)]
struct ProcStat {
    pid: u32,
    name: String,
    cpu: f32,
    memory: u64,
    read_ops_s: f64,
    write_ops_s: f64,
}
#[derive(Clone, Default)]
struct Snapshot {
    disks: Vec<DiskStat>,
    memory: MemStat,
    processes: Vec<ProcStat>,
    uptime: u64,
    load: String,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum SortBy { Cpu, Memory, Read, Write, Pid }
struct App {
    config: Config,
    snapshot: Snapshot,
    sort_by: SortBy,
    reverse: bool,
    selected: usize,
    setup: bool,
    setup_row: usize,
    should_quit: bool,
    last_update: Instant,
    status: String,
}
impl App {
    fn new() -> Self {
        Self {
            config: Config::load(),
            snapshot: Snapshot::default(),
            sort_by: SortBy::Cpu,
            reverse: true,
            selected: 0,
            setup: false,
            setup_row: 0,
            should_quit: false,
            last_update: Instant::now(),
            status: "F2 Setup  F3 Search  F6 Sort  F10 Quit".into(),
        }
    }
    fn apply_snapshot(&mut self, mut snap: Snapshot) {
        match self.sort_by {
            SortBy::Cpu => snap.processes.sort_by(|a,b| b.cpu.partial_cmp(&a.cpu).unwrap_or(Ordering::Equal)),
            SortBy::Memory => snap.processes.sort_by(|a,b| b.memory.cmp(&a.memory)),
            SortBy::Read => snap.processes.sort_by(|a,b| b.read_ops_s.partial_cmp(&a.read_ops_s).unwrap_or(Ordering::Equal)),
            SortBy::Write => snap.processes.sort_by(|a,b| b.write_ops_s.partial_cmp(&a.write_ops_s).unwrap_or(Ordering::Equal)),
            SortBy::Pid => snap.processes.sort_by(|a,b| a.pid.cmp(&b.pid)),
        }
        if !self.reverse { snap.processes.reverse(); }
        self.selected = self.selected.min(snap.processes.len().saturating_sub(1));
        self.snapshot = snap;
        self.last_update = Instant::now();
    }
    fn setup_change(&mut self, delta: i32) {
        match self.setup_row {
            0 => self.config.refresh_ms = (self.config.refresh_ms as i64 + delta as i64 * 250).clamp(250, 10000) as u64,
            1 => self.config.show_disks = !self.config.show_disks,
            2 => self.config.show_memory = !self.config.show_memory,
            3 => self.config.show_swap = !self.config.show_swap,
            4 => self.config.show_process_io = !self.config.show_process_io,
            5 => self.config.hide_idle_disks = !self.config.hide_idle_disks,
            6 => self.config.color_scheme = if self.config.color_scheme == "green-red" { "white-red".into() } else { "green-red".into() },
            _ => {}
        }
    }
}

fn command_text(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() { return None; }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
fn command_value(args: &[&str]) -> Option<u64> {
    command_text("sysctl", args)?.parse::<u64>().ok()
}
fn sysctl_mem() -> MemStat {
    let page = command_value(&["-n", "hw.pagesize"]).unwrap_or(4096);
    let total_bytes = command_value(&["-n", "hw.physmem"]).unwrap_or(0);
    let pages = |key: &str| command_value(&["-n", key]).unwrap_or(0).saturating_mul(page);
    let active = pages("vm.stats.vm.v_active_count");
    let inactive = pages("vm.stats.vm.v_inactive_count");
    let cache_pages = pages("vm.stats.vm.v_cache_count");
    let wired_all = pages("vm.stats.vm.v_wire_count");
    let free = pages("vm.stats.vm.v_free_count");
    let bufspace = command_value(&["-n", "vfs.bufspace"]).unwrap_or(0);
    // FreeBSD bufspace is part of wired memory, so split it out rather than double-count it.
    let buffers = bufspace.min(wired_all);
    let wired = wired_all.saturating_sub(buffers);
    let cache = inactive.saturating_add(cache_pages);
    let accounted = active.saturating_add(cache).saturating_add(wired_all).saturating_add(free);
    let free_adjusted = free.saturating_add(total_bytes.saturating_sub(accounted).min(total_bytes));
    let swap = Command::new("swapinfo").arg("-k").output().ok()
        .and_then(|o| if o.status.success() { Some(String::from_utf8_lossy(&o.stdout).into_owned()) } else { None })
        .map(|s| parse_swapinfo(&s)).unwrap_or((0,0));
    MemStat { total: total_bytes, used: active, cache, buffers, wired, free: free_adjusted, swap_total: swap.0, swap_used: swap.1 }
}

fn parse_swapinfo(s: &str) -> (u64, u64) {
    let mut total = 0u64;
    let mut used = 0u64;
    for line in s.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 { continue; }
        if f[0].eq_ignore_ascii_case("total") {
            total = f[1].parse::<u64>().unwrap_or(0) * 1024;
            used = f[2].parse::<u64>().unwrap_or(0) * 1024;
            return (total, used);
        }
        total = total.saturating_add(f[1].parse::<u64>().unwrap_or(0) * 1024);
        used = used.saturating_add(f[2].parse::<u64>().unwrap_or(0) * 1024);
    }
    (total, used)
}

fn collect_disks() -> Vec<DiskStat> {
    // Match the known-working FreeBSD invocation from diskmon 0.1.0.
    let output = match Command::new("iostat").args(["-x", "-d", "-w", "0.5", "-c", "2"]).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => return Vec::new(),
    };
    let mut columns: Option<(usize, usize, usize, usize, usize)> = None;
    let mut latest: HashMap<String, DiskStat> = HashMap::new();
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.is_empty() { continue; }
        if fields.iter().any(|v| *v == "device") {
            let find = |name: &str| fields.iter().position(|v| *v == name);
            columns = match (find("r/s"), find("w/s"), find("kr/s"), find("kw/s")) {
                (Some(r), Some(w), Some(kr), Some(kw)) => Some((r,w,kr,kw, fields.iter().position(|v| *v == "device").unwrap_or(0))),
                _ => None,
            };
            continue;
        }
        let (r,w,kr,kw,dev) = match columns { Some(c) => c, None => continue };
        if fields.len() <= [r,w,kr,kw,dev].iter().copied().max().unwrap_or(0) { continue; }
        let name = fields[dev].to_string();
        if name.is_empty() || name.chars().all(|c| c == '-' || c == '.') { continue; }
        let number = |i: usize| fields[i].parse::<f64>().unwrap_or(0.0);
        latest.insert(name.clone(), DiskStat { name, read_kib_s: number(kr), write_kib_s: number(kw) });
    }
    let mut disks: Vec<_> = latest.into_values().collect();
    disks.sort_by(|a,b| a.name.cmp(&b.name));
    disks
}

#[derive(Clone, Default)]
struct ProcCounters { read_ops: u64, write_ops: u64 }
fn read_procstat_io() -> HashMap<u32, ProcCounters> {
    let mut map = HashMap::new();
    let output = match Command::new("procstat").args(["-r", "-a"]).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => return map,
    };
    let mut current_pid: Option<u32> = None;
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 2 {
            if let Ok(pid) = fields[0].parse::<u32>() { current_pid = Some(pid); }
        }
        if fields.len() < 3 { continue; }
        let Some(pid) = current_pid else { continue; };
        if let Some(idx) = fields.iter().position(|v| *v == "inblock" || *v == "oublock") {
            let value = fields.get(idx+1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let entry = map.entry(pid).or_insert_with(ProcCounters::default);
            if fields[idx] == "inblock" { entry.read_ops = value; } else { entry.write_ops = value; }
        }
    }
    map
}
fn collect_processes(previous: &HashMap<u32, ProcCounters>, elapsed: f64) -> (Vec<ProcStat>, HashMap<u32, ProcCounters>) {
    let io_counts = read_procstat_io();
    let output = match Command::new("ps").args(["-axo", "pid,user,pcpu,rss,state,comm"]).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => return (Vec::new(), HashMap::new()),
    };
    let mut processes = Vec::new();
    let mut next = HashMap::new();
    for line in output.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 { continue; }
        let Ok(pid) = fields[0].parse::<u32>() else { continue; };
        let cpu = fields[2].parse::<f32>().unwrap_or(0.0);
        let rss_kib = fields[3].parse::<u64>().unwrap_or(0);
        let counts = io_counts.get(&pid).cloned().unwrap_or_default();
        let (read_ops_s, write_ops_s) = if let Some(old) = previous.get(&pid) {
            (counts.read_ops.saturating_sub(old.read_ops) as f64 / elapsed,
             counts.write_ops.saturating_sub(old.write_ops) as f64 / elapsed)
        } else { (0.0, 0.0) };
        next.insert(pid, counts);
        processes.push(ProcStat { pid, name: fields[5..].join(" "), cpu, memory: rss_kib.saturating_mul(1024), read_ops_s, write_ops_s });
    }
    (processes, next)
}
fn collect_snapshot(previous: &HashMap<u32, ProcCounters>, previous_at: Instant) -> (Snapshot, HashMap<u32, ProcCounters>) {
    let elapsed = previous_at.elapsed().as_secs_f64().max(0.05);
    let (processes, next) = collect_processes(previous, elapsed);
    let boot = command_text("sysctl", &["-n", "kern.boottime"]).unwrap_or_default();
    let boot_sec = boot.split("sec =").nth(1).and_then(|v| v.split(|c: char| !c.is_ascii_digit()).next()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let now_sec = command_text("date", &["+%s"]).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let uptime = if boot_sec > 0 && now_sec > boot_sec { now_sec - boot_sec } else { 0 };
    let load = {
        let l = command_text("sysctl", &["-n", "vm.loadavg"]).unwrap_or_default();
        l.trim_matches(|c| c == '{' || c == '}' || c == ' ').to_string()
    };
    (Snapshot { disks: collect_disks(), memory: sysctl_mem(), processes, uptime, load, error: None }, next)
}

fn start_collector() -> Receiver<Snapshot> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut previous: HashMap<u32, ProcCounters> = HashMap::new();
        let mut previous_at = Instant::now();
        loop {
            let (snap, next) = collect_snapshot(&previous, previous_at);
            previous = next;
            previous_at = Instant::now();
            if tx.send(snap).is_err() { break; }
            thread::sleep(Duration::from_millis(750));
        }
    });
    rx
}

fn fmt_bytes(n: u64) -> String {
    const U: [&str; 4] = ["B","KiB","MiB","GiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len()-1 { v /= 1024.0; i += 1; }
    format!("{:.1} {}", v, U[i])
}
fn fmt_rate(kib: f64) -> String {
    if kib >= 1024.0 { format!("{:.1} MiB/s", kib/1024.0) } else { format!("{:.0} KiB/s", kib) }
}
fn percent(n: u64, total: u64) -> u16 {
    if total == 0 { 0 } else { ((n as f64 / total as f64) * 100.0).clamp(0.0,100.0) as u16 }
}
fn color(name: &str) -> Color {
    match name {
        "red" => Color::Red, "blue" => Color::Blue, "yellow" => Color::Yellow,
        "purple" => Color::Magenta, "gray" => Color::DarkGray, "white" => Color::White,
        "green" => Color::Green, _ => Color::Green,
    }
}
fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let mut constraints = Vec::new();
    if app.config.show_disks { constraints.push(Constraint::Length((app.snapshot.disks.len().min(5) as u16 + 2).max(3))); }
    if app.config.show_memory { constraints.push(Constraint::Length(5)); }
    if app.config.show_swap { constraints.push(Constraint::Length(3)); }
    constraints.push(Constraint::Min(7));
    constraints.push(Constraint::Length(1));
    let chunks = Layout::default().direction(Direction::Vertical).constraints(constraints).split(area);
    let mut i = 0;
    if app.config.show_disks {
        draw_disks(f, chunks[i], app); i += 1;
    }
    if app.config.show_memory {
        draw_memory(f, chunks[i], app); i += 1;
    }
    if app.config.show_swap {
        draw_swap(f, chunks[i], app); i += 1;
    }
    draw_processes(f, chunks[i], app); i += 1;
    let status = Paragraph::new(Line::from(vec![
        Span::styled(" F2 ", Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::raw(" Setup  "),
        Span::styled(" F3 ", Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::raw(" Search  "),
        Span::styled(" F6 ", Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::raw(" Sort  "),
        Span::styled(" F10 ", Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::raw(" Quit  "),
        Span::raw(format!(" | Uptime {}s | Load {}", app.snapshot.uptime, app.snapshot.load)),
        Span::raw(format!(" | {}", app.status)),
    ])).style(Style::default().bg(Color::DarkGray).fg(Color::White));
    f.render_widget(status, chunks[i]);
    if app.setup { draw_setup(f, app); }
}
fn draw_disks(f: &mut Frame, area: Rect, app: &App) {
    let block = Block::default().title(" DISK ACTIVITY ").borders(Borders::ALL);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if app.snapshot.disks.is_empty() {
        f.render_widget(Paragraph::new("iostat data unavailable (requires FreeBSD iostat -x)"), inner);
        return;
    }
    let disks: Vec<_> = app.snapshot.disks.iter()
        .filter(|d| !app.config.hide_idle_disks || d.read_kib_s + d.write_kib_s > 0.0)
        .take(inner.height as usize).collect();
    let max = disks.iter().map(|d| d.read_kib_s + d.write_kib_s).fold(1.0_f64, f64::max);
    let rows: Vec<Row> = disks.iter().map(|d| {
        let r = (d.read_kib_s / max * 100.0) as u16;
        let w = (d.write_kib_s / max * 100.0) as u16;
        let read_color = if app.config.color_scheme == "white-red" { Color::White } else { Color::Green };
        let read_bar = Span::styled("█".repeat((r/5).min(20) as usize), Style::default().fg(read_color));
        let write_bar = Span::styled("█".repeat((w/5).min(20) as usize), Style::default().fg(Color::Red));
        Row::new(vec![
            Cell::from(d.name.clone()),
            Cell::from(Line::from(vec![read_bar, write_bar])),
            Cell::from(Span::styled(format!("R {}", fmt_rate(d.read_kib_s)), Style::default().fg(read_color))),
            Cell::from(Span::styled(format!("W {}", fmt_rate(d.write_kib_s)), Style::default().fg(Color::Red))),
        ])
    }).collect();
    let widths = [Constraint::Length(10), Constraint::Min(8), Constraint::Length(17), Constraint::Length(17)];
    f.render_widget(Table::new(rows, widths).column_spacing(1), inner);
}
fn draw_memory(f: &mut Frame, area: Rect, app: &App) {
    let m = &app.snapshot.memory;
    let block = Block::default().title(" MEMORY ").borders(Borders::ALL);
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 2 { return; }
    let total = m.total.max(1);
    let mut x = inner.x;
    let y = inner.y;
    let width = inner.width;
    let segments = [
        ("Used", m.used, Color::Green),
        ("File Cache", m.cache, Color::Blue),
        ("Buffers", m.buffers, Color::Yellow),
        ("Wired", m.wired, Color::Magenta),
        ("Free", m.free, Color::DarkGray),
    ];
    let mut remaining = width;
    for (idx, (name, value, col)) in segments.iter().enumerate() {
        let w = if idx == segments.len()-1 { remaining } else { ((width as u64 * *value / total) as u16).min(remaining) };
        if w == 0 { continue; }
        let r = Rect { x, y, width: w, height: 1 };
        f.render_widget(Paragraph::new(" ".repeat(w as usize)).style(Style::default().bg(*col)), r);
        x += w; remaining -= w;
        let _ = name;
    }
    let labels = segments.iter().map(|(name,value,col)| {
        Span::styled(format!(" {} {} ", name, fmt_bytes(*value)), Style::default().fg(*col))
    }).collect::<Vec<_>>();
    f.render_widget(Paragraph::new(Line::from(labels)).wrap(Wrap { trim: true }), Rect { x: inner.x, y: inner.y+1, width: inner.width, height: inner.height.saturating_sub(1) });
}
fn draw_swap(f: &mut Frame, area: Rect, app: &App) {
    let m = &app.snapshot.memory;
    if m.swap_total == 0 {
        f.render_widget(
            Paragraph::new("Swap disabled / not configured")
                .block(Block::default().title(" SWAP ").borders(Borders::ALL)),
            area,
        );
        return;
    }
    let used = m.swap_used.min(m.swap_total);
    let gauge = Gauge::default().block(Block::default().title(" SWAP ").borders(Borders::ALL))
        .gauge_style(Style::default().fg(Color::Yellow).bg(Color::DarkGray))
        .ratio(used as f64 / m.swap_total as f64)
        .label(format!("{} / {}", fmt_bytes(used), fmt_bytes(m.swap_total)));
    f.render_widget(gauge, area);
}
fn draw_processes(f: &mut Frame, area: Rect, app: &mut App) {
    let title = format!(" PROCESSES — sort: {} ", match app.sort_by { SortBy::Cpu=>"CPU", SortBy::Memory=>"MEM", SortBy::Read=>"READ", SortBy::Write=>"WRITE", SortBy::Pid=>"PID" });
    let header = Row::new(vec!["PID","CPU%","MEMORY","READ ops/s","WRITE ops/s","COMMAND"])
        .style(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD));
    let rows = app.snapshot.processes.iter().map(|p| {
        let cells = if app.config.show_process_io {
            vec![p.pid.to_string(), format!("{:.1}",p.cpu), fmt_bytes(p.memory), format!("{:.1} ops/s", p.read_ops_s), format!("{:.1} ops/s", p.write_ops_s), p.name.clone()]
        } else {
            vec![p.pid.to_string(), format!("{:.1}",p.cpu), fmt_bytes(p.memory), String::new(), String::new(), p.name.clone()]
        };
        Row::new(cells)
    });
    let table = Table::new(rows, [
        Constraint::Length(8), Constraint::Length(7), Constraint::Length(12),
        Constraint::Length(12), Constraint::Length(12), Constraint::Min(10)
    ]).header(header).block(Block::default().title(title).borders(Borders::ALL))
      .row_highlight_style(Style::default().bg(Color::Blue).fg(Color::White).add_modifier(Modifier::BOLD));
    let mut state = TableState::default().with_selected(Some(app.selected));
    f.render_stateful_widget(table, area, &mut state);
}
fn draw_setup(f: &mut Frame, app: &App) {
    let area = centered_rect(60, 70, f.area());
    f.render_widget(ratatui::widgets::Clear, area);
    let items = vec![
        format!("Refresh interval: {} ms", app.config.refresh_ms),
        format!("Show disk meters: {}", app.config.show_disks),
        format!("Show memory meter: {}", app.config.show_memory),
        format!("Show swap meter: {}", app.config.show_swap),
        format!("Show process I/O: {}", app.config.show_process_io),
        format!("Hide idle disks: {}", app.config.hide_idle_disks),
        format!("Disk read color scheme: {}", app.config.color_scheme),
    ];
    let rows: Vec<Row> = items.iter().enumerate().map(|(i,s)| {
        let style = if i == app.setup_row { Style::default().bg(Color::Blue).fg(Color::White).add_modifier(Modifier::BOLD) } else { Style::default() };
        Row::new(vec![s.as_str()]).style(style)
    }).collect();
    let table = Table::new(rows, [Constraint::Percentage(100)])
        .block(Block::default().title(" SETUP — ↑↓ select, ←→ change, Enter toggle, Esc close ").borders(Borders::ALL));
    f.render_widget(table, area);
}
fn centered_rect(px: u16, py: u16, r: Rect) -> Rect {
    let popup = Layout::default().direction(Direction::Vertical)
        .constraints([Constraint::Percentage((100-py)/2), Constraint::Percentage(py), Constraint::Percentage((100-py)/2)])
        .split(r)[1];
    Layout::default().direction(Direction::Horizontal)
        .constraints([Constraint::Percentage((100-px)/2), Constraint::Percentage(px), Constraint::Percentage((100-px)/2)])
        .split(popup)[1]
}

fn handle_key(app: &mut App, key: event::KeyEvent) {
    if app.setup {
        match key.code {
            KeyCode::Esc | KeyCode::F(2) => app.setup = false,
            KeyCode::Up => app.setup_row = app.setup_row.saturating_sub(1),
            KeyCode::Down => app.setup_row = (app.setup_row + 1).min(6),
            KeyCode::Left => app.setup_change(-1),
            KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => app.setup_change(1),
            KeyCode::Char('s') => match app.config.save() {
                Ok(()) => app.status = "Settings saved".into(),
                Err(e) => app.status = format!("Save failed: {e}"),
            },
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::F(2) => app.setup = true,
        KeyCode::F(10) | KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Up => app.selected = app.selected.saturating_sub(1),
        KeyCode::Down => app.selected = (app.selected + 1).min(app.snapshot.processes.len().saturating_sub(1)),
        KeyCode::F(6) | KeyCode::Char('s') => {
            app.sort_by = match app.sort_by {
                SortBy::Cpu => SortBy::Memory, SortBy::Memory => SortBy::Read,
                SortBy::Read => SortBy::Write, SortBy::Write => SortBy::Pid, SortBy::Pid => SortBy::Cpu,
            };
        }
        KeyCode::Char('r') => app.reverse = !app.reverse,
        KeyCode::Char('k') => {
            if let Some(p) = app.snapshot.processes.get(app.selected) {
                let result = Command::new("kill").arg("-TERM").arg(p.pid.to_string()).status();
                app.status = if result.map(|s| s.success()).unwrap_or(false) { format!("TERM sent to {}", p.pid) } else { "Could not signal process (try running as root)".into() };
            }
        }
        KeyCode::F(3) => app.status = "Search is not implemented yet".into(),
        _ => {}
    }
}

fn main() -> Result<()> {
    let rx = start_collector();
    enable_raw_mode().context("enable raw terminal mode")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let result = run_app(&mut terminal, rx);
    disable_raw_mode().ok();
    execute!(terminal.backend_mut(), LeaveAlternateScreen).ok();
    terminal.show_cursor().ok();
    result
}
fn run_app(terminal: &mut Terminal<CrosstermBackend<Stdout>>, rx: Receiver<Snapshot>) -> Result<()> {
    let mut app = App::new();
    loop {
        if let Ok(snap) = rx.try_recv() { app.apply_snapshot(snap); }
        terminal.draw(|f| draw(f, &mut app))?;
        if app.should_quit { break; }
        if event::poll(Duration::from_millis(100))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat {
                    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
                        app.should_quit = true;
                    } else { handle_key(&mut app, key); }
                }
            }
        }
    }
    Ok(())
}

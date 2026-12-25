//! The panels that open above a tile. A panel is a list of parts stacked from
//! top to bottom (headline, graph, rows, meters). `build` decides the parts from
//! the readings, `draw` paints them, and `places` says where the parts that react
//! to the mouse ended up. Sizes here are at normal (100%) scaling.

use windows::core::Result;

use crate::detail::Detail;
use crate::draw::{rect, Color, Painter, BAD, BLUE, GOOD, ORANGE, WARN, WHITE};
use crate::protect::{verdict, State};
use crate::readings::{ages, speed, Sources, Tile, DRIVE_NEARLY_FULL, HISTORY_SECONDS};

/// Space between the panel's edge and its contents.
pub const PAD: f32 = 16.0;
/// Room at the right of a graph for the scale's numbers.
const GUTTER: f32 = 54.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Tile(Tile),
    /// The list behind the "more" mark.
    More,
    /// The user's choices, opened from the right-click menu.
    Settings,
    /// What the program is, and its license.
    About,
}

/// The license, also written beside the program so it can be saved or printed.
pub const LICENSE: &str = include_str!("../LICENSE.txt");

/// What a button in the settings does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Show or hide a tile.
    Show(Tile),
    /// Move a tile along the bar.
    Left(Tile),
    Right(Tile),
    /// Make a tile stay longer, or shorter, on a narrow bar.
    Longer(Tile),
    Shorter(Tile),
    StartWithWindows,
    /// Open the license as a text file, to save or print.
    OpenLicense,
    Done,
}

/// What the settings panel needs to know.
pub struct Choices<'a> {
    /// The taskbar is at the left or right of the screen, so the tiles are stacked.
    pub upright: bool,
    pub settings: &'a crate::settings::Settings,
    pub starts_with_windows: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    Percent,
    /// Megabits a second.
    Speed,
}

impl Unit {
    fn text(self, value: f32) -> String {
        match self {
            Unit::Percent => format!("{value:.0}%"),
            Unit::Speed => speed(value),
        }
    }
}

pub struct Series {
    /// (seconds ago, value), oldest first.
    pub values: Vec<(f32, f32)>,
    pub color: Color,
    pub name: &'static str,
}

pub enum Part {
    /// The panel's name, a line of detail under it, and the headline number at the right.
    Head { title: String, detail: String, big: String },
    /// What each line on the graph is.
    Legend(Vec<(Color, String)>),
    Graph { series: Vec<Series>, max: f32, unit: Unit, tall: f32 },
    /// A small heading.
    Section(String),
    Row { key: String, value: String },
    /// A horizontal bar filled to `part` (0 to 1).
    Meter { part: f32, color: Color },
    /// One upright bar per processor core, 0 to 100.
    Cores(Vec<f32>),
    /// One line of a "using the most" list.
    Use { name: String, part: f32, value: String },
    Drive { letter: char, part: f32, nearly_full: bool, space: String, busy: String, health: State, words: String, facts: String },
    /// A row that opens another panel when clicked.
    Choice { key: String, value: String, tile: Tile },
    /// One protection check: what was checked, what was found, and a mark for how it came out.
    Check { key: String, value: String, state: State },
    /// A setting: an optional tick box at the left, optional arrow buttons at the right.
    Setting { key: String, tick: Option<(bool, Action)>, arrows: Option<(Action, Action, bool)> },
    /// One line of running text.
    Text(String),
    /// A button across the panel.
    Button { key: String, action: Action },
    /// A quiet line of explanation.
    Note(String),
}

impl Part {
    pub fn height(&self) -> f32 {
        match self {
            Part::Head { .. } => 48.0,
            Part::Legend(_) => 20.0,
            Part::Graph { tall, .. } => tall + 24.0,
            Part::Section(_) => 28.0,
            Part::Row { .. } => 28.0,
            Part::Meter { .. } => 16.0,
            Part::Cores(_) => 44.0,
            Part::Use { .. } => 22.0,
            Part::Drive { .. } => 54.0,
            Part::Choice { .. } => 30.0,
            Part::Check { .. } | Part::Setting { .. } => 28.0,
            Part::Button { .. } => 40.0,
            Part::Text(line) => if line.is_empty() { 8.0 } else { 16.0 },
            Part::Note(_) => 20.0,
        }
    }
}

pub fn width(kind: Kind) -> f32 {
    match kind {
        Kind::Tile(Tile::Disk) => 440.0,
        Kind::More => 260.0,
        Kind::Settings => 320.0,
        Kind::About => 460.0,
        _ => 380.0,
    }
}

pub fn height(parts: &[Part]) -> f32 {
    PAD * 2.0 + parts.iter().map(Part::height).sum::<f32>()
}

/// The parts of a panel that react to the mouse, at normal scaling.
#[derive(Default, Debug, PartialEq)]
pub struct Places {
    /// The graph's drawing area: left, top, width, height.
    pub graph: Option<(f32, f32, f32, f32)>,
    /// Rows that can be clicked: top, height, and the panel they open.
    pub choices: Vec<(f32, f32, Tile)>,
    /// Settings buttons: left, top, width, height, and what they do.
    pub buttons: Vec<(f32, f32, f32, f32, Action)>,
}

/// Left edge of a settings row's two arrow buttons, and the size of each.
fn arrow_places(width: f32) -> [f32; 2] {
    [width - PAD - 2.0 * ARROW_W - 4.0, width - PAD - ARROW_W]
}
const ARROW_W: f32 = 28.0;

pub fn places(parts: &[Part], width: f32) -> Places {
    let mut found = Places::default();
    let mut y = PAD;
    for part in parts {
        match part {
            Part::Graph { tall, .. } => found.graph = Some((PAD, y + 2.0, width - 2.0 * PAD - GUTTER, *tall)),
            Part::Choice { tile, .. } => found.choices.push((y, part.height(), *tile)),
            Part::Setting { tick, arrows, .. } => {
                let edges = arrow_places(width);
                if let Some((_, action)) = tick {
                    // The whole row up to the arrows works the tick box.
                    let end = if arrows.is_some() { edges[0] - 6.0 } else { width - PAD };
                    found.buttons.push((PAD, y, end - PAD, part.height(), *action));
                }
                if let Some((first, second, _)) = arrows {
                    found.buttons.push((edges[0], y + 2.0, ARROW_W, 24.0, *first));
                    found.buttons.push((edges[1], y + 2.0, ARROW_W, 24.0, *second));
                }
            }
            Part::Button { action, .. } => found.buttons.push((PAD, y + 10.0, width - 2.0 * PAD, 28.0, *action)),
            _ => {}
        }
        y += part.height();
    }
    found
}

/// How many seconds ago the point of the graph under the mouse is: 0 at the right edge.
pub fn age_at(graph: (f32, f32, f32, f32), x: f32, y: f32) -> Option<f32> {
    let (left, top, wide, tall) = graph;
    if x < left - 4.0 || x > left + wide + 4.0 || y < top || y > top + tall {
        return None;
    }
    Some((1.0 - ((x - left) / wide).clamp(0.0, 1.0)) * HISTORY_SECONDS)
}

/// What the mouse is over.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub struct Hover {
    /// On the graph: how many seconds ago.
    pub age: Option<f32>,
    pub choice: Option<usize>,
    pub button: Option<Action>,
}

pub fn title(tile: Tile) -> &'static str {
    match tile {
        Tile::Net => "Network",
        Tile::Cpu => "CPU",
        Tile::Gpu => "GPU",
        Tile::Ram => "Memory",
        Tile::Disk => "Disks",
        Tile::Protection => "Protection",
    }
}

/// An amount of bytes written short: "962 MB", "6.5 GB", "3.6 TB".
pub fn bytes(amount: u64) -> String {
    const KB: f64 = 1024.0;
    let b = amount as f64;
    if b >= KB * KB * KB * KB {
        format!("{:.1} TB", b / (KB * KB * KB * KB))
    } else if b >= 10.0 * KB * KB * KB {
        format!("{:.0} GB", b / (KB * KB * KB))
    } else if b >= KB * KB * KB {
        format!("{:.1} GB", b / (KB * KB * KB))
    } else {
        format!("{:.0} MB", b / (KB * KB))
    }
}

/// A link speed in bits a second written short: "866 Mb/s", "1.2 Gb/s".
fn link(bits: u64) -> String {
    let mb = bits as f64 / 1_000_000.0;
    if mb >= 1000.0 {
        format!("{:.1} Gb/s", mb / 1000.0)
    } else {
        format!("{mb:.0} Mb/s")
    }
}

/// The next round number at or above `value`: 1, 2 or 5 times a power of ten.
pub fn round_up(value: f32) -> f32 {
    let value = value.max(1.0);
    let power = 10f32.powf(value.log10().floor());
    let lead = value / power;
    power * if lead <= 1.0 { 1.0 } else if lead <= 2.0 { 2.0 } else if lead <= 5.0 { 5.0 } else { 10.0 }
}

fn row(key: &str, value: String) -> Part {
    Part::Row { key: key.to_string(), value }
}

/// Breaks text into lines of at most `most` letters. An empty line marks a new paragraph.
pub fn wrap(text: &str, most: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            // Capitals are wider, so they count for more.
            let long = |t: &str| t.chars().map(|c| if c.is_uppercase() { 1.25 } else { 1.0 }).sum::<f32>();
            if !line.is_empty() && long(&line) + 1.0 + long(word) > most as f32 {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

/// Decides what a panel shows. `hidden` is the tiles that did not fit on the bar, for the "more" list.
pub fn build(kind: Kind, src: &Sources, detail: &Detail, hidden: &[Tile], choices: &Choices) -> Vec<Part> {
    let reading = |tile: Tile| src.tiles.iter().find(|t| t.tile == tile);
    let history = |tile: Tile| reading(tile).map(|r| ages(&r.history)).unwrap_or_default();
    let text = |tile: Tile| reading(tile).map(|r| r.text.clone()).unwrap_or_default();
    let percent_graph = |tile: Tile, tall: f32| Part::Graph {
        series: vec![Series { values: history(tile), color: BLUE, name: title(tile) }],
        max: 100.0,
        unit: Unit::Percent,
        tall,
    };
    let mut parts = Vec::new();
    match kind {
        Kind::Tile(Tile::Net) => {
            let (down, up) = (history(Tile::Net), ages(&src.net_up));
            let top = down.iter().chain(up.iter()).map(|point| point.1).fold(0.0_f32, f32::max);
            parts.push(Part::Head { title: "Network".into(), detail: "download speed now".into(), big: text(Tile::Net) });
            parts.push(Part::Legend(vec![(BLUE, "Down".into()), (ORANGE, format!("Up {}", speed(src.net_up_now)))]));
            parts.push(Part::Graph {
                series: vec![Series { values: down, color: BLUE, name: "Down" }, Series { values: up, color: ORANGE, name: "Up" }],
                max: round_up(top),
                unit: Unit::Speed,
                tall: 96.0,
            });
            match &detail.net {
                Some(n) => {
                    parts.push(row("Connection", format!("{}, {} link", n.name, link(n.link))));
                    if let Some(address) = &n.address {
                        parts.push(row("Address of this PC", address.clone()));
                    }
                    parts.push(row("Received since start-up", bytes(n.received)));
                    parts.push(row("Sent since start-up", bytes(n.sent)));
                }
                None => parts.push(Part::Note("No network adapter is connected.".into())),
            }
        }
        Kind::Tile(Tile::Cpu) => {
            parts.push(Part::Head { title: "CPU".into(), detail: "the way Task Manager counts it".into(), big: text(Tile::Cpu) });
            parts.push(percent_graph(Tile::Cpu, 96.0));
            if !detail.cores.is_empty() {
                parts.push(Part::Section(format!("Each of the {} cores", detail.cores.len())));
                parts.push(Part::Cores(detail.cores.clone()));
            }
            parts.push(Part::Section("Using the most".into()));
            if detail.top_cpu.is_empty() {
                parts.push(Part::Note("Measuring, one moment.".into()));
            } else {
                let most = detail.top_cpu.iter().map(|p| p.1).fold(1.0_f32, f32::max);
                for (name, percent) in &detail.top_cpu {
                    parts.push(Part::Use { name: name.clone(), part: percent / most, value: format!("{percent:.1}%") });
                }
            }
        }
        Kind::Tile(Tile::Gpu) => {
            let card = src.gpu.as_ref();
            parts.push(Part::Head { title: "GPU".into(), detail: card.map(|g| g.name.clone()).unwrap_or_default(), big: text(Tile::Gpu) });
            parts.push(percent_graph(Tile::Gpu, 96.0));
            if let Some(g) = card {
                // Windows gives memory, temperature and fan turns. While this panel is open NVIDIA's
                // own library is loaded as well, for power in watts and fan speed in percent.
                let extra = detail.card.as_ref();
                let (used, total) = extra.and_then(|e| e.memory).unwrap_or((g.memory_used, g.memory_total));
                parts.push(Part::Section("Video memory".into()));
                let part = if total > 0 { used as f32 / total as f32 } else { 0.0 };
                parts.push(Part::Meter { part, color: crate::draw::level(part * 100.0) });
                parts.push(row(&format!("{} of {} used", bytes(used), bytes(total)), format!("{} free", bytes(total.saturating_sub(used)))));
                if let Some(degrees) = extra.map(|e| e.temperature).filter(|d| *d > 0).or(g.temperature) {
                    parts.push(row("Temperature", format!("{degrees} °C")));
                }
                if let Some(watts) = extra.and_then(|e| e.watts) {
                    parts.push(row("Power", format!("{watts:.0} W")));
                }
                match (extra.and_then(|e| e.fan_percent), g.fan_rpm) {
                    (Some(percent), _) => parts.push(row("Fan", format!("{percent}%"))),
                    (None, Some(turns)) if turns > 0 => parts.push(row("Fan", format!("{turns} turns a minute"))),
                    _ => {}
                }
                if !detail.gpu_memory.is_empty() {
                    // Windows counts what each program has reserved, which can add up to more than
                    // the card holds. The meter above is what is really in use.
                    parts.push(Part::Section("Reserved by program, as Windows counts it".into()));
                    let most = detail.gpu_memory.iter().map(|p| p.1).max().unwrap_or(1).max(1);
                    for (name, amount) in &detail.gpu_memory {
                        parts.push(Part::Use { name: name.clone(), part: *amount as f32 / most as f32, value: bytes(*amount) });
                    }
                    parts.push(Part::Note("Reserved can be more than the card holds; the meter is real use.".into()));
                }
            }
        }
        Kind::Tile(Tile::Ram) => {
            let (installed, free) = src.memory;
            let used = installed.saturating_sub(free);
            parts.push(Part::Head { title: "Memory".into(), detail: format!("{} of {} in use", bytes(used), bytes(installed)), big: text(Tile::Ram) });
            parts.push(percent_graph(Tile::Ram, 96.0));
            parts.push(Part::Section("Using the most".into()));
            let most = detail.top_memory.iter().map(|p| p.1).max().unwrap_or(1).max(1);
            for (name, amount) in &detail.top_memory {
                parts.push(Part::Use { name: name.clone(), part: *amount as f32 / most as f32, value: bytes(*amount) });
            }
            parts.push(row("Free", bytes(free)));
        }
        Kind::Tile(Tile::Disk) => {
            // Windows names a disk by its number and the letters on it, such as "3 D:".
            let busiest = match src.busiest_disk.split_once(' ') {
                Some((_, letters)) => format!("busiest: {letters}"),
                None if src.busiest_disk.is_empty() => String::new(),
                None => format!("busiest: disk {}, which has no letter", src.busiest_disk),
            };
            parts.push(Part::Head { title: "Disks".into(), detail: busiest, big: text(Tile::Disk) });
            parts.push(percent_graph(Tile::Disk, 64.0));
            if let Some(r) = reading(Tile::Disk) {
                for d in &r.drives {
                    // A physical disk's name lists the letters on it, such as "3 D:".
                    let mark = format!("{}:", d.letter);
                    let busy = src.disks.iter().find(|(name, _)| name.to_uppercase().contains(&mark));
                    let health = src.health.iter().find(|h| h.letter == d.letter);
                    parts.push(Part::Drive {
                        health: health.map(|h| h.state).unwrap_or(State::Info),
                        words: health.map(|h| h.words.clone()).unwrap_or_else(|| "Health not read yet".into()),
                        facts: health.map(|h| h.facts.clone()).unwrap_or_default(),
                        letter: d.letter,
                        part: d.used(),
                        nearly_full: d.used() >= DRIVE_NEARLY_FULL,
                        space: format!("{} of {} used, {} free", bytes(d.total.saturating_sub(d.free)), bytes(d.total), bytes(d.free)),
                        busy: busy.map(|(_, percent)| format!("busy {percent:.0}%")).unwrap_or_default(),
                    });
                }
            }
            parts.push(Part::Note("Health is read once an hour. Sleeping disks are not woken.".into()));
        }
        Kind::Tile(Tile::Protection) => {
            let (worst, count) = verdict(&src.protection);
            let big = match worst {
                _ if src.protection.is_empty() => "Checking".to_string(),
                State::Bad => format!("{count} to fix"),
                State::Warn => format!("{count} to look at"),
                _ => "All good".to_string(),
            };
            parts.push(Part::Head { title: "Protection".into(), detail: "checked about once a minute".into(), big });
            for c in &src.protection {
                parts.push(Part::Check { key: c.key.clone(), value: c.value.clone(), state: c.state });
            }
            parts.push(Part::Note("Read without administrator rights. Nothing is changed.".into()));
        }
        Kind::About => {
            parts.push(Part::Head { title: "Monitor Panel".into(), detail: format!("Version {}, by M3tou  ·  github.com/paulkdev-1", env!("CARGO_PKG_VERSION")), big: String::new() });
            for line in wrap("Free to use, change and share. It comes with no guarantee, and the maker is not responsible for anything that happens from using it. The full terms:", 72) {
                parts.push(Part::Text(line));
            }
            parts.push(Part::Text(String::new()));
            parts.extend(wrap(LICENSE, 72).into_iter().map(Part::Text));
            parts.push(Part::Button { key: "Open as a text file, to save or print".into(), action: Action::OpenLicense });
            parts.push(Part::Button { key: "Done".into(), action: Action::Done });
        }
        Kind::Settings => {
            let usable = src.usable();
            let s = choices.settings;
            parts.push(Part::Section(if choices.upright { "Tiles, from top to bottom" } else { "Tiles, from left to right" }.into()));
            for &(tile, on) in s.order.iter().filter(|o| usable.contains(&o.0)) {
                parts.push(Part::Setting {
                    key: title(tile).into(),
                    tick: Some((on, Action::Show(tile))),
                    arrows: Some((Action::Left(tile), Action::Right(tile), choices.upright)),
                });
            }
            parts.push(Part::Section(if choices.upright { "On a short bar, top stays longest" } else { "On a narrow bar, top stays longest" }.into()));
            for &tile in s.keep.iter().filter(|t| usable.contains(t) && s.shows(**t)) {
                parts.push(Part::Setting { key: title(tile).into(), tick: None, arrows: Some((Action::Longer(tile), Action::Shorter(tile), true)) });
            }
            parts.push(Part::Section("Start-up".into()));
            parts.push(Part::Setting { key: "Start with Windows".into(), tick: Some((choices.starts_with_windows, Action::StartWithWindows)), arrows: None });
            parts.push(Part::Button { key: "Done".into(), action: Action::Done });
        }
        Kind::More => {
            parts.push(Part::Section(if choices.upright { "Hidden because the bar is short" } else { "Hidden because the bar is narrow" }.into()));
            for &tile in hidden {
                parts.push(Part::Choice { key: title(tile).to_string(), value: text(tile), tile });
            }
            parts.push(Part::Note("Click a row to open its panel.".into()));
        }
    }
    parts
}

fn graph(p: &Painter, series: &[Series], max: f32, unit: Unit, area: (f32, f32, f32, f32), s: f32, hover: Option<f32>) -> Result<()> {
    let Some(fonts) = p.fonts() else { return Ok(()) };
    let t = p.theme;
    let (left, top, wide, tall) = area;
    let bottom = top + tall;
    // Readings are placed by their age, so they may come at any pace: "now" is the right edge.
    let across = |age: f32| left + (1.0 - age / HISTORY_SECONDS).clamp(0.0, 1.0) * wide;
    let up = |v: f32| bottom - (v / max).clamp(0.0, 1.0) * (tall - 6.0 * s);

    // Three quiet guide lines with the scale at the right.
    for part in [0.0_f32, 0.5, 1.0] {
        let y = up(max * part).round() + 0.5;
        p.line((left, y), (left + wide, y), 1.0, t.hairline());
        p.write(&unit.text(max * part), &fonts.small, rect(left + wide + 8.0 * s, y - 8.0 * s, GUTTER * s, 16.0 * s), t.ink_soft);
    }
    for (n, line) in series.iter().enumerate() {
        let points: Vec<(f32, f32)> = line.values.iter().map(|&(age, v)| (across(age), up(v))).collect();
        if points.len() < 2 {
            continue;
        }
        if n == 0 {
            let mut under = points.clone();
            under.push((points[points.len() - 1].0, bottom));
            under.push((points[0].0, bottom));
            p.filled(&under, Color { a: 0.13, ..line.color })?;
        }
        p.path(&points, 2.0 * s, line.color)?;
    }
    p.write("60 s ago", &fonts.small, rect(left, bottom + 3.0 * s, 80.0 * s, 16.0 * s), t.ink_soft);
    p.write("now", &fonts.small_right, rect(left + wide - 80.0 * s, bottom + 3.0 * s, 80.0 * s, 16.0 * s), t.ink_soft);

    // Under the mouse: a line, a dot on each graph line, and a small box with the values
    // of the reading nearest to the mouse.
    let Some(hover) = hover else { return Ok(()) };
    let nearest = |line: &Series| {
        line.values.iter().copied().min_by(|a, b| (a.0 - hover).abs().total_cmp(&(b.0 - hover).abs())).filter(|point| (point.0 - hover).abs() <= 4.0 && point.0 <= HISTORY_SECONDS + 1.0)
    };
    let at: Vec<(&Series, (f32, f32))> = series.iter().filter_map(|line| Some((line, nearest(line)?))).collect();
    let Some(&(_, (age, _))) = at.first() else { return Ok(()) };
    let x = across(age).round() + 0.5;
    p.line((x, top), (x, bottom), 1.0, t.wash(0.45));
    for (line, (_, value)) in &at {
        p.dot(x, up(*value), 6.0 * s, t.panel);
        p.dot(x, up(*value), 4.0 * s, line.color);
    }
    let (box_w, box_h) = ((if series.len() > 1 { 132.0 } else { 78.0 }) * s, (22.0 + 16.0 * at.len() as f32) * s);
    let box_x = if x < left + wide / 2.0 { x + 10.0 * s } else { x - 10.0 * s - box_w };
    p.fill(rect(box_x, top + 2.0 * s, box_w, box_h), 6.0 * s, t.tip);
    p.outline(rect(box_x, top + 2.0 * s, box_w, box_h), 6.0 * s, t.wash(0.16));
    let when = if age < 1.5 { "now".to_string() } else { format!("{age:.0} s ago") };
    p.write(&when, &fonts.small, rect(box_x + 8.0 * s, top + 5.0 * s, box_w, 16.0 * s), t.ink_soft);
    for (n, (line, (_, value))) in at.iter().enumerate() {
        let y = top + (21.0 + 16.0 * n as f32) * s;
        p.fill(rect(box_x + 8.0 * s, y + 4.0 * s, 8.0 * s, 8.0 * s), 2.0 * s, line.color);
        let words = if series.len() > 1 { format!("{} {}", line.name, unit.text(*value)) } else { unit.text(*value) };
        p.write(&words, &fonts.small, rect(box_x + 21.0 * s, y, box_w, 16.0 * s), t.ink);
    }
    Ok(())
}

/// The round mark for how a check came out: tick, dash or exclamation mark.
fn mark(p: &Painter, state: State, cx: f32, cy: f32, s: f32) -> Result<()> {
    let color = match state {
        State::Good => GOOD,
        State::Info => p.theme.wash(0.35),
        State::Warn => WARN,
        State::Bad => BAD,
    };
    p.dot(cx, cy, 7.5 * s, color);
    let ink = if state == State::Warn { crate::draw::rgba(11, 11, 11, 1.0) } else { WHITE };
    match state {
        State::Good => p.path(&[(cx - 3.5 * s, cy), (cx - 1.0 * s, cy + 2.6 * s), (cx + 3.6 * s, cy - 2.8 * s)], 1.6 * s, ink)?,
        State::Info => p.line((cx - 3.0 * s, cy), (cx + 3.0 * s, cy), 1.6 * s, ink),
        _ => {
            p.line((cx, cy - 4.0 * s), (cx, cy + 1.0 * s), 1.8 * s, ink);
            p.dot(cx, cy + 3.8 * s, 1.1 * s, ink);
        }
    }
    Ok(())
}

/// Paints a panel of the given size (in screen pixels). `s` is the display scaling.
pub fn draw(p: &Painter, parts: &[Part], w: f32, h: f32, s: f32, hover: &Hover) -> Result<()> {
    let Some(fonts) = p.fonts() else { return Ok(()) };
    let t = p.theme;
    p.fill(rect(0.0, 0.0, w, h), 10.0 * s, t.panel);
    p.outline(rect(0.0, 0.0, w, h), 10.0 * s, t.wash(0.13));

    let (left, inner) = (PAD * s, w - 2.0 * PAD * s);
    let right = left + inner;
    let mut y = PAD * s;
    let mut choice = 0usize;
    for part in parts {
        let tall = part.height() * s;
        match part {
            Part::Head { title, detail, big } => {
                p.write(title, &fonts.body, rect(left, y, inner * 0.6, 20.0 * s), t.ink);
                p.write(detail, &fonts.small, rect(left, y + 20.0 * s, inner * 0.62, 18.0 * s), t.ink_soft);
                p.write(big, &fonts.big, rect(left + inner * 0.4, y, inner * 0.6, 38.0 * s), t.ink);
            }
            Part::Legend(entries) => {
                let mut x = left;
                for (color, words) in entries {
                    p.fill(rect(x, y + 4.0 * s, 9.0 * s, 9.0 * s), 2.0 * s, *color);
                    p.write(words, &fonts.small, rect(x + 14.0 * s, y, 150.0 * s, 17.0 * s), t.ink_soft);
                    x += (26.0 + words.chars().count() as f32 * 6.4) * s;
                }
            }
            Part::Graph { series, max, unit, tall: graph_tall } => {
                graph(p, series, *max, *unit, (left, y + 2.0 * s, inner - GUTTER * s, graph_tall * s), s, hover.age)?;
            }
            Part::Section(words) => {
                p.write(&words.to_uppercase(), &fonts.small, rect(left, y + 8.0 * s, inner, 18.0 * s), t.ink_soft);
            }
            Part::Row { key, value } => {
                p.line((left, y.round() + 0.5), (right, y.round() + 0.5), 1.0, t.hairline());
                p.write(key, &fonts.body, rect(left, y, inner * 0.62, tall), t.ink_soft);
                p.write(value, &fonts.value, rect(left + inner * 0.3, y, inner * 0.7, tall), t.ink);
            }
            Part::Meter { part, color } => {
                p.fill(rect(left, y + 3.0 * s, inner, 10.0 * s), 4.0 * s, t.wash(0.10));
                p.fill(rect(left, y + 3.0 * s, inner * part.clamp(0.01, 1.0), 10.0 * s), 4.0 * s, *color);
            }
            Part::Cores(cores) => {
                let gap = 2.0 * s;
                let each = (inner - gap * (cores.len().max(1) - 1) as f32) / cores.len().max(1) as f32;
                let (top, bar_tall) = (y + 2.0 * s, 34.0 * s);
                for (n, busy) in cores.iter().enumerate() {
                    let x = left + n as f32 * (each + gap);
                    p.fill(rect(x, top, each, bar_tall), 2.0 * s, t.wash(0.10));
                    let filled = (bar_tall * (busy / 100.0).clamp(0.0, 1.0)).max(1.0);
                    p.fill(rect(x, top + bar_tall - filled, each, filled), 2.0 * s, t.accent);
                }
            }
            Part::Use { name, part, value } => {
                p.write(name, &fonts.body, rect(left, y, 150.0 * s, tall), t.ink);
                let (track_x, track_w) = (left + 158.0 * s, inner - 158.0 * s - 76.0 * s);
                p.fill(rect(track_x, y + 8.0 * s, track_w, 6.0 * s), 3.0 * s, t.wash(0.10));
                p.fill(rect(track_x, y + 8.0 * s, track_w * part.clamp(0.02, 1.0), 6.0 * s), 3.0 * s, t.accent);
                p.write(value, &fonts.value, rect(right - 76.0 * s, y, 76.0 * s, tall), t.ink);
            }
            Part::Drive { letter, part, nearly_full, space, busy, health, words, facts } => {
                p.line((left, y.round() + 0.5), (right, y.round() + 0.5), 1.0, t.hairline());
                p.write(&format!("{letter}:"), &fonts.body, rect(left, y + 4.0 * s, 40.0 * s, 20.0 * s), t.ink);
                mark(p, *health, left + 32.0 * s, y + 14.0 * s, s)?;
                p.write(words, &fonts.small, rect(left + 45.0 * s, y + 4.0 * s, inner - 110.0 * s, 20.0 * s), t.ink);
                p.write(facts, &fonts.small_right, rect(right - 150.0 * s, y + 35.0 * s, 150.0 * s, 17.0 * s), t.ink_soft);
                p.write(busy, &fonts.small_right, rect(right - 60.0 * s, y + 4.0 * s, 60.0 * s, 20.0 * s), t.ink_soft);
                p.fill(rect(left, y + 26.0 * s, inner, 8.0 * s), 4.0 * s, t.wash(0.10));
                p.fill(rect(left, y + 26.0 * s, inner * part.clamp(0.01, 1.0), 8.0 * s), 4.0 * s, if *nearly_full { WARN } else { t.accent });
                let fullness = format!("{:.0}% full  ·  {space}", part * 100.0);
                p.write(&fullness, &fonts.small, rect(left, y + 35.0 * s, inner, 17.0 * s), t.ink_soft);
            }
            Part::Choice { key, value, .. } => {
                if hover.choice == Some(choice) {
                    p.fill(rect(left - 6.0 * s, y + 1.0 * s, inner + 12.0 * s, tall - 2.0 * s), 5.0 * s, t.wash(0.08));
                }
                p.line((left, y.round() + 0.5), (right, y.round() + 0.5), 1.0, t.hairline());
                p.write(key, &fonts.body, rect(left, y, inner * 0.6, tall), t.ink_soft);
                p.write(value, &fonts.value, rect(left + inner * 0.4, y, inner * 0.6, tall), t.ink);
                choice += 1;
            }
            Part::Setting { key, tick, arrows } => {
                p.line((left, y.round() + 0.5), (right, y.round() + 0.5), 1.0, t.hairline());
                let mut x = left;
                let mut ink = t.ink;
                if let Some((on, action)) = tick {
                    let (top, side) = (y + 6.0 * s, 16.0 * s);
                    if *on {
                        p.fill(rect(x, top, side, side), 4.0 * s, t.accent);
                        p.path(&[(x + 4.0 * s, top + 8.2 * s), (x + 7.0 * s, top + 11.2 * s), (x + 12.2 * s, top + 5.0 * s)], 1.8 * s, WHITE)?;
                    } else {
                        ink = t.ink_soft;
                        p.fill(rect(x, top, side, side), 4.0 * s, t.wash(if hover.button == Some(*action) { 0.14 } else { 0.05 }));
                        p.outline(rect(x, top, side, side), 4.0 * s, t.wash(0.40));
                    }
                    x += 26.0 * s;
                }
                p.write(key, &fonts.body, rect(x, y, inner * 0.7, tall), ink);
                if let Some((first, second, upright)) = arrows {
                    for (n, (edge, action)) in arrow_places(w / s).into_iter().zip([first, second]).enumerate() {
                        p.fill(rect(edge * s, y + 2.0 * s, ARROW_W * s, 24.0 * s), 5.0 * s, t.wash(if hover.button == Some(*action) { 0.20 } else { 0.08 }));
                        let (cx, cy, way) = ((edge + ARROW_W / 2.0) * s, y + 14.0 * s, if n == 0 { -1.0 } else { 1.0 });
                        let (a, b) = (4.0 * s, 2.0 * s * way);
                        let points = if *upright { [(cx - a, cy - b), (cx, cy + b), (cx + a, cy - b)] } else { [(cx - b, cy - a), (cx + b, cy), (cx - b, cy + a)] };
                        p.path(&points, 1.6 * s, t.ink)?;
                    }
                }
            }
            Part::Text(line) => p.write(line, &fonts.small, rect(left, y, inner, tall), t.ink),
            Part::Button { key, action } => {
                p.fill(rect(left, y + 10.0 * s, inner, 28.0 * s), 6.0 * s, t.wash(if hover.button == Some(*action) { 0.20 } else { 0.10 }));
                p.write(key, &fonts.button, rect(left, y + 10.0 * s, inner, 28.0 * s), t.ink);
            }
            Part::Check { key, value, state } => {
                p.line((left, y.round() + 0.5), (right, y.round() + 0.5), 1.0, t.hairline());
                mark(p, *state, left + 8.0 * s, y + tall / 2.0, s)?;
                p.write(key, &fonts.body, rect(left + 22.0 * s, y, inner * 0.66, tall), t.ink_soft);
                p.write(value, &fonts.value, rect(left + inner * 0.45, y, inner * 0.55, tall), t.ink);
            }
            Part::Note(words) => {
                p.write(words, &fonts.small, rect(left, y + 2.0 * s, inner, 18.0 * s), t.ink_soft);
            }
        }
        y += tall;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_written_short() {
        assert_eq!(bytes(962 * 1024 * 1024), "962 MB");
        assert_eq!(bytes(6_979_321_856), "6.5 GB");
        assert_eq!(bytes(64 * 1024 * 1024 * 1024), "64 GB");
        assert_eq!(bytes(4_000_787_030_016), "3.6 TB");
        assert_eq!(link(866_700_000), "867 Mb/s");
        assert_eq!(link(1_201_000_000), "1.2 Gb/s");
    }

    #[test]
    fn the_graph_scale_ends_on_a_round_number() {
        assert_eq!(round_up(0.0), 1.0);
        assert_eq!(round_up(0.7), 1.0);
        assert_eq!(round_up(1.3), 2.0);
        assert_eq!(round_up(4.9), 5.0);
        assert_eq!(round_up(67.0), 100.0);
        assert_eq!(round_up(130.0), 200.0);
    }

    #[test]
    fn the_mouse_finds_the_right_moment_on_the_graph() {
        let area = (16.0, 60.0, 290.0, 96.0);
        assert_eq!(age_at(area, 16.0, 100.0), Some(60.0), "left edge is a minute ago");
        assert_eq!(age_at(area, 306.0, 100.0), Some(0.0), "right edge is now");
        assert_eq!(age_at(area, 161.0, 100.0), Some(30.0));
        assert_eq!(age_at(area, 161.0, 20.0), None, "above the graph");
        assert_eq!(age_at(area, 360.0, 100.0), None, "right of the graph");
    }

    #[test]
    fn the_whole_license_is_shown() {
        let lines = wrap(LICENSE, 72);
        assert!(lines.iter().all(|l| l.chars().count() <= 72));
        let words = |t: &str| t.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(words(&lines.join(" ")), words(LICENSE), "no word is lost");
    }

    #[test]
    fn settings_buttons_do_not_overlap() {
        let row = Part::Setting { key: "CPU".into(), tick: Some((true, Action::Show(Tile::Cpu))), arrows: Some((Action::Left(Tile::Cpu), Action::Right(Tile::Cpu), false)) };
        let found = places(&[row, Part::Button { key: "Done".into(), action: Action::Done }], 320.0).buttons;
        assert_eq!(found.iter().map(|b| b.4).collect::<Vec<_>>(), [Action::Show(Tile::Cpu), Action::Left(Tile::Cpu), Action::Right(Tile::Cpu), Action::Done]);
        assert!(found[0].0 + found[0].2 < found[1].0 && found[1].0 + found[1].2 < found[2].0);
        assert!(found[2].0 + found[2].2 <= 320.0 - PAD + 0.01);
    }

    #[test]
    fn clickable_rows_and_the_graph_are_found_where_they_are_drawn() {
        let parts = vec![
            Part::Section("Hidden".into()),
            Part::Choice { key: "Memory".into(), value: "60%".into(), tile: Tile::Ram },
            Part::Choice { key: "Disks".into(), value: "3%".into(), tile: Tile::Disk },
            Part::Note("Click a row".into()),
        ];
        let found = places(&parts, 260.0);
        assert_eq!(found.choices, vec![(PAD + 28.0, 30.0, Tile::Ram), (PAD + 58.0, 30.0, Tile::Disk)]);
        assert_eq!(found.graph, None);
        assert_eq!(height(&parts), PAD * 2.0 + 28.0 + 30.0 + 30.0 + 20.0);

        let parts = vec![
            Part::Head { title: "CPU".into(), detail: String::new(), big: "5%".into() },
            Part::Graph { series: Vec::new(), max: 100.0, unit: Unit::Percent, tall: 96.0 },
        ];
        assert_eq!(places(&parts, 380.0).graph, Some((PAD, PAD + 48.0 + 2.0, 380.0 - 2.0 * PAD - GUTTER, 96.0)));
    }
}

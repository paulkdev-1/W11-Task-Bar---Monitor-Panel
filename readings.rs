//! The live numbers: network, processor, graphics card, memory, disks.
//! All are read with ordinary calls that need no administrator rights.
//! Nothing here writes anything or changes any setting.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

use crate::gpu::{Gpu, GpuInfo};
use crate::layout::Widths;
use crate::protect::{verdict, Check, State};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tile {
    Net,
    Cpu,
    Gpu,
    Ram,
    Disk,
    /// The shield: firewall, antivirus, VPN, a waiting restart.
    Protection,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Strip {
    /// A resource that can run out: green, light green, amber, red.
    Level,
    /// Plain activity: always blue. A fast download is not a problem.
    Activity,
}

/// Sizes of the small per-drive bars on the Disk tile, at normal scaling.
pub const DRIVE_BAR_W: f32 = 9.0;
pub const DRIVE_BAR_GAP: f32 = 2.0;
/// Space between the Disk tile's number and its first drive bar.
pub const DRIVE_BARS_LEAD: f32 = 6.0;
/// More drives than this are not all drawn; the tile would grow too wide.
pub const MAX_DRIVE_BARS: usize = 10;
/// A drive this full is drawn in amber.
pub const DRIVE_NEARLY_FULL: f32 = 0.90;

/// On an upright bar: the height of a plain tile, and of each drive's row under the Disk tile's strip.
pub const UPRIGHT_TILE_H: f32 = 42.0;
pub const DRIVE_ROW_H: f32 = 11.0;

pub fn drive_rows_height(count: usize) -> f32 {
    if count == 0 { 0.0 } else { count as f32 * DRIVE_ROW_H + 2.0 }
}

pub fn drive_bars_width(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        count as f32 * DRIVE_BAR_W + (count - 1) as f32 * DRIVE_BAR_GAP
    }
}

/// One fixed drive and how full it is.
pub struct Drive {
    pub letter: char,
    pub total: u64,
    pub free: u64,
}

impl Drive {
    /// 0 empty to 1 full.
    pub fn used(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (1.0 - self.free as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }
}

/// One tile's reading, ready to draw.
pub struct Reading {
    pub tile: Tile,
    pub label: &'static str,
    pub text: String,
    /// How full the strip is, 0 to 1.
    pub strip: f32,
    pub kind: Strip,
    /// 0 to 100, for the strip's colour.
    pub percent: f32,
    /// Only the Disk tile has these.
    pub drives: Vec<Drive>,
    /// Only the Protection tile has this: how its checks came out.
    pub shield: Option<State>,
    /// The worst health of any drive. Only the Disk tile uses this.
    pub health: State,
    /// The last minute, oldest first, each value with the moment it was read.
    /// The panels draw their graph from it.
    pub history: VecDeque<(Instant, f32)>,
    recent: VecDeque<f32>,
    /// How much change counts as rising or falling.
    step: f32,
}

impl Reading {
    fn new(tile: Tile, label: &'static str, kind: Strip, step: f32) -> Self {
        Self { tile, label, text: String::new(), strip: 0.0, kind, percent: 0.0, drives: Vec::new(), shield: None, health: State::Good, history: VecDeque::new(), recent: VecDeque::new(), step }
    }

    fn push(&mut self, value: f32) {
        self.recent.push_back(value);
        if self.recent.len() > 8 {
            self.recent.pop_front();
        }
        remember(&mut self.history, value);
    }

    /// 1 rising, -1 falling, 0 steady: the last three readings against the five before.
    pub fn trend(&self) -> i8 {
        let v: Vec<f32> = self.recent.iter().copied().collect();
        if v.len() < 8 {
            return 0;
        }
        let avg = |s: &[f32]| s.iter().sum::<f32>() / s.len() as f32;
        let change = avg(&v[5..]) - avg(&v[..5]);
        if change > self.step {
            1
        } else if change < -self.step {
            -1
        } else {
            0
        }
    }

    /// Something is wrong: this tile is the last to drop off a narrow bar.
    pub fn troubled(&self) -> bool {
        self.shield.unwrap_or(State::Good).max(self.health) >= State::Warn
    }

    /// How many drive bars the tile draws.
    pub fn drive_bars(&self) -> usize {
        self.drives.len().min(MAX_DRIVE_BARS)
    }

    /// The tile's three widths: with its arrow, without it, and its smallest form.
    /// The Disk tile grows with the number of drives and loses its drive bars last.
    pub fn widths(&self) -> Widths {
        match self.tile {
            Tile::Net => [90.0, 76.0, 76.0],
            Tile::Protection => [38.0, 38.0, 38.0], // only the shield, no words
            Tile::Disk if self.drive_bars() > 0 => {
                let bars = DRIVE_BARS_LEAD + drive_bars_width(self.drive_bars());
                [64.0 + bars, 50.0 + bars, 50.0]
            }
            _ => [64.0, 50.0, 50.0],
        }
    }
}

impl Reading {
    /// The tile's heights on an upright bar, from full to smallest. The arrow is beside the name, and the
    /// network speed has its unit on a line of its own. The Disk tile has a row for every drive,
    /// which it gives up when the bar gets short.
    pub fn heights(&self) -> Widths {
        match self.tile {
            Tile::Net => [54.0; 3],
            Tile::Protection => [36.0; 3],
            Tile::Disk => {
                let full = UPRIGHT_TILE_H + drive_rows_height(self.drive_bars());
                [full, full, UPRIGHT_TILE_H]
            }
            _ => [UPRIGHT_TILE_H; 3],
        }
    }
}

/// How many seconds of history the graphs show.
pub const HISTORY_SECONDS: f32 = 60.0;

/// Adds a reading and drops what is older than the graphs show (keeping one older
/// reading, so the line still reaches the graph's left edge).
fn remember(history: &mut VecDeque<(Instant, f32)>, value: f32) {
    let now = Instant::now();
    history.push_back((now, value));
    while history.len() > 2 && now.duration_since(history[1].0).as_secs_f32() > HISTORY_SECONDS {
        history.pop_front();
    }
}

/// A history as (seconds ago, value) pairs, oldest first.
pub fn ages(history: &VecDeque<(Instant, f32)>) -> Vec<(f32, f32)> {
    let now = Instant::now();
    history.iter().map(|(when, value)| (now.duration_since(*when).as_secs_f32(), *value)).collect()
}

fn ticks(t: FILETIME) -> u64 {
    ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64
}

/// (idle time, all time). Windows counts idle time inside kernel time.
fn cpu_times() -> Option<(u64, u64)> {
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()? };
    Some((ticks(idle), ticks(kernel) + ticks(user)))
}

/// Memory in bytes: (installed, free to use).
fn memory() -> Option<(u64, u64)> {
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m).ok()? };
    (m.ullTotalPhys > 0).then_some((m.ullTotalPhys, m.ullAvailPhys))
}

/// One real network adapter that is up.
pub struct Adapter {
    pub index: u32,
    /// The name Windows shows, such as "Wi-Fi" or "Ethernet".
    pub name: String,
    /// Link speed in bits a second.
    pub link: u64,
    pub received: u64,
    pub sent: u64,
}

/// The real network adapters that are up, with their byte counts so far.
/// Virtual adapters and filter layers repeat the same traffic, so they are left out;
/// VPN traffic still counts once, on the real adapter it travels over.
pub fn adapters() -> Option<Vec<Adapter>> {
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let mut found = Vec::new();
        for row in rows {
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            let (hardware, filter, is_up) = (flags & 1 != 0, flags & 2 != 0, row.OperStatus.0 == 1);
            if hardware && !filter && is_up {
                let end = row.Alias.iter().position(|&c| c == 0).unwrap_or(row.Alias.len());
                found.push(Adapter {
                    index: row.InterfaceIndex,
                    name: String::from_utf16_lossy(&row.Alias[..end]),
                    link: row.ReceiveLinkSpeed,
                    received: row.InOctets,
                    sent: row.OutOctets,
                });
            }
        }
        FreeMibTable(table as *const _);
        Some(found)
    }
}

/// Bytes received and sent so far, summed over the real network adapters that are up.
pub fn network_totals() -> Option<(u64, u64)> {
    let all = adapters()?;
    Some((all.iter().map(|a| a.received).sum(), all.iter().map(|a| a.sent).sum()))
}

/// A speed given in megabits a second, written short: "640 Kb/s", "4.2 Mb/s", "118 Mb/s".
pub fn speed(megabits: f32) -> String {
    if megabits < 0.9995 {
        format!("{:.0} Kb/s", megabits * 1000.0)
    } else if megabits < 9.95 {
        format!("{megabits:.1} Mb/s")
    } else {
        format!("{megabits:.0} Mb/s")
    }
}

/// The fixed drives (not USB sticks, network drives or CD drives) with their space.
pub fn fixed_drives() -> Vec<Drive> {
    const DRIVE_FIXED: u32 = 3;
    let mut found = Vec::new();
    let present = unsafe { GetLogicalDrives() };
    for n in 0..26u32 {
        if present & (1 << n) == 0 {
            continue;
        }
        let letter = (b'A' + n as u8) as char;
        let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(std::iter::once(0)).collect();
        let root = PCWSTR(root.as_ptr());
        let (mut total, mut free) = (0u64, 0u64);
        unsafe {
            if GetDriveTypeW(root) != DRIVE_FIXED {
                continue;
            }
            if GetDiskFreeSpaceExW(root, None, Some(&mut total), Some(&mut free)).is_err() || total == 0 {
                continue;
            }
        }
        found.push(Drive { letter, total, free });
    }
    found
}

/// Windows' own performance counters, the same source Task Manager uses.
struct Counters {
    query: isize,
    cpu: Option<isize>,
    disks: Option<isize>,
    buffer: Vec<u64>,
}

impl Counters {
    fn open() -> Option<Self> {
        unsafe {
            let mut query = 0isize;
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            // English names work on a Windows set to any language.
            let add = |path: PCWSTR| {
                let mut counter = 0isize;
                (PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0).then_some(counter)
            };
            let cpu = add(w!("\\Processor Information(_Total)\\% Processor Utility"));
            let disks = add(w!("\\PhysicalDisk(*)\\% Idle Time"));
            if cpu.is_none() && disks.is_none() {
                return None;
            }
            PdhCollectQueryData(query); // rates need two readings; this is the first
            Some(Self { query, cpu, disks, buffer: Vec::new() })
        }
    }

    fn collect(&self) {
        unsafe {
            PdhCollectQueryData(self.query);
        }
    }

    /// Processor use the way Task Manager shows it: it weighs in the processor's speed boost.
    fn cpu(&self) -> Option<f32> {
        let counter = self.cpu?;
        let mut value = PDH_FMT_COUNTERVALUE::default();
        unsafe {
            if PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, None, &mut value) != 0 || value.CStatus > 1 {
                return None;
            }
            Some((value.Anonymous.doubleValue as f32).clamp(0.0, 100.0))
        }
    }

    /// Every physical disk: (its name such as "3 D:", percent of the time it was working).
    fn disks(&mut self) -> Vec<(String, f32)> {
        let Some(counter) = self.disks else { return Vec::new() };
        counter_array(counter, &mut self.buffer)
            .into_iter()
            .filter(|(name, _)| name != "_Total")
            .map(|(name, idle)| (name, (100.0 - idle as f32).clamp(0.0, 100.0)))
            .collect()
    }
}

/// Reads a counter that stands for many things at once (every disk, every core):
/// one (name, value) pair for each. `buffer` is scratch space kept between calls.
pub(crate) fn counter_array(counter: isize, buffer: &mut Vec<u64>) -> Vec<(String, f64)> {
    unsafe {
        let (mut size, mut count) = (0u32, 0u32);
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None) != PDH_MORE_DATA {
            return Vec::new();
        }
        buffer.resize(size as usize / 8 + 1, 0);
        let items = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(items, count as usize)
            .iter()
            .filter(|item| item.FmtValue.CStatus <= 1)
            .map(|item| (item.szName.to_string().unwrap_or_default(), item.FmtValue.Anonymous.doubleValue))
            .collect()
    }
}

pub struct Sources {
    /// The tiles that show, from left to right.
    pub tiles: Vec<Reading>,
    /// Tiles the user turned off. They are not read.
    parked: Vec<Reading>,
    pub gpu: Option<GpuInfo>,
    /// Name of the busiest disk at the last reading, such as "3 D:".
    pub busiest_disk: String,
    /// The protection checks, as last read.
    pub protection: Vec<Check>,
    /// The health of each drive letter, as last read.
    pub health: Vec<crate::health::Verdict>,
    /// Every physical disk at the last reading: (name such as "3 D:", percent busy).
    pub disks: Vec<(String, f32)>,
    /// Memory in bytes: (installed, free to use).
    pub memory: (u64, u64),
    /// Upload speed now, in megabits a second, and its last minute.
    pub net_up_now: f32,
    pub net_up: VecDeque<(Instant, f32)>,
    counters: Option<Counters>,
    card: Option<Gpu>,
    cpu_last: (u64, u64),
    net_last: Option<(u64, u64, Instant)>,
    /// Download speeds of the last minute, to scale the network strip.
    net_minute: VecDeque<f32>,
    drives_read: Instant,
}

impl Sources {
    pub fn new() -> Self {
        let card = Gpu::open();
        let mut tiles = vec![
            Reading::new(Tile::Net, "NET", Strip::Activity, 0.3),
            Reading::new(Tile::Cpu, "CPU", Strip::Level, 3.5),
        ];
        // The GPU tile only appears when Windows can read a graphics card with memory of its own.
        if card.is_some() {
            tiles.push(Reading::new(Tile::Gpu, "GPU", Strip::Level, 3.5));
        }
        tiles.push(Reading::new(Tile::Ram, "RAM", Strip::Level, 1.0));
        tiles.push(Reading::new(Tile::Disk, "DISK", Strip::Level, 3.5));
        let mut shield = Reading::new(Tile::Protection, "", Strip::Level, 0.0);
        shield.shield = Some(State::Info); // not checked yet
        tiles.push(shield);
        let mut s = Self {
            tiles,
            parked: Vec::new(),
            gpu: None,
            busiest_disk: String::new(),
            protection: Vec::new(),
            health: Vec::new(),
            disks: Vec::new(),
            memory: memory().unwrap_or((0, 0)),
            net_up_now: 0.0,
            net_up: VecDeque::new(),
            counters: Counters::open(),
            card,
            cpu_last: cpu_times().unwrap_or((0, 0)),
            net_last: network_totals().map(|(down, up)| (down, up, Instant::now())),
            net_minute: VecDeque::new(),
            drives_read: Instant::now(),
        };
        for t in &mut s.tiles {
            t.text = match t.tile {
                Tile::Net => speed(0.0),
                Tile::Protection => String::new(),
                _ => "0%".into(),
            };
        }
        let (installed, free) = s.memory;
        if installed > 0 {
            s.set_percent(Tile::Ram, (1.0 - free as f32 / installed as f32) * 100.0);
        }
        s.refresh_drives();
        s
    }

    /// Every tile this PC can fill, shown or not.
    pub fn usable(&self) -> Vec<Tile> {
        self.tiles.iter().chain(&self.parked).map(|t| t.tile).collect()
    }

    pub fn shows(&self, tile: Tile) -> bool {
        self.tiles.iter().any(|t| t.tile == tile)
    }

    /// Puts the tiles in the user's order and parks the ones turned off.
    pub fn follow(&mut self, settings: &crate::settings::Settings) {
        let mut all: Vec<Reading> = self.tiles.drain(..).chain(self.parked.drain(..)).collect();
        for &(tile, on) in &settings.order {
            if let Some(at) = all.iter().position(|t| t.tile == tile) {
                let reading = all.remove(at);
                if on { self.tiles.push(reading) } else { self.parked.push(reading) }
            }
        }
        // The file may show only a tile this PC cannot fill: never leave the bar empty.
        if self.tiles.is_empty() {
            self.tiles.append(&mut self.parked);
        }
    }

    fn tile(&mut self, tile: Tile) -> Option<&mut Reading> {
        self.tiles.iter_mut().find(|t| t.tile == tile)
    }

    fn set_percent(&mut self, tile: Tile, percent: f32) {
        if let Some(t) = self.tile(tile) {
            t.percent = percent.clamp(0.0, 100.0);
            t.strip = t.percent / 100.0;
            t.text = format!("{:.0}%", t.percent);
            let p = t.percent;
            t.push(p);
        }
    }

    /// Takes in a fresh round of protection checks.
    pub fn set_protection(&mut self, checks: Vec<Check>) {
        let (worst, count) = verdict(&checks);
        if let Some(t) = self.tile(Tile::Protection) {
            t.shield = Some(worst);
            t.text = if worst == State::Good { "OK".into() } else { count.to_string() };
        }
        self.protection = checks;
    }

    /// Takes in a fresh round of disk health.
    pub fn set_health(&mut self, health: Vec<crate::health::Verdict>) {
        let worst = health.iter().map(|h| h.state).max().unwrap_or(State::Good);
        if let Some(t) = self.tile(Tile::Disk) {
            t.health = worst;
        }
        self.health = health;
    }

    fn refresh_drives(&mut self) {
        let drives = fixed_drives();
        if let Some(t) = self.tile(Tile::Disk) {
            t.drives = drives;
        }
    }

    /// Takes one reading of everything. Called every few seconds, or once a second while a panel is open.
    pub fn sample(&mut self) {
        let (net, gpu, disk) = (self.shows(Tile::Net), self.shows(Tile::Gpu), self.shows(Tile::Disk));
        if let Some(c) = self.counters.as_ref().filter(|_| disk || self.shows(Tile::Cpu)) {
            c.collect();
        }

        // Processor: Task Manager's figure when the counter is there, plain busy time otherwise.
        let times = cpu_times();
        let by_time = times.and_then(|(idle, all)| {
            let (d_idle, d_all) = (idle.saturating_sub(self.cpu_last.0), all.saturating_sub(self.cpu_last.1));
            self.cpu_last = (idle, all);
            (d_all > 0).then(|| (1.0 - d_idle as f32 / d_all as f32) * 100.0)
        });
        if let Some(cpu) = self.counters.as_ref().and_then(|c| c.cpu()).or(by_time) {
            self.set_percent(Tile::Cpu, cpu);
        }

        if let Some((installed, free)) = memory() {
            self.memory = (installed, free);
            self.set_percent(Tile::Ram, (1.0 - free as f32 / installed as f32) * 100.0);
        }

        if let Some((down, up)) = net.then(network_totals).flatten() {
            let now = Instant::now();
            if let Some((before, up_before, when)) = self.net_last {
                let secs = now.duration_since(when).as_secs_f32();
                if secs > 0.2 {
                    let megabits = down.saturating_sub(before) as f32 * 8.0 / 1_000_000.0 / secs;
                    self.net_up_now = up.saturating_sub(up_before) as f32 * 8.0 / 1_000_000.0 / secs;
                    let up_now = self.net_up_now;
                    remember(&mut self.net_up, up_now);
                    self.net_minute.push_back(megabits);
                    if self.net_minute.len() > 60 {
                        self.net_minute.pop_front();
                    }
                    let peak = self.net_minute.iter().copied().fold(1.0_f32, f32::max);
                    if let Some(t) = self.tile(Tile::Net) {
                        t.text = speed(megabits);
                        t.strip = (megabits / peak).clamp(0.0, 1.0);
                        t.step = (peak * 0.12).max(0.3);
                        t.push(megabits);
                    }
                    self.net_last = Some((down, up, now));
                }
            } else {
                self.net_last = Some((down, up, now));
            }
        }

        if let Some((percent, info)) = self.card.as_mut().filter(|_| gpu).and_then(|c| c.read()) {
            self.gpu = Some(info);
            self.set_percent(Tile::Gpu, percent);
        }

        if let Some(c) = self.counters.as_mut().filter(|_| disk) {
            self.disks = c.disks();
        }
        let busiest = self.disks.iter().cloned().max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((name, busy)) = busiest {
            self.busiest_disk = name;
            self.set_percent(Tile::Disk, busy);
        }
        // Free space changes slowly: once a minute is plenty.
        if disk && self.drives_read.elapsed().as_secs() >= 60 {
            self.drives_read = Instant::now();
            self.refresh_drives();
        }
    }

    /// Everything the bar reads, written out, for checking against Windows' own numbers.
    pub fn report(&self) -> String {
        let mut out = String::new();
        for t in &self.tiles {
            let _ = writeln!(out, "{}: {}", t.label, t.text);
        }
        let _ = writeln!(out, "CPU method: {}", if self.counters.as_ref().map(|c| c.cpu.is_some()).unwrap_or(false) { "Task Manager's counter" } else { "plain busy time" });
        match &self.gpu {
            Some(g) => {
                let mb = |b: u64| b / 1_048_576;
                let _ = writeln!(out, "GPU card (read through Windows): {}, video memory {} of {} MiB, temperature {:?} C, fan {:?} rpm", g.name, mb(g.memory_used), mb(g.memory_total), g.temperature, g.fan_rpm);
            }
            None => {
                let _ = writeln!(out, "GPU card: Windows reports no graphics card with memory of its own");
            }
        }
        match crate::nvidia::Nvidia::open().and_then(|n| n.read()) {
            Some(n) => {
                let _ = writeln!(out, "GPU card (NVIDIA's library, for comparison): {:.0}%, memory {:?} bytes, {} C, {:?} W, fan {:?}%", n.percent, n.memory, n.temperature, n.watts, n.fan_percent);
            }
            None => {
                let _ = writeln!(out, "GPU card (NVIDIA's library): not available");
            }
        }
        for h in &self.health {
            let _ = writeln!(out, "health {}: {} ({:?}) {}", h.letter, h.words, h.state, h.facts);
        }
        for c in &self.protection {
            let _ = writeln!(out, "check: {} = {} ({:?})", c.key, c.value, c.state);
        }
        let _ = writeln!(out, "busiest disk: {}", self.busiest_disk);
        if let Some(d) = self.tiles.iter().find(|t| t.tile == Tile::Disk) {
            for drive in &d.drives {
                let _ = writeln!(out, "drive {}: {:.0}% full, {} GB in all", drive.letter, drive.used() * 100.0, drive.total / 1_073_741_824);
            }
        }
        if let Some((down, up)) = network_totals() {
            let _ = writeln!(out, "network bytes so far: received {down}, sent {up}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speeds_are_written_short() {
        assert_eq!(speed(0.0), "0 Kb/s");
        assert_eq!(speed(0.64), "640 Kb/s");
        assert_eq!(speed(0.9996), "1.0 Mb/s");
        assert_eq!(speed(4.24), "4.2 Mb/s");
        assert_eq!(speed(9.96), "10 Mb/s");
        assert_eq!(speed(118.4), "118 Mb/s");
    }

    #[test]
    fn the_arrow_follows_the_last_readings() {
        let mut r = Reading::new(Tile::Cpu, "CPU", Strip::Level, 3.5);
        for v in [10.0, 10.0, 10.0, 10.0, 10.0, 10.0, 10.0] {
            r.push(v);
        }
        assert_eq!(r.trend(), 0, "too few readings to tell");
        r.push(10.0);
        assert_eq!(r.trend(), 0);
        for v in [30.0, 30.0, 30.0] {
            r.push(v);
        }
        assert_eq!(r.trend(), 1);
        for v in [5.0, 5.0, 5.0] {
            r.push(v);
        }
        assert_eq!(r.trend(), -1);
    }

    #[test]
    fn the_disk_tile_grows_with_the_number_of_drives() {
        let mut disk = Reading::new(Tile::Disk, "DISK", Strip::Level, 3.5);
        assert_eq!(disk.widths(), [64.0, 50.0, 50.0], "no drives: a plain tile");
        assert_eq!(disk.heights(), [42.0; 3]);
        for letter in ['C', 'D', 'E', 'F'] {
            disk.drives.push(Drive { letter, total: 100, free: 40 });
        }
        // four bars of 9 with three gaps of 2, after a lead of 6
        assert_eq!(disk.widths(), [64.0 + 6.0 + 42.0, 50.0 + 6.0 + 42.0, 50.0]);
        assert_eq!(disk.heights(), [42.0 + 4.0 * 11.0 + 2.0, 42.0 + 4.0 * 11.0 + 2.0, 42.0], "a row for each of the four drives");
        for letter in "GHIJKLMNOP".chars() {
            disk.drives.push(Drive { letter, total: 100, free: 40 });
        }
        assert_eq!(disk.drive_bars(), MAX_DRIVE_BARS, "never more bars than the limit");
    }

    #[test]
    fn a_drive_knows_how_full_it_is() {
        assert_eq!(Drive { letter: 'C', total: 200, free: 50 }.used(), 0.75);
        assert_eq!(Drive { letter: 'C', total: 0, free: 0 }.used(), 0.0);
        assert!(Drive { letter: 'C', total: 100, free: 5 }.used() >= DRIVE_NEARLY_FULL);
    }
}

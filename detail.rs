//! Facts only an open panel needs: each core, the programs using the most, the
//! network adapter. They are read only while a panel is open, so a closed bar
//! pays nothing for them. Everything is read without administrator rights and
//! stays on this PC.

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRTABLE};
use windows::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhOpenQueryW};

use crate::nvidia::{Nvidia, NvidiaInfo};
use crate::readings::{adapters, counter_array, Tile};

#[cfg(not(target_pointer_width = "64"))]
compile_error!("the list of running programs is read with 64-bit record layouts");

#[link(name = "ntdll")]
extern "system" {
    /// The call Task Manager itself uses for its list of running programs.
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, length: u32, returned: *mut u32) -> i32;
}

struct Process {
    pid: u32,
    name: String,
    /// Processor time used so far, in ten-millionths of a second.
    cpu: u64,
    /// Memory only this program uses, in bytes: the figure Task Manager shows.
    private: u64,
}

/// Every running program. `buffer` is scratch space kept between calls.
fn processes(buffer: &mut Vec<u8>) -> Vec<Process> {
    const PROCESS_LIST: u32 = 5;
    const TOO_SMALL: u32 = 0xC000_0004;
    const RECORD: usize = 88; // the part of each record that is read below
    if buffer.len() < 512 * 1024 {
        buffer.resize(512 * 1024, 0);
    }
    unsafe {
        loop {
            let mut needed = 0u32;
            let status = NtQuerySystemInformation(PROCESS_LIST, buffer.as_mut_ptr() as *mut c_void, buffer.len() as u32, &mut needed);
            if status == 0 {
                break;
            }
            if status as u32 == TOO_SMALL && buffer.len() < 64 * 1024 * 1024 {
                buffer.resize((needed as usize).max(buffer.len()) + 256 * 1024, 0);
                continue;
            }
            return Vec::new();
        }
        let (start, end) = (buffer.as_ptr() as usize, buffer.as_ptr() as usize + buffer.len());
        let mut found = Vec::new();
        let mut at = 0usize;
        while at + RECORD <= buffer.len() {
            let record = buffer.as_ptr().add(at);
            let u32_at = |offset: usize| std::ptr::read_unaligned(record.add(offset) as *const u32);
            let u64_at = |offset: usize| std::ptr::read_unaligned(record.add(offset) as *const u64);
            let next = u32_at(0) as usize;
            let pid = u64_at(80) as u32;
            if pid != 0 {
                // pid 0 is the idle time, not a program
                let letters = std::ptr::read_unaligned(record.add(56) as *const u16) as usize / 2;
                let text = u64_at(64) as usize;
                let name = if text >= start && text + letters * 2 <= end && letters > 0 {
                    String::from_utf16_lossy(std::slice::from_raw_parts(text as *const u16, letters))
                } else {
                    "System".to_string()
                };
                found.push(Process { pid, name, cpu: u64_at(40) + u64_at(48), private: u64_at(8) });
            }
            if next == 0 {
                break;
            }
            at += next;
        }
        found
    }
}

/// This PC's own address on the given network adapter, such as 192.168.1.24.
fn address_of(adapter: u32) -> Option<String> {
    unsafe {
        let mut size = 0u32;
        GetIpAddrTable(None, &mut size, false);
        if size == 0 {
            return None;
        }
        let mut space = vec![0u32; size as usize / 4 + 1];
        let table = space.as_mut_ptr() as *mut MIB_IPADDRTABLE;
        if GetIpAddrTable(Some(table), &mut size, false) != 0 {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).table.as_ptr(), (*table).dwNumEntries as usize);
        rows.iter().find(|r| r.dwIndex == adapter).map(|r| {
            let b = r.dwAddr.to_ne_bytes();
            format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
        })
    }
}

/// The network adapter carrying the traffic.
pub struct NetInfo {
    pub name: String,
    /// Link speed in bits a second.
    pub link: u64,
    pub address: Option<String>,
    pub received: u64,
    pub sent: u64,
}

fn net_info() -> Option<NetInfo> {
    let busiest = adapters()?.into_iter().max_by_key(|a| a.received + a.sent)?;
    Some(NetInfo { address: address_of(busiest.index), name: busiest.name, link: busiest.link, received: busiest.received, sent: busiest.sent })
}

/// Video memory reserved by each program on the busiest graphics adapter, largest first.
/// `readings` are Windows' counter values, named "pid_1234_luid_0x..._0x..._phys_0":
/// one for each program on each adapter, in bytes.
fn by_program(readings: Vec<(String, f64)>, names: &HashMap<u32, String>) -> Vec<(String, u64)> {
    let parsed: Vec<(u32, String, u64)> = readings
        .into_iter()
        .filter_map(|(name, bytes)| {
            let rest = name.strip_prefix("pid_")?;
            let (pid, adapter) = rest.split_once('_')?;
            Some((pid.parse().ok()?, adapter.to_string(), bytes.max(0.0) as u64))
        })
        .collect();
    // A PC can have several adapters (a second card, the one built into the processor).
    // Only the busiest is listed, so its programs are not mixed with another adapter's.
    let mut totals: HashMap<&str, u64> = HashMap::new();
    for (_, adapter, bytes) in &parsed {
        *totals.entry(adapter.as_str()).or_default() += bytes;
    }
    let Some(busiest) = totals.into_iter().max_by_key(|t| t.1).map(|t| t.0.to_string()) else { return Vec::new() };
    let on_it = parsed.into_iter().filter(|p| p.1 == busiest).filter_map(|(pid, _, bytes)| Some((names.get(&pid)?.clone(), bytes)));
    largest(on_it, 4).into_iter().filter(|p| p.1 >= 16 * 1024 * 1024).collect()
}

/// Adds up (name, amount) pairs by name and returns the largest first.
fn largest<T: Copy + PartialOrd + std::ops::AddAssign + Default>(pairs: impl Iterator<Item = (String, T)>, keep: usize) -> Vec<(String, T)> {
    let mut by_name: HashMap<String, T> = HashMap::new();
    for (name, amount) in pairs {
        *by_name.entry(name).or_default() += amount;
    }
    let mut all: Vec<(String, T)> = by_name.into_iter().collect();
    all.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then_with(|| a.0.cmp(&b.0)));
    all.truncate(keep);
    all
}

pub struct Detail {
    tile: Option<Tile>,
    query: isize,
    cores_counter: Option<isize>,
    gpu_counter: Option<isize>,
    scratch: Vec<u64>,
    process_buffer: Vec<u8>,
    /// Processor time of each program at the last reading, by its number.
    before: HashMap<u32, u64>,
    when: Instant,
    rounds: u32,
    /// Percent busy for each core.
    pub cores: Vec<f32>,
    /// (program, percent of the whole processor).
    pub top_cpu: Vec<(String, f32)>,
    /// (program, bytes of memory).
    pub top_memory: Vec<(String, u64)>,
    /// (program, bytes of video memory).
    pub gpu_memory: Vec<(String, u64)>,
    pub net: Option<NetInfo>,
    /// NVIDIA's library, loaded only while the GPU panel is open and unloaded when it closes.
    nvidia: Option<Nvidia>,
    /// What it says: power in watts and fan speed in percent, which Windows cannot tell.
    pub card: Option<NvidiaInfo>,
}

impl Detail {
    /// Starts reading what the given tile's panel shows. None is the "more" list, which needs nothing.
    pub fn open(tile: Option<Tile>) -> Self {
        let mut d = Self {
            tile,
            query: 0,
            cores_counter: None,
            gpu_counter: None,
            scratch: Vec::new(),
            process_buffer: Vec::new(),
            before: HashMap::new(),
            when: Instant::now(),
            rounds: 0,
            cores: Vec::new(),
            top_cpu: Vec::new(),
            top_memory: Vec::new(),
            gpu_memory: Vec::new(),
            net: None,
            nvidia: if tile == Some(Tile::Gpu) { Nvidia::open() } else { None },
            card: None,
        };
        let wanted: Option<PCWSTR> = match tile {
            Some(Tile::Cpu) => Some(w!("\\Processor Information(*)\\% Processor Utility")),
            Some(Tile::Gpu) => Some(w!("\\GPU Process Memory(*)\\Dedicated Usage")),
            _ => None,
        };
        if let Some(path) = wanted {
            unsafe {
                let mut query = 0isize;
                if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) == 0 {
                    d.query = query;
                    let mut counter = 0isize;
                    if PdhAddEnglishCounterW(query, path, 0, &mut counter) == 0 {
                        if tile == Some(Tile::Cpu) {
                            d.cores_counter = Some(counter);
                        } else {
                            d.gpu_counter = Some(counter);
                        }
                    }
                    PdhCollectQueryData(query);
                }
            }
        }
        if tile == Some(Tile::Cpu) {
            // The first reading only notes where each program stands; use shows from the next one.
            d.before = processes(&mut d.process_buffer).into_iter().map(|p| (p.pid, p.cpu)).collect();
        } else {
            d.sample();
        }
        d
    }

    /// Takes one reading. Called once a second while the panel is open.
    pub fn sample(&mut self) {
        self.rounds += 1;
        if self.query != 0 {
            unsafe {
                PdhCollectQueryData(self.query);
            }
        }
        match self.tile {
            Some(Tile::Cpu) => {
                if let Some(counter) = self.cores_counter {
                    // Names are "group,core"; the totals are left out.
                    let mut cores: Vec<((u32, u32), f32)> = counter_array(counter, &mut self.scratch)
                        .into_iter()
                        .filter_map(|(name, value)| {
                            let (group, core) = name.split_once(',')?;
                            Some(((group.parse().ok()?, core.parse().ok()?), (value as f32).clamp(0.0, 100.0)))
                        })
                        .collect();
                    cores.sort_by_key(|c| c.0);
                    self.cores = cores.into_iter().map(|c| c.1).collect();
                }
                let now = Instant::now();
                let ticks = now.duration_since(self.when).as_secs_f64() * 10_000_000.0;
                let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
                let list = processes(&mut self.process_buffer);
                if ticks > 0.0 && !self.before.is_empty() {
                    let before = &self.before;
                    let used = list.iter().filter_map(|p| {
                        let spent = p.cpu.saturating_sub(*before.get(&p.pid)?);
                        Some((p.name.clone(), (spent as f64 / (ticks * threads) * 100.0) as f32))
                    });
                    self.top_cpu = largest(used, 5);
                }
                self.before = list.into_iter().map(|p| (p.pid, p.cpu)).collect();
                self.when = now;
            }
            Some(Tile::Ram) => {
                let list = processes(&mut self.process_buffer);
                self.top_memory = largest(list.into_iter().map(|p| (p.name, p.private)), 6);
            }
            Some(Tile::Gpu) => {
                self.card = self.nvidia.as_ref().and_then(|n| n.read());
                if let Some(counter) = self.gpu_counter {
                    let names: HashMap<u32, String> = processes(&mut self.process_buffer).into_iter().map(|p| (p.pid, p.name)).collect();
                    self.gpu_memory = by_program(counter_array(counter, &mut self.scratch), &names);
                }
            }
            Some(Tile::Net) => {
                if self.rounds % 5 == 1 {
                    self.net = net_info();
                } else if let (Some(info), Some(all)) = (&mut self.net, adapters()) {
                    if let Some(a) = all.into_iter().find(|a| a.name == info.name) {
                        info.received = a.received;
                        info.sent = a.sent;
                    }
                }
            }
            _ => {}
        }
    }
}

impl Drop for Detail {
    fn drop(&mut self) {
        if self.query != 0 {
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_with_the_same_name_are_added_up_and_the_largest_come_first() {
        let pairs = vec![("edge".to_string(), 10u64), ("code".to_string(), 25), ("edge".to_string(), 30), ("tiny".to_string(), 1)];
        assert_eq!(largest(pairs.into_iter(), 2), vec![("edge".to_string(), 40), ("code".to_string(), 25)]);
    }

    #[test]
    fn video_memory_is_listed_for_the_busiest_adapter_only() {
        let mb = 1024.0 * 1024.0;
        let names: HashMap<u32, String> = [(10, "game.exe"), (11, "browser.exe"), (12, "browser.exe")].into_iter().map(|(p, n)| (p, n.to_string())).collect();
        let readings = vec![
            ("pid_10_luid_0x00000000_0x0000AAAA_phys_0".to_string(), 4000.0 * mb),
            ("pid_11_luid_0x00000000_0x0000AAAA_phys_0".to_string(), 300.0 * mb),
            ("pid_12_luid_0x00000000_0x0000AAAA_phys_0".to_string(), 200.0 * mb),
            ("pid_10_luid_0x00000000_0x0000BBBB_phys_0".to_string(), 900.0 * mb), // a second adapter
            ("pid_99_luid_0x00000000_0x0000AAAA_phys_0".to_string(), 500.0 * mb), // a program that has since closed
            ("pid_11_luid_0x00000000_0x0000AAAA_phys_1".to_string(), 5.0 * mb),
        ];
        let listed = by_program(readings, &names);
        assert_eq!(listed, vec![("game.exe".to_string(), 4000 * 1024 * 1024), ("browser.exe".to_string(), 500 * 1024 * 1024)]);
    }

    #[test]
    fn the_running_programs_can_be_read() {
        let mut buffer = Vec::new();
        let list = processes(&mut buffer);
        assert!(list.len() > 5, "only {} programs found", list.len());
        assert!(list.iter().all(|p| p.pid != 0 && !p.name.is_empty()));
        // This test is itself a running program and must be in the list.
        let me = std::process::id();
        let mine = list.iter().find(|p| p.pid == me).expect("this test's own process is missing from the list");
        assert!(mine.name.to_lowercase().contains("monitor_panel"), "own name read as {:?}", mine.name);
        assert!(mine.private > 100_000, "own memory read as {}", mine.private);
    }
}

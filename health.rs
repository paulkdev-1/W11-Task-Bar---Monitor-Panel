//! Disk health: bad sectors, wear, temperature, and each disk's own failure forecast.
//!
//! Disks are opened with no access rights at all, which lets a normal program ask
//! questions but not read or write the disk. No administrator rights are used.
//! Disks are asked once an hour, and a sleeping disk is left asleep.

use std::collections::HashMap;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE};
use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows::Win32::System::Power::GetDevicePowerState;
use windows::Win32::System::IO::DeviceIoControl;

use crate::protect::State;

/// What one physical disk says about itself.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Disk {
    pub number: u32,
    pub model: String,
    /// Tells this disk from others in the record file. Made from the serial number, not the number itself.
    pub key: String,
    /// How it is connected, in Windows' numbering.
    pub bus: u32,
    /// The disk answered a health question.
    pub answered: bool,
    /// The disk itself expects to fail.
    pub failing: bool,
    /// Bad sectors: moved aside, waiting or unreadable (or errors, on an NVMe disk).
    pub bad: Option<u64>,
    /// How much of its rated life is used, in percent. NVMe disks only.
    pub worn: Option<u32>,
    pub temperature: Option<i32>,
    pub hours: Option<u64>,
    /// The disk raised a lesser alarm of its own (too hot).
    pub alarm: bool,
}

const BUS_ATA: u32 = 3;
const BUS_RAID: u32 = 8;
const BUS_SATA: u32 = 11;
const BUS_SPACES: u32 = 16;

struct Device(HANDLE);

impl Device {
    fn open(path: &str) -> Option<Self> {
        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe { CreateFileW(PCWSTR(wide.as_ptr()), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), HANDLE::default()).ok().map(Device) }
    }

    fn ask(&self, code: u32, question: &[u8], room: usize) -> Option<Vec<u8>> {
        let mut answer = vec![0u8; room];
        let mut got = 0u32;
        unsafe {
            DeviceIoControl(self.0, code, Some(question.as_ptr() as *const _), question.len() as u32, Some(answer.as_mut_ptr() as *mut _), room as u32, Some(&mut got), None).ok()?;
        }
        answer.truncate(got as usize);
        Some(answer)
    }

    /// False only when Windows says the disk has gone to sleep.
    fn awake(&self) -> bool {
        let mut on = BOOL(1);
        unsafe { !GetDevicePowerState(self.0, &mut on).as_bool() || on.as_bool() }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn number(bytes: &[u8], at: usize, size: usize) -> Option<u64> {
    let mut wide = [0u8; 8];
    wide[..size].copy_from_slice(bytes.get(at..at + size)?);
    Some(u64::from_le_bytes(wide))
}

/// Reads the health table of a SATA disk (30 entries of 12 bytes after a 2-byte version).
pub fn read_table(table: &[u8], disk: &mut Disk) {
    let mut found: HashMap<u8, u64> = HashMap::new();
    for entry in table.get(2..).unwrap_or(&[]).chunks_exact(12).take(30).filter(|e| e[0] != 0) {
        // The value has six bytes; makers often keep other figures in the upper two.
        found.insert(entry[0], u32::from_le_bytes([entry[5], entry[6], entry[7], entry[8]]) as u64);
    }
    let moved = found.get(&5).copied();
    // 197 is waiting to be moved, 198 could not be read. They usually name the same sectors.
    let waiting = found.get(&197).copied().unwrap_or(0).max(found.get(&198).copied().unwrap_or(0));
    disk.bad = moved.map(|m| m + waiting).or((waiting > 0).then_some(waiting));
    disk.hours = found.get(&9).copied();
    disk.temperature = found.get(&194).map(|t| (t & 0xFF) as i32).filter(|t| (1..=100).contains(t));
}

/// Reads an NVMe disk's health log.
pub fn read_log(log: &[u8], disk: &mut Disk) -> Option<()> {
    let warning = *log.first()?;
    disk.temperature = number(log, 1, 2).map(|k| k as i32 - 273).filter(|t| (1..=120).contains(t));
    disk.worn = log.get(5).map(|w| *w as u32);
    disk.hours = number(log, 128, 8);
    disk.bad = number(log, 160, 8);
    disk.alarm = warning & 0b10 != 0; // too hot
    disk.failing = warning & !0b10 != 0; // spare space low, unreliable, read-only, or its backup failed
    Some(())
}

fn about(device: &Device, disk: &mut Disk) -> Option<()> {
    const PROPERTY: u32 = 0x2D1400;
    let d = device.ask(PROPERTY, &[0u8; 12], 1024)?;
    let text = |at: usize| {
        let start = number(&d, at, 4).unwrap_or(0) as usize;
        let bytes = if start == 0 { &[][..] } else { d.get(start..).unwrap_or(&[]) };
        String::from_utf8_lossy(&bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]).trim().to_string()
    };
    disk.model = text(16);
    disk.bus = number(&d, 28, 4)? as u32;
    // A short fingerprint, so the record file does not hold the serial number.
    let print = format!("{}|{}", disk.model, text(24)).bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    disk.key = format!("{print:016x}");
    Some(())
}

fn ask_health(device: &Device, disk: &mut Disk) {
    // The disk's own forecast; on SATA the full health table comes with it.
    if let Some(answer) = device.ask(0x2D1100, &[], 516) {
        if let Some(verdict) = number(&answer, 0, 4) {
            disk.answered = true;
            disk.failing = verdict != 0;
            if disk.bus == BUS_SATA || disk.bus == BUS_ATA {
                read_table(&answer[4..], disk);
            }
        }
        return;
    }
    // NVMe: health log page 2.
    let mut question = vec![0u8; 560];
    for (n, value) in [50u32, 0, 3, 2, 2, 0, 40, 512].iter().enumerate() {
        question[n * 4..n * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    if let Some(answer) = device.ask(0x2D1400, &question, 560) {
        disk.answered = answer.get(48..).and_then(|log| read_log(log, disk)).is_some();
    }
}

/// Asks every disk. A sleeping disk keeps what it said last time.
fn disks(before: &[Disk]) -> Vec<Disk> {
    (0..32)
        .filter_map(|n| {
            let device = Device::open(&format!("\\\\.\\PhysicalDrive{n}"))?;
            let mut disk = Disk { number: n, ..Default::default() };
            about(&device, &mut disk);
            if device.awake() {
                ask_health(&device, &mut disk);
            } else if let Some(old) = before.iter().find(|b| b.key == disk.key) {
                disk = Disk { number: n, ..old.clone() };
            }
            Some(disk)
        })
        .collect()
}

/// The disks a drive letter lies on, and whether the set can lose one of them.
fn members(letter: char, size: u64) -> (Vec<u32>, bool) {
    let Some(answer) = Device::open(&format!("\\\\.\\{letter}:")).and_then(|d| d.ask(0x560000, &[], 1024)) else { return (Vec::new(), true) };
    let count = number(&answer, 0, 4).unwrap_or(0) as usize;
    let (mut found, mut total) = (Vec::new(), 0u64);
    for n in 0..count.min(32) {
        if let (Some(disk), Some(length)) = (number(&answer, 8 + n * 24, 4), number(&answer, 24 + n * 24, 8)) {
            total += length;
            if !found.contains(&(disk as u32)) {
                found.push(disk as u32);
            }
        }
    }
    (found, has_spare(size, total))
}

/// A set with a spare copy (mirror, RAID 5) takes clearly more disk space than the drive offers.
pub fn has_spare(size: u64, space_taken: u64) -> bool {
    (size as f64) < space_taken as f64 * 0.9
}

/// The health of one drive letter, in words.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub letter: char,
    /// Info means it could not be read.
    pub state: State,
    pub words: String,
    /// Temperature and hours of use.
    pub facts: String,
}

fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// One disk's verdict. `earlier` is an older bad sector count and how many days ago that was.
pub fn judge(disk: &Disk, earlier: Option<(u64, u64)>) -> (State, String) {
    if !disk.answered {
        return (State::Info, match disk.bus {
            BUS_RAID => "Health not readable behind this RAID card".into(),
            BUS_SPACES => "Windows storage pool: health of its disks not readable".into(),
            _ => "Health not readable".into(),
        });
    }
    let nvme = disk.worn.is_some();
    let count = |n: u64| match (nvme, n) {
        (true, 1) => "1 error".to_string(),
        (true, n) => format!("{} errors", thousands(n)),
        (false, 1) => "1 bad sector".to_string(),
        (false, n) => format!("{} bad sectors", thousands(n)),
    };
    if disk.failing {
        return (State::Bad, "Failing: back it up now".into());
    }
    if let Some(bad) = disk.bad.filter(|b| *b > 0) {
        return (State::Warn, match earlier {
            Some((old, days)) if old < bad => format!("Watch: {}, was {} {} ago", count(bad), thousands(old), if days == 1 { "1 day".into() } else { format!("{days} days") }),
            _ => format!("Watch: {}", count(bad)),
        });
    }
    if disk.alarm {
        return (State::Warn, "Watch: too hot".into());
    }
    if let Some(worn) = disk.worn {
        return if worn >= 90 { (State::Warn, format!("Watch: {worn}% worn")) } else { (State::Good, format!("Good, no errors, {worn}% worn")) };
    }
    (State::Good, if disk.bad.is_some() { "Good, no bad sectors".into() } else { "Good".into() })
}

/// The verdict for a drive that lies on one disk or several.
pub fn judge_set(members: &[(u32, State, String)], spare: bool) -> (State, String) {
    let Some(worst) = members.iter().max_by_key(|m| m.1) else { return (State::Info, "Health not readable".into()) };
    if members.len() == 1 {
        return (worst.1, worst.2.clone());
    }
    let unreadable = members.iter().any(|m| m.1 == State::Info);
    match (worst.1, spare) {
        // Without a spare copy, one bad disk loses everything, so even a "watch" is serious.
        (State::Warn | State::Bad, false) => (State::Bad, format!("At risk: disk {} is in trouble, no spare copy", worst.0)),
        (State::Warn | State::Bad, true) => (State::Warn, format!("Watch: replace disk {} in this set", worst.0)),
        _ if unreadable => (State::Info, format!("Set of {}: not all disks readable", members.len())),
        _ => (State::Good, format!("Good, all {} disks{}", members.len(), if spare { "" } else { ", no spare copy" })),
    }
}

fn today() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0)
}

/// The record: one line "day count disk" for the first count seen and for every change after it.
#[derive(Default)]
pub struct Record(Vec<(u64, u64, String)>);

impl Record {
    pub fn parse(text: &str) -> Self {
        Self(text.lines().filter_map(|l| { let mut p = l.split_whitespace(); Some((p.next()?.parse().ok()?, p.next()?.parse().ok()?, p.next()?.to_string())) }).collect())
    }

    /// Notes a count; true when it is new and should be saved.
    pub fn note(&mut self, day: u64, count: u64, key: &str) -> bool {
        let new = self.0.iter().rev().find(|r| r.2 == key).map(|r| r.1) != Some(count);
        if new {
            self.0.push((day, count, key.to_string()));
        }
        new
    }

    /// The count a month ago, or the oldest known: (count, days ago). None when nothing is older than today.
    pub fn earlier(&self, day: u64, key: &str) -> Option<(u64, u64)> {
        let mine = || self.0.iter().filter(|r| r.2 == key);
        if let Some(r) = mine().filter(|r| r.0 + 30 <= day).last() {
            return Some((r.1, 30));
        }
        mine().next().filter(|r| r.0 < day).map(|r| (r.1, day - r.0))
    }

    pub fn text(&self) -> String {
        self.0.iter().map(|r| format!("{} {} {}\n", r.0, r.1, r.2)).collect()
    }
}

/// Reads every disk and judges every drive letter. `before` is kept between calls.
pub fn read(drives: &[(char, u64)], before: &mut Vec<Disk>, record_file: &Path) -> Vec<Verdict> {
    #[allow(unused_mut)]
    let mut found = disks(before);
    // Development builds only: MP_DISK=trouble shows made-up trouble, to check how it looks.
    #[cfg(debug_assertions)]
    let pretend = std::env::var("MP_DISK").as_deref() == Ok("trouble");
    #[cfg(not(debug_assertions))]
    let pretend = false;
    #[cfg(debug_assertions)]
    if pretend {
        for d in &mut found {
            match d.number {
                0 => d.failing = true,
                1 => d.bad = Some(8),
                2 => d.answered = false,
                _ => {}
            }
        }
    }
    let day = today();
    let mut record = Record::parse(&std::fs::read_to_string(record_file).unwrap_or_default());
    let mut changed = false;
    for d in &found {
        if let Some(bad) = d.bad {
            changed |= record.note(day, bad, &d.key);
        }
    }
    if changed && !pretend {
        let _ = std::fs::write(record_file, record.text());
    }
    let verdicts = drives
        .iter()
        .map(|&(letter, size)| {
            let (on, spare) = members(letter, size);
            let mine: Vec<&Disk> = found.iter().filter(|d| on.contains(&d.number)).collect();
            let judged: Vec<(u32, State, String)> = mine.iter().map(|d| { let (s, w) = judge(d, record.earlier(day, &d.key)); (d.number, s, w) }).collect();
            let (state, words) = judge_set(&judged, spare);
            let mut facts = Vec::new();
            if let Some(t) = mine.iter().filter_map(|d| d.temperature).max() {
                facts.push(format!("{t} °C"));
            }
            if let Some(h) = mine.iter().filter_map(|d| d.hours).max() {
                facts.push(format!("{} hours", thousands(h)));
            }
            Verdict { letter, state, words, facts: facts.join("  ·  ") }
        })
        .collect();
    *before = found;
    verdicts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(entries: &[(u8, u64)]) -> Vec<u8> {
        let mut t = vec![0u8; 512];
        for (n, (id, raw)) in entries.iter().enumerate() {
            let at = 2 + n * 12;
            t[at] = *id;
            t[at + 5..at + 11].copy_from_slice(&raw.to_le_bytes()[..6]);
        }
        t
    }

    fn sata(bad: u64) -> Disk {
        Disk { answered: true, bus: BUS_SATA, bad: Some(bad), ..Default::default() }
    }

    #[test]
    fn a_sata_table_is_read() {
        let mut d = Disk::default();
        // The temperature is a real value from a Seagate disk, which packs more into the upper bytes.
        read_table(&table(&[(5, 6), (9, 14334), (194, 60129542167), (197, 2), (198, 2)]), &mut d);
        assert_eq!((d.bad, d.hours, d.temperature), (Some(8), Some(14334), Some(23)));
    }

    #[test]
    fn an_nvme_log_is_read() {
        let mut log = vec![0u8; 512];
        log[1..3].copy_from_slice(&314u16.to_le_bytes());
        log[5] = 6;
        log[128..136].copy_from_slice(&10336u64.to_le_bytes());
        let mut d = Disk { answered: true, ..Default::default() };
        read_log(&log, &mut d);
        assert_eq!((d.temperature, d.worn, d.hours, d.bad, d.failing), (Some(41), Some(6), Some(10336), Some(0), false));
        assert_eq!(judge(&d, None), (State::Good, "Good, no errors, 6% worn".into()));
        log[0] = 0b10;
        read_log(&log, &mut d);
        assert_eq!(judge(&d, None).0, State::Warn, "too hot is a warning");
        log[0] = 0b100;
        read_log(&log, &mut d);
        assert_eq!(judge(&d, None).0, State::Bad, "unreliable is failing");
    }

    #[test]
    fn a_disk_is_judged() {
        assert_eq!(judge(&sata(0), None), (State::Good, "Good, no bad sectors".into()));
        assert_eq!(judge(&sata(8), Some((0, 30))), (State::Warn, "Watch: 8 bad sectors, was 0 30 days ago".into()));
        assert_eq!(judge(&sata(8), Some((8, 30))).1, "Watch: 8 bad sectors");
        assert_eq!(judge(&Disk { failing: true, ..sata(0) }, None).0, State::Bad);
        assert_eq!(judge(&Disk { bus: BUS_RAID, ..Default::default() }, None).0, State::Info, "silence is never called good");
    }

    #[test]
    fn a_set_without_a_spare_copy_is_at_risk_when_one_disk_is() {
        let m = |n, s| (n, s, String::new());
        assert_eq!(judge_set(&[m(4, State::Good), m(5, State::Warn)], false), (State::Bad, "At risk: disk 5 is in trouble, no spare copy".into()));
        assert_eq!(judge_set(&[m(4, State::Good), m(5, State::Bad)], true).0, State::Warn);
        assert_eq!(judge_set(&[m(4, State::Good), m(5, State::Info)], false).0, State::Info);
        assert_eq!(judge_set(&[m(4, State::Good), m(5, State::Good)], false).0, State::Good);
        assert_eq!(judge_set(&[], false).0, State::Info);
        assert!(!has_spare(2000, 2000), "RAID 0");
        assert!(has_spare(1000, 2000), "mirror");
        assert!(has_spare(2000, 3000), "RAID 5");
    }

    #[test]
    fn the_record_keeps_changes_and_looks_a_month_back() {
        let mut r = Record::parse("100 0 aa\n105 2 bb\n");
        assert!(!r.note(120, 0, "aa"), "no change, nothing to save");
        assert!(r.note(140, 8, "aa"));
        assert_eq!(r.earlier(141, "aa"), Some((0, 30)));
        assert_eq!(r.earlier(110, "bb"), Some((2, 5)));
        assert_eq!(r.earlier(105, "bb"), None, "first seen today");
        assert_eq!(Record::parse(&r.text()).0, r.0);
    }
}

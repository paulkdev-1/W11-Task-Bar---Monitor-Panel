//! What the user chose: which tiles show, their order, which stay longest on a
//! narrow bar, the bar's width, and starting with Windows. Kept in a small text
//! file beside the program; a missing or damaged line falls back to the default.

use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
};

use crate::layout::MIN_W;
use crate::readings::Tile;

const NAMES: [(Tile, &str); 6] =
    [(Tile::Net, "network"), (Tile::Cpu, "cpu"), (Tile::Gpu, "gpu"), (Tile::Ram, "memory"), (Tile::Disk, "disks"), (Tile::Protection, "protection")];

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// The width the user said Yes to. None means full size.
    pub width: Option<f32>,
    /// The same for a taskbar at the left or right of the screen, where the bar is upright.
    pub height: Option<f32>,
    /// Every tile from left to right, and whether it shows.
    pub order: Vec<(Tile, bool)>,
    /// Every tile, from kept longest to dropped first on a narrow bar.
    pub keep: Vec<Tile>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            width: None,
            height: None,
            order: NAMES.iter().map(|n| (n.0, true)).collect(),
            keep: vec![Tile::Cpu, Tile::Gpu, Tile::Net, Tile::Protection, Tile::Ram, Tile::Disk],
        }
    }
}

fn name(tile: Tile) -> &'static str {
    NAMES.iter().find(|n| n.0 == tile).map(|n| n.1).unwrap_or("")
}

fn named(text: &str) -> Option<Tile> {
    NAMES.iter().find(|n| n.1 == text).map(|n| n.0)
}

impl Settings {
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        let line = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key)).map(str::trim);
        let size = |key: &str| line(key).and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite() && *v >= MIN_W && *v <= 4000.0);
        s.width = size("width=");
        s.height = size("height=");
        if let Some(list) = line("tiles=") {
            // "cpu,-gpu": a minus sign means turned off. Tiles the file does not name go at the end.
            let mut order: Vec<(Tile, bool)> = Vec::new();
            for word in list.split(',').map(str::trim) {
                let (on, word) = match word.strip_prefix('-') {
                    Some(rest) => (false, rest),
                    None => (true, word),
                };
                if let Some(tile) = named(word).filter(|t| !order.iter().any(|o| o.0 == *t)) {
                    order.push((tile, on));
                }
            }
            for default in &s.order {
                if !order.iter().any(|o| o.0 == default.0) {
                    order.push(*default);
                }
            }
            if order.iter().any(|o| o.1) {
                s.order = order;
            }
        }
        if let Some(list) = line("keep=") {
            let mut keep: Vec<Tile> = Vec::new();
            for tile in list.split(',').filter_map(|word| named(word.trim())).chain(s.keep.clone()) {
                if !keep.contains(&tile) {
                    keep.push(tile);
                }
            }
            s.keep = keep;
        }
        s
    }

    pub fn text(&self) -> String {
        let tiles: Vec<String> = self.order.iter().map(|(t, on)| format!("{}{}", if *on { "" } else { "-" }, name(*t))).collect();
        let keep: Vec<&str> = self.keep.iter().map(|t| name(*t)).collect();
        let width = self.width.map(|w| format!("width={w:.0}\n")).unwrap_or_default();
        let height = self.height.map(|h| format!("height={h:.0}\n")).unwrap_or_default();
        format!("{width}{height}tiles={}\nkeep={}\n", tiles.join(","), keep.join(","))
    }

    /// The chosen size along the taskbar. Each direction has its own.
    pub fn length(&mut self, upright: bool) -> &mut Option<f32> {
        if upright { &mut self.height } else { &mut self.width }
    }

    pub fn shows(&self, tile: Tile) -> bool {
        self.order.iter().any(|o| *o == (tile, true))
    }

    /// Turns a tile on or off. The last tile that shows cannot be turned off. `usable` is what this PC can read.
    pub fn toggle(&mut self, tile: Tile, usable: &[Tile]) -> bool {
        let others = self.order.iter().any(|o| o.1 && o.0 != tile && usable.contains(&o.0));
        match self.order.iter_mut().find(|o| o.0 == tile) {
            Some(o) if !o.1 || others => {
                o.1 = !o.1;
                true
            }
            _ => false,
        }
    }

    /// Moves a tile one place along the bar, stepping over tiles this PC cannot read.
    pub fn shift(&mut self, tile: Tile, right: bool, usable: &[Tile]) -> bool {
        step(&mut self.order, |o| o.0 == tile, right, |o| usable.contains(&o.0))
    }

    /// Makes a tile stay one place longer, or shorter, on a narrow bar. Steps over tiles that do not show.
    pub fn rank(&mut self, tile: Tile, shorter: bool, usable: &[Tile]) -> bool {
        let showing: Vec<Tile> = usable.iter().copied().filter(|t| self.shows(*t)).collect();
        step(&mut self.keep, |t| *t == tile, shorter, |t| showing.contains(t))
    }
}

/// Swaps an entry with its nearest counted neighbour, after it or before it.
fn step<T>(list: &mut [T], this: impl Fn(&T) -> bool, after: bool, counts: impl Fn(&T) -> bool) -> bool {
    let Some(at) = list.iter().position(this) else { return false };
    let other = if after { (at + 1..list.len()).find(|&i| counts(&list[i])) } else { (0..at).rev().find(|&i| counts(&list[i])) };
    match other {
        Some(other) => {
            list.swap(at, other);
            true
        }
        None => false,
    }
}

// Starting with Windows: the user's own "Run" list, which needs no administrator rights.
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
/// Where Task Manager notes that the user switched a start-up program off.
const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const ENTRY: PCWSTR = w!("Monitor Panel");

fn command() -> Option<String> {
    Some(format!("\"{}\"", std::env::current_exe().ok()?.display()))
}

/// True when this copy of the program starts with Windows.
pub fn starts_with_windows() -> bool {
    let mut text = [0u16; 1024];
    let mut size = std::mem::size_of_val(&text) as u32;
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, ENTRY, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr() as *mut _), Some(&mut size)) };
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    let ours = read.is_ok() && command().map(|c| c.eq_ignore_ascii_case(&String::from_utf16_lossy(&text[..end]))).unwrap_or(false);
    let mut note = [0u8; 16];
    let mut size = note.len() as u32;
    let noted = unsafe { RegGetValueW(HKEY_CURRENT_USER, APPROVED, ENTRY, RRF_RT_REG_BINARY, None, Some(note.as_mut_ptr() as *mut _), Some(&mut size)) };
    ours && !(noted.is_ok() && note[0] & 1 == 1)
}

pub fn start_with_windows(on: bool) -> bool {
    unsafe {
        // Task Manager's note would overrule this choice, so it goes either way.
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, ENTRY);
        if on {
            let Some(command) = command() else { return false };
            let wide: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, ENTRY, REG_SZ.0, Some(wide.as_ptr() as *const _), wide.len() as u32 * 2).is_ok()
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, ENTRY).is_ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Tile; 6] = [Tile::Net, Tile::Cpu, Tile::Gpu, Tile::Ram, Tile::Disk, Tile::Protection];

    #[test]
    fn settings_survive_being_saved() {
        let mut s = Settings { width: Some(300.0), height: Some(180.0), ..Default::default() };
        assert!(s.toggle(Tile::Gpu, &ALL) && s.shift(Tile::Disk, false, &ALL) && s.rank(Tile::Disk, false, &ALL));
        assert_eq!(Settings::parse(&s.text()), s);
    }

    #[test]
    fn older_and_damaged_files_still_work() {
        let old = Settings::parse("width=182\n");
        assert_eq!((old.width, old.order), (Some(182.0), Settings::default().order));
        assert_eq!(Settings::parse("# full size\n"), Settings::default());
        assert_eq!(Settings::parse("width=nonsense\ntiles=\nkeep=??,?"), Settings::default());
        let part = Settings::parse("tiles=disks,-cpu,disks,banana");
        assert_eq!(part.order[..2], [(Tile::Disk, true), (Tile::Cpu, false)]);
        assert_eq!(part.order.len(), 6, "tiles the file does not name are added");
        assert!(Settings::parse("tiles=-network,-cpu,-gpu,-memory,-disks,-protection").shows(Tile::Cpu), "an empty bar is refused");
    }

    #[test]
    fn the_last_tile_cannot_be_turned_off() {
        let mut s = Settings::default();
        let usable = [Tile::Net, Tile::Cpu]; // the others cannot be read on this imaginary PC
        assert!(s.toggle(Tile::Net, &usable));
        assert!(!s.toggle(Tile::Cpu, &usable));
        assert!(s.toggle(Tile::Net, &usable), "turning one back on always works");
    }

    #[test]
    fn moving_steps_over_what_is_not_there() {
        let mut s = Settings::default();
        let usable = [Tile::Net, Tile::Cpu, Tile::Ram];
        assert!(s.shift(Tile::Cpu, true, &usable));
        assert_eq!(s.order.iter().map(|o| o.0).filter(|t| usable.contains(t)).collect::<Vec<_>>(), [Tile::Net, Tile::Ram, Tile::Cpu]);
        assert!(!s.shift(Tile::Net, false, &usable), "already first");
        assert!(!s.rank(Tile::Cpu, false, &usable), "already kept longest");
    }
}

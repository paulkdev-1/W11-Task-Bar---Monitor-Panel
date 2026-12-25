#![windows_subsystem = "windows"]
//! Monitor Panel: a small bar of live readings on the empty first part of the
//! Windows 11 taskbar (left, or top when it is upright), with a divider line that can be dragged to resize it.
//!
//! It is an ordinary window with no frame that sits on top of the taskbar.
//! Nothing in Windows or in the taskbar is changed or patched.
//!
//! Options:  --log     write what the bar decides to monitor-panel.log beside the program
//!           --layout  write what is on the taskbar to taskbar-layout.txt and stop
//!           --exit    close the bar that is already running
//!           --settings  open the settings of the bar that is already running
//!           --readings  write everything the bar reads to readings.txt and stop

mod detail;
mod draw;
mod gpu;
mod health;
mod layout;
mod nvidia;
mod panel;
mod protect;
mod readings;
mod settings;
mod taskbar;
mod theme;

use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::{
    SHQueryUserNotificationState, ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use readings::{Sources, Strip, Tile};
use settings::Settings;
use taskbar::{Edge, Scanner, Spot};

// Sizes at normal (100%) display scaling; multiplied by the scale when used.
const LEFT: f32 = 6.0; // from the start of the free part to the bar
const BAR_H: f32 = 40.0;
const SPACE: f32 = 4.0; // between the last tile and the divider
const DIVIDER_W: f32 = 5.0;
const GRIP: f32 = 4.0; // the divider takes the mouse this far to its right as well
const GAP: f32 = 10.0; // between the divider and the Start button, always kept free


const CLASS: PCWSTR = w!("MonitorPanelBar");
const PANEL_CLASS: PCWSTR = w!("MonitorPanelDetails");
const WM_SPOT: u32 = WM_APP + 1; // the taskbar reader has something new
const WM_PANEL_FOCUS: u32 = WM_APP + 2; // a panel gained or lost the keyboard
const WM_FRONT: u32 = WM_APP + 3; // another window came to the front
const WM_TURN_ON: u32 = WM_APP + 8; // the program was opened again while running
const WM_TRAY: u32 = WM_APP + 7; // the mouse did something on the tray icon
const WM_OPEN_SETTINGS: u32 = WM_APP + 6; // sent by --settings
const WM_HEALTH: u32 = WM_APP + 5; // a fresh round of disk health is ready
const WM_PROTECTION: u32 = WM_APP + 4; // a fresh round of protection checks is ready
const KEY_ESCAPE: usize = 0x1B;
const WM_ACCENT_CHANGED: u32 = 0x0320; // Windows' accent colour changed
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_READ: usize = 1; // take a reading and redraw
const TIMER_PLACE: usize = 2; // check the place, full screen and stacking
const TIMER_ASK: usize = 3; // count down the "Keep this size?" question
const TIMER_SETTLE: usize = 4; // look again a moment after the window in front changed
const TIMER_TRIM: usize = 5; // hand memory that is no longer needed back to Windows
// To stay light, the bar reads slowly while nobody is looking closely.
const READ_IDLE_MS: u32 = 3000; // no panel open
const READ_LIVE_MS: u32 = 1000; // a panel is open and its graph is being watched
const PLACE_MS: u32 = 2000; // the safety check of the bar's place; changes are also noticed at once
/// A panel closes by itself when the mouse has been away from it and its tile this long.
const PANEL_AWAY_SECONDS: u64 = 30;
const ASK_SECONDS: u32 = 10;
const MENU_EXIT: usize = 1;
const MENU_FULL: usize = 2;
const MENU_SETTINGS: usize = 3;
const MENU_POWER: usize = 4;
const MENU_STARTUP: usize = 5;
const MENU_RESTART: usize = 6;
const MENU_ABOUT: usize = 7;

/// The newest reading of the taskbar, written by the reader thread.
static SPOT: Mutex<Option<Spot>> = Mutex::new(None);
/// The bar's own window, so a panel can send it a message.
static MAIN: AtomicIsize = AtomicIsize::new(0);
/// The newest disk health, written by its own thread, and that thread, so it can be woken.
static HEALTH: Mutex<Option<Vec<health::Verdict>>> = Mutex::new(None);
static HEALTH_READER: OnceLock<std::thread::Thread> = OnceLock::new();
static PROTECTION_READER: OnceLock<std::thread::Thread> = OnceLock::new();
/// Whether the Disk and Protection tiles show; their checks rest when they do not.
static WANT_HEALTH: AtomicBool = AtomicBool::new(true);
static WANT_PROTECTION: AtomicBool = AtomicBool::new(true);
/// False while the bar is turned off from its menu.
static WANT_BAR: AtomicBool = AtomicBool::new(true);

fn rest_while_off(want: &AtomicBool) {
    while !want.load(Ordering::Relaxed) {
        std::thread::park();
    }
}
/// The newest protection checks, written by their own thread.
static PROTECTION: Mutex<Option<Vec<protect::Check>>> = Mutex::new(None);
/// The thread that reads the taskbar, so it can be woken when something changed.
static READER: OnceLock<std::thread::Thread> = OnceLock::new();

fn wake_reader() {
    if let Some(reader) = READER.get() {
        reader.unpark();
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Placement {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    dpi: u32,
    /// The side of the screen the taskbar is on. At the left or right the bar is upright, and its
    /// "width" below is its length down the taskbar.
    edge: Edge,
    /// Width of the tile area, at normal scaling.
    bar_w: f32,
    /// The widest the bar may be right now: its full size, or less when icons have spread.
    max_w: f32,
    /// Where a panel may go: on this screen, beside this taskbar.
    screen: RECT,
    taskbar: RECT,
}

impl Placement {
    /// A point's place along the bar: across the screen, or down it when the bar is upright.
    fn along(&self, x: i32, y: i32) -> i32 {
        if self.edge.upright() { y } else { x }
    }

    /// Where the bar starts on the screen, along the taskbar.
    fn start(&self) -> i32 {
        self.along(self.x, self.y)
    }
}

/// What is under the mouse.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    None,
    Tile(usize),
    More,
    Divider,
    Yes,
    No,
}

struct Drag {
    /// Where the mouse went down, along the bar.
    start_at: i32,
    start_w: f32,
    /// The saved size before the drag, to go back to on No.
    old: Option<f32>,
    /// The width the bar showed before the drag.
    old_shown: f32,
}

struct Ask {
    old: Option<f32>,
    old_shown: f32,
    seconds_left: u32,
}

/// The panel that is open above the bar.
struct Panel {
    hwnd: HWND,
    kind: panel::Kind,
    painter: draw::Painter,
    detail: detail::Detail,
    /// Where the tile that opened it starts along the taskbar, in screen pixels.
    anchor: i32,
    hover: panel::Hover,
    places: panel::Places,
    tracking: bool,
    /// The panel has the keyboard, so losing it means the user clicked elsewhere.
    active: bool,
    /// The window in front when the panel opened, for when the panel could not take the keyboard.
    front_before: HWND,
    /// Since when the mouse has been away from the panel and its tile.
    away_since: Option<Instant>,
}

struct App {
    hwnd: HWND,
    painter: draw::Painter,
    sources: Sources,
    placed: Placement,
    shown: bool,
    hidden_why: &'static str,
    hover: Hit,
    pressed: Hit,
    tracking: bool,
    drag: Option<Drag>,
    ask: Option<Ask>,
    /// The size being tried: while dragging and while the question is up.
    live_w: Option<f32>,
    log: Option<std::fs::File>,
    started: Instant,
    raises: u32,
    panel: Option<Panel>,
    /// The panel that closed last, and when.
    just_closed: Option<(panel::Kind, Instant)>,
    settings: Settings,
    starts_with_windows: bool,
    /// Turned off from the menu: only the tray icon stays.
    off: bool,
    icon: HICON,
    in_tray: bool,
    /// Explorer sends this when it has started again, and the tray is empty.
    taskbar_created: u32,
    /// When the mouse button last went down on the bar.
    pressed_at: Instant,
    /// The colours for the bar and for the panels, matching how Windows is set.
    themes: (theme::Theme, theme::Theme),
}

fn exe_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default()
}

fn settings_file() -> std::path::PathBuf {
    exe_dir().join("monitor-panel.settings")
}

fn load_settings() -> Settings {
    Settings::parse(&std::fs::read_to_string(settings_file()).unwrap_or_default())
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 96];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// True when a program covers the whole screen the taskbar is on (a game, a video).
fn full_screen_in_front(screen: &RECT, ours: HWND, taskbar: HWND) -> bool {
    unsafe {
        if SHQueryUserNotificationState().map(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN).unwrap_or(false) {
            return true;
        }
        let front = GetForegroundWindow();
        if front.is_invalid() || front == ours || front == taskbar {
            return false;
        }
        // The desktop itself also covers the whole screen; it does not count.
        if matches!(class_of(front).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(front, &mut r).is_err() {
            return false;
        }
        r.left <= screen.left && r.top <= screen.top && r.right >= screen.right && r.bottom >= screen.bottom
    }
}

/// True when the taskbar is stacked above our window, which would cover the bar.
fn taskbar_is_above(ours: HWND, taskbar: HWND) -> bool {
    unsafe {
        let mut h = GetTopWindow(HWND::default()).unwrap_or_default();
        while !h.is_invalid() {
            if h == ours {
                return false;
            }
            if h == taskbar {
                return true;
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
        }
        false
    }
}

impl App {
    fn log(&mut self, text: &str) {
        let t = self.started.elapsed().as_secs_f32();
        if let Some(file) = &mut self.log {
            let _ = writeln!(file, "{t:8.1}s  {text}");
        }
    }

    fn scale(&self) -> f32 {
        self.placed.dpi.max(96) as f32 / 96.0
    }

    fn arrange(&self) -> layout::BarLayout {
        let sizes = self.sizes(self.placed.edge.upright());
        let keep: Vec<usize> = self.settings.keep.iter().filter_map(|k| self.sources.tiles.iter().position(|t| t.tile == *k)).collect();
        // A tile with something wrong is the last to drop off a narrow bar.
        let warned: Vec<bool> = self.sources.tiles.iter().map(|t| t.troubled()).collect();
        layout::arrange(self.placed.bar_w, &sizes, &keep, &warned)
    }

    /// The three widths of every tile, in the order the tiles sit on the bar.
    fn sizes(&self, upright: bool) -> Vec<layout::Widths> {
        self.sources.tiles.iter().map(|t| if upright { t.heights() } else { t.widths() }).collect()
    }

    /// The width at which every tile shows in full. It grows when a drive is added.
    fn full_w(&self, upright: bool) -> f32 {
        layout::full_width(&self.sizes(upright))
    }

    /// Where the bar should be, or the reason it should be hidden.
    fn decide(&mut self, spot: Option<Spot>) -> Result<Placement, &'static str> {
        if self.off {
            return Err("turned off from the menu");
        }
        let spot = spot.ok_or("no taskbar found")?;
        if !spot.visible {
            return Err("the taskbar is not shown");
        }
        let taskbar = Scanner::taskbar_window().ok_or("no taskbar found")?;
        let bar = spot.taskbar;
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let monitor = MonitorFromRect(&bar, MONITOR_DEFAULTTOPRIMARY);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return Err("could not read the screen size");
            }
        }
        let screen = info.rcMonitor;
        // An auto-hidden taskbar slides off the screen and leaves only a thin edge.
        if taskbar::thickness_showing(&bar, &screen) <= 4 {
            return Err("the taskbar is auto-hidden");
        }
        if full_screen_in_front(&screen, self.hwnd, taskbar) {
            return Err("a full-screen program is in front");
        }
        let dpi = unsafe { GetDpiForWindow(taskbar) }.max(96);
        let s = dpi as f32 / 96.0;
        let edge = Edge::of(&bar, &screen);
        let upright = edge.upright();
        // Room for tiles: the free part less the first margin, the divider and the gap before Start.
        let room = (spot.free_end - spot.free_start) as f32 / s - LEFT - SPACE - DIVIDER_W - GAP;
        if room < layout::MIN_W {
            return Err("no room on the taskbar");
        }
        // The chosen size is the most the bar takes; it gives way when icons spread.
        let full = self.full_w(upright);
        let max_w = full.max(layout::MIN_W).min(room);
        let bar_w = self.live_w.or(*self.settings.length(upright)).unwrap_or(full).clamp(layout::MIN_W, max_w);
        // Along the taskbar: from the free part's start. Across it: in the middle.
        let start = spot.free_start + (LEFT * s).round() as i32;
        let long = ((bar_w + SPACE + DIVIDER_W + GRIP) * s).round() as i32;
        let (x, y, w, h) = if upright {
            let thick = bar.right - bar.left;
            let w = (layout::upright_across(thick as f32 / s) * s).round() as i32;
            (bar.left + (thick - w) / 2, start, w, long)
        } else {
            let h = (BAR_H * s).round() as i32;
            (start, bar.top + ((bar.bottom - bar.top) - h) / 2, long, h)
        };
        Ok(Placement {
            x,
            y,
            w,
            h,
            dpi,
            edge,
            bar_w,
            max_w,
            screen,
            taskbar: bar,
        })
    }

    /// Moves, shows or hides the bar so it matches the taskbar as it is now.
    fn place(&mut self) {
        // The panel closes on a click elsewhere. Normally Windows tells it so at once. This check
        // is the backup, and it also covers a panel that Windows did not let take the keyboard:
        // such a panel cannot be told, so a change of the window in front closes it instead.
        let close = self.panel.as_mut().and_then(|p| {
            let front = unsafe { GetForegroundWindow() };
            if front == p.hwnd {
                p.active = true;
                None
            } else if p.active {
                Some("clicked elsewhere")
            } else {
                (front != p.front_before).then_some("another window came to the front")
            }
        });
        if let Some(why) = close {
            self.close_panel(why);
        }
        let spot = *SPOT.lock().unwrap();
        if spot.map(|s| taskbar::is_upright(&s.taskbar) != self.placed.edge.upright()).unwrap_or(false) {
            // The taskbar went from flat to upright, or back: a size being tried means nothing now.
            self.close_panel("the taskbar was moved to another side");
            self.drop_sizing("the taskbar was moved to another side");
        }
        match self.decide(spot) {
            Ok(p) => {
                if p != self.placed || !self.shown {
                    self.placed = p;
                    self.shown = true;
                    unsafe {
                        let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, p.x, p.y, p.w, p.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    }
                    self.paint();
                    self.paint_panel();
                    if self.drag.is_none() {
                        let free = spot.map(|s| (s.free_start, s.free_end)).unwrap_or_default();
                        let lay = self.arrange();
                        self.log(&format!(
                            "shown at {},{} size {}x{}, taskbar at the {:?}: bar width {:.0} of at most {:.0}, {} tiles{}{} (free part {} to {}, scale {}%)",
                            p.x, p.y, p.w, p.h, p.edge, p.bar_w, p.max_w, lay.shown.len(),
                            if lay.mode == 0 { " with arrows" } else { " without arrows" },
                            if lay.hidden.is_empty() { String::new() } else { format!(", {} behind the more mark", lay.hidden.len()) },
                            free.0, free.1, p.dpi * 100 / 96
                        ));
                    }
                } else if let Some(taskbar) = Scanner::taskbar_window() {
                    if taskbar_is_above(self.hwnd, taskbar) {
                        unsafe {
                            let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        }
                        self.raises += 1;
                        if self.raises <= 20 || self.raises % 100 == 0 {
                            let still = taskbar_is_above(self.hwnd, taskbar);
                            self.log(&format!("the taskbar had moved above the bar; put the bar back on top (time {}, worked: {})", self.raises, !still));
                        }
                    }
                }
            }
            Err(why) => {
                if self.shown || self.hidden_why != why {
                    self.shown = false;
                    self.hidden_why = why;
                    unsafe {
                        let _ = ShowWindow(self.hwnd, SW_HIDE);
                    }
                    self.log(&format!("hidden: {why}"));
                    self.close_panel("the bar was hidden");
                    // A hidden bar cannot be dragged or answered.
                    self.drop_sizing("the bar was hidden");
                }
            }
        }
    }

    /// Drops a drag or an open question, keeping the old size.
    fn drop_sizing(&mut self, why: &str) {
        if self.drag.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.live_w = None;
        self.answer(false, why);
    }

    /// Where the question's parts sit along the bar.
    fn ask_places(&self) -> layout::Ask {
        if self.placed.edge.upright() { layout::ask_upright(self.placed.bar_w) } else { layout::ask(self.placed.bar_w) }
    }

    fn paint(&mut self) {
        if !self.shown {
            return;
        }
        let p = self.placed;
        let s = self.scale();
        let upright = p.edge.upright();
        let lay = self.arrange();
        let open = self.panel.as_ref().map(|p| p.kind); // its tile stays lit while the panel is open
        let px = |pair: (f32, f32)| (pair.0 * s, pair.1 * s);
        let result = {
            let ask = self.ask.as_ref().map(|a| {
                let at = self.ask_places();
                draw::AskView {
                    form: at.form,
                    label: px(at.label),
                    yes: px(at.yes),
                    no: px(at.no),
                    seconds: at.seconds.map(px),
                    seconds_left: a.seconds_left,
                    hover_yes: self.hover == Hit::Yes,
                    hover_no: self.hover == Hit::No,
                }
            });
            let tiles = lay
                .shown
                .iter()
                .map(|&(i, x, w)| {
                    let r = &self.sources.tiles[i];
                    // The Disk tile carries a small bar per drive, until it takes its smallest form.
                    let count = if lay.mode < 2 { r.drive_bars() } else { 0 };
                    let bars_w = readings::drive_bars_width(count);
                    // Side by side at the tile's right; on an upright bar in rows, under its strip.
                    let (first, step) = if upright {
                        (x + readings::UPRIGHT_TILE_H - 1.0, readings::DRIVE_ROW_H)
                    } else {
                        (x + w - 8.0 - bars_w, readings::DRIVE_BAR_W + readings::DRIVE_BAR_GAP)
                    };
                    let bars = r
                        .drives
                        .iter()
                        .take(count)
                        .enumerate()
                        .map(|(n, d)| draw::DriveBar {
                            x: (first + n as f32 * step) * s,
                            letter: d.letter,
                            used: d.used(),
                            nearly_full: d.used() >= readings::DRIVE_NEARLY_FULL,
                            trouble: self.sources.health.iter().find(|h| h.letter == d.letter).and_then(|h| trouble_colour(h.state)),
                        })
                        .collect();
                    let beside = if count > 0 { bars_w + readings::DRIVE_BARS_LEAD } else { 0.0 };
                    draw::TileView {
                        x: x * s,
                        w: w * s,
                        text_w: (w - 16.0 - beside) * s,
                        bars,
                        alarm: trouble_colour(r.health),
                        shield: r.shield.map(|state| match state {
                            protect::State::Good => (draw::GOOD, true),
                            protect::State::Info => (self.themes.0.wash(0.35), true),
                            protect::State::Warn => (draw::WARN, false),
                            protect::State::Bad => (draw::BAD, false),
                        }),
                        label: r.label,
                        text: &r.text,
                        arrow: (lay.mode == 0 || upright).then(|| r.trend()),
                        strip: r.strip,
                        color: match r.kind {
                            Strip::Level => draw::StripColor::Level(r.percent),
                            Strip::Activity => draw::StripColor::Activity,
                        },
                        hover: self.hover == Hit::Tile(i) || open == Some(panel::Kind::Tile(r.tile)),
                    }
                })
                .collect();
            let view = draw::View {
                scale: s,
                upright,
                letters_right: p.edge == Edge::Right,
                bar_w: p.bar_w * s,
                tiles,
                more: lay.more_x.map(|x| (x * s, layout::MORE_W * s, self.hover == Hit::More || open == Some(panel::Kind::More))),
                grip: (p.bar_w * s, (SPACE + DIVIDER_W + GRIP) * s),
                divider_x: (p.bar_w + SPACE) * s,
                divider_w: DIVIDER_W * s,
                divider_hot: self.drag.is_some() || self.hover == Hit::Divider,
                ask,
            };
            let hwnd = self.hwnd;
            let painter = &mut self.painter;
            painter.resize(p.w, p.h, s).and_then(|_| painter.present(hwnd, p.x, p.y, |canvas, w, h| canvas.bar(&view, w, h)))
        };
        if let Err(e) = result {
            self.log(&format!("drawing failed: {e}"));
        }
    }

    fn read(&mut self) {
        self.sources.sample();
        if let Some(p) = &mut self.panel {
            p.detail.sample();
        }
        self.paint();
        self.paint_panel();
        self.panel_away_check();
        if !self.in_tray {
            self.tray(false); // at sign-in the tray can be later than this program
        }
    }

    /// What is at this point of the bar's window (in its own pixels).
    fn hit(&self, x: i32, y: i32) -> Hit {
        if !self.shown || x < 0 || y < 0 || x >= self.placed.w || y >= self.placed.h {
            return Hit::None;
        }
        let at = self.placed.along(x, y) as f32 / self.scale();
        let within = |part: (f32, f32)| at >= part.0 && at < part.0 + part.1;
        if at >= self.placed.bar_w {
            return Hit::Divider;
        }
        if self.ask.is_some() {
            let at = self.ask_places();
            return if within(at.yes) {
                Hit::Yes
            } else if within(at.no) {
                Hit::No
            } else {
                Hit::None
            };
        }
        let lay = self.arrange();
        if let Some(&(i, _, _)) = lay.shown.iter().find(|&&(_, tx, tw)| within((tx, tw))) {
            return Hit::Tile(i);
        }
        match lay.more_x {
            Some(mx) if within((mx, layout::MORE_W)) => Hit::More,
            _ => Hit::None,
        }
    }

    fn mouse_moved(&mut self, x: i32, y: i32) {
        if !self.tracking {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            self.tracking = unsafe { TrackMouseEvent(&mut t).is_ok() };
        }
        if let Some(d) = &self.drag {
            // The bar's start stays put, so the mouse's place in the window gives the new width.
            let wide = d.start_w + (self.placed.along(x, y) - d.start_at) as f32 / self.scale();
            let wide = wide.round().clamp(layout::MIN_W, self.placed.max_w.max(layout::MIN_W));
            if self.live_w != Some(wide) {
                self.live_w = Some(wide);
                self.place();
            }
            return;
        }
        let over = self.hit(x, y);
        if over != self.hover {
            self.hover = over;
            self.paint();
        }
    }

    fn mouse_down(&mut self, x: i32, y: i32) {
        self.pressed_at = Instant::now();
        if self.drag.is_some() {
            return; // already dragging
        }
        self.pressed = self.hit(x, y);
        if self.pressed != Hit::Divider {
            return;
        }
        // Dragging again while the question is up keeps the size from before the first drag.
        let (old, old_shown) = match self.ask.take() {
            Some(a) => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_ASK);
                }
                (a.old, a.old_shown)
            }
            None => (*self.settings.length(self.placed.edge.upright()), self.placed.bar_w),
        };
        self.close_panel("the bar is being resized");
        self.drag = Some(Drag { start_at: self.placed.along(x, y), start_w: self.placed.bar_w, old, old_shown });
        unsafe {
            SetCapture(self.hwnd);
        }
        self.log(&format!("drag started at width {:.0}", self.placed.bar_w));
        self.paint();
    }

    fn mouse_up(&mut self, x: i32, y: i32) {
        if self.drag.is_some() {
            self.end_drag();
            unsafe {
                let _ = ReleaseCapture();
            }
        } else {
            let over = self.hit(x, y);
            if over == self.pressed {
                match over {
                    Hit::Yes => self.answer(true, "Yes"),
                    Hit::No => self.answer(false, "No"),
                    Hit::Tile(i) => {
                        let left = self.arrange().shown.iter().find(|t| t.0 == i).map(|t| t.1).unwrap_or(0.0);
                        self.tile_clicked(panel::Kind::Tile(self.sources.tiles[i].tile), left);
                    }
                    Hit::More => {
                        let left = self.arrange().more_x.unwrap_or(0.0);
                        self.tile_clicked(panel::Kind::More, left);
                    }
                    _ => {}
                }
            }
        }
        self.pressed = Hit::None;
    }

    fn end_drag(&mut self) {
        let Some(d) = self.drag.take() else { return };
        let now = self.placed.bar_w;
        if (now - d.old_shown).abs() > 1.0 {
            self.ask = Some(Ask { old: d.old, old_shown: d.old_shown, seconds_left: ASK_SECONDS });
            unsafe {
                SetTimer(self.hwnd, TIMER_ASK, 1000, None);
            }
            let (at, s) = (self.ask_places(), self.scale());
            self.log(&format!(
                "asking: keep width {:.0}? (was {:.0}). Yes is at {:.0} to {:.0}, No at {:.0} to {:.0}",
                now, d.old_shown, at.yes.0 * s, (at.yes.0 + at.yes.1) * s, at.no.0 * s, (at.no.0 + at.no.1) * s
            ));
        } else {
            self.live_w = None;
            self.log("drag ended where it began");
            self.place();
        }
        self.paint();
    }

    /// Ends the question. Anything but Yes puts the old size back.
    fn answer(&mut self, keep: bool, how: &str) {
        if self.ask.take().is_none() {
            return;
        }
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_ASK);
        }
        let tried = self.live_w.take();
        if keep {
            *self.settings.length(self.placed.edge.upright()) = tried;
            let saved = self.save_settings();
            self.log(&format!("{how}: width {:.0} kept{}", tried.unwrap_or(self.placed.bar_w), if saved { " and saved" } else { ", but it could not be saved to the settings file" }));
        } else {
            self.log(&format!("{how}: back to the size before"));
        }
        self.hover = Hit::None;
        self.place();
        self.paint();
    }

    fn ask_tick(&mut self) {
        let Some(a) = &mut self.ask else { return };
        a.seconds_left = a.seconds_left.saturating_sub(1);
        if a.seconds_left == 0 {
            self.answer(false, "no answer in 10 seconds");
        } else {
            self.paint();
        }
    }

    fn open_settings(&mut self) {
        self.turn(false); // the settings show their effect on the bar
        self.place();
        if !self.shown {
            return; // no taskbar to open above, for example under a full-screen program
        }
        self.starts_with_windows = settings::starts_with_windows();
        self.open_panel(panel::Kind::Settings, self.placed.start());
    }

    /// A click on a tile opens its panel; a second click on the same tile closes it.
    fn tile_clicked(&mut self, kind: panel::Kind, left: f32) {
        // Pressing the mouse on the bar takes the keyboard from an open panel, which closes it
        // before the click is complete. That click was the "close" click: it must not open the
        // same panel again when the button is let go.
        let closed_by_this_press = self.just_closed.map(|(closed, when)| closed == kind && self.pressed_at.saturating_duration_since(when) < Duration::from_millis(300)).unwrap_or(false);
        if closed_by_this_press {
            self.just_closed = None;
        } else if self.panel.as_ref().map(|p| p.kind) == Some(kind) {
            self.close_panel("its tile was clicked again");
        } else {
            let anchor = self.placed.start() + (left * self.scale()).round() as i32;
            self.open_panel(kind, anchor);
        }
    }

    fn open_panel(&mut self, kind: panel::Kind, anchor: i32) {
        self.close_panel("another panel is opening");
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return };
            // No frame, not in Alt+Tab, see-through outside its rounded corners. Unlike the bar it
            // may take the keyboard: that is how it learns of a click elsewhere, and how Escape reaches it.
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PANEL_CLASS,
                w!("Monitor Panel details"),
                WS_POPUP,
                0, 0, 1, 1,
                None,
                None,
                HINSTANCE::from(module),
                None,
            ) else {
                return;
            };
            let Ok(mut painter) = draw::Painter::new() else {
                let _ = DestroyWindow(hwnd);
                return;
            };
            painter.theme = self.themes.1;
            let tile = match kind {
                panel::Kind::Tile(t) => Some(t),
                panel::Kind::More | panel::Kind::Settings | panel::Kind::About => None,
            };
            self.panel = Some(Panel {
                hwnd,
                kind,
                painter,
                detail: detail::Detail::open(tile),
                anchor,
                hover: panel::Hover::default(),
                places: panel::Places::default(),
                tracking: false,
                active: false,
                front_before: GetForegroundWindow(),
                away_since: None,
            });
            SetTimer(self.hwnd, TIMER_READ, READ_LIVE_MS, None); // the graph moves once a second
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self as *mut App as isize);
            let at = self.paint_panel();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let took = SetForegroundWindow(hwnd).as_bool();
            self.log(&format!(
                "panel opened: {kind:?} at {},{} size {}x{}; took the keyboard: {took}",
                at.0, at.1, at.2, at.3
            ));
        }
        self.paint();
    }

    fn close_panel(&mut self, why: &str) {
        let Some(p) = self.panel.take() else { return };
        self.just_closed = Some((p.kind, Instant::now()));
        unsafe {
            let _ = DestroyWindow(p.hwnd);
            SetTimer(self.hwnd, TIMER_READ, READ_IDLE_MS, None); // back to the slow pace
            SetTimer(self.hwnd, TIMER_TRIM, 8000, None);
        }
        drop(p); // unloads what only the panel needed
        self.log(&format!("panel closed: {why}"));
        self.paint();
    }

    /// A panel gained or lost the keyboard. Losing it means the user clicked elsewhere.
    fn panel_focus(&mut self, window: isize, gained: bool) {
        let Some(p) = &mut self.panel else { return };
        if p.hwnd.0 as isize != window {
            return; // news from a panel that is already closed
        }
        if gained {
            // Being this program's active window is not enough. Only when Windows has really put
            // the panel in front will it be told of a click elsewhere.
            p.active = unsafe { GetForegroundWindow() } == p.hwnd;
        } else if p.active {
            self.close_panel("clicked elsewhere");
        }
    }

    /// Draws the open panel and puts it beside its tile. Returns its place and size on screen.
    fn paint_panel(&mut self) -> (i32, i32, i32, i32) {
        if self.panel.is_none() || !self.shown {
            return (0, 0, 0, 0);
        }
        let (s, placed) = (self.scale(), self.placed);
        let hidden: Vec<Tile> = self.arrange().hidden.iter().map(|&i| self.sources.tiles[i].tile).collect();
        if hidden.is_empty() && self.panel.as_ref().map(|p| p.kind) == Some(panel::Kind::More) {
            self.close_panel("nothing is hidden any more");
            return (0, 0, 0, 0);
        }
        let Some(p) = self.panel.as_mut() else { return (0, 0, 0, 0) };
        let parts = panel::build(p.kind, &self.sources, &p.detail, &hidden, &panel::Choices { upright: placed.edge.upright(), settings: &self.settings, starts_with_windows: self.starts_with_windows });
        let (wide, tall) = (panel::width(p.kind), panel::height(&parts));
        p.places = panel::places(&parts, wide);
        let (w, h) = ((wide * s).round() as i32, (tall * s).round() as i32);
        let (x, y) = taskbar::panel_place(placed.edge, &placed.taskbar, &placed.screen, p.anchor, (w, h), s);
        let (hover, hwnd) = (p.hover, p.hwnd);
        let result = p.painter.resize(w, h, s).and_then(|_| p.painter.present(hwnd, x, y, |canvas, w, h| panel::draw(canvas, &parts, w, h, s, &hover)));
        if let Err(e) = result {
            self.log(&format!("drawing the panel failed: {e}"));
        }
        (x, y, w, h)
    }

    /// The mouse moved over the panel: light up what is under it.
    fn panel_mouse(&mut self, x: i32, y: i32) {
        let s = self.scale();
        let Some(p) = &mut self.panel else { return };
        if !p.tracking {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: p.hwnd,
                dwHoverTime: 0,
            };
            p.tracking = unsafe { TrackMouseEvent(&mut t).is_ok() };
        }
        let (x, y) = (x as f32 / s, y as f32 / s);
        let over = panel::Hover {
            age: p.places.graph.and_then(|g| panel::age_at(g, x, y)),
            choice: p.places.choices.iter().position(|&(top, tall, _)| y >= top && y < top + tall),
            button: p.places.buttons.iter().find(|b| x >= b.0 && x < b.0 + b.2 && y >= b.1 && y < b.1 + b.3).map(|b| b.4),
        };
        if over != p.hover {
            p.hover = over;
            self.paint_panel();
        }
    }

    fn panel_mouse_left(&mut self) {
        let Some(p) = &mut self.panel else { return };
        p.tracking = false;
        if p.hover != panel::Hover::default() {
            p.hover = panel::Hover::default();
            self.paint_panel();
        }
    }

    /// A click in the panel closes it, except on a row of the "more" list, which opens that tile's panel.
    /// In the settings a click only works the buttons, so a near miss does not close them.
    fn panel_clicked(&mut self, x: i32, y: i32) {
        let (x, y) = (x as f32 / self.scale(), y as f32 / self.scale());
        let Some(p) = &self.panel else { return };
        if matches!(p.kind, panel::Kind::Settings | panel::Kind::About) {
            if let Some(b) = p.places.buttons.iter().find(|b| x >= b.0 && x < b.0 + b.2 && y >= b.1 && y < b.1 + b.3) {
                let action = b.4;
                self.change(action);
            }
            return;
        }
        let row = p.places.choices.iter().find(|&&(top, tall, _)| y >= top && y < top + tall);
        match row {
            Some(&(_, _, tile)) => {
                let anchor = p.anchor;
                self.open_panel(panel::Kind::Tile(tile), anchor);
            }
            None => self.close_panel("the panel was clicked"),
        }
    }

    /// Closes the panel when the mouse has been away from it and from its tile for 30 seconds.
    /// Coming back onto either starts the 30 seconds afresh.
    fn panel_away_check(&mut self) {
        let Some(kind) = self.panel.as_ref().map(|p| p.kind) else { return };
        if kind == panel::Kind::About {
            return; // it is there to be read, however long that takes
        }
        let (lay, s, placed) = (self.arrange(), self.scale(), self.placed);
        // The tile the panel belongs to; for a tile that is hidden, the "more" mark.
        let tile = match kind {
            panel::Kind::Tile(t) => lay.shown.iter().find(|shown| self.sources.tiles[shown.0].tile == t).map(|shown| (shown.1, shown.2)),
            panel::Kind::More | panel::Kind::Settings | panel::Kind::About => None,
        }
        .or(lay.more_x.map(|x| (x, layout::MORE_W)));
        let Some(p) = &mut self.panel else { return };
        let (mut at, mut window) = (POINT::default(), RECT::default());
        unsafe {
            let _ = GetCursorPos(&mut at);
            let _ = GetWindowRect(p.hwnd, &mut window);
        }
        let inside = |r: RECT| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom;
        let on_tile = tile
            .map(|(left, wide)| {
                let (from, long) = (placed.start() + (left * s) as i32, (wide * s) as i32);
                inside(if placed.edge.upright() {
                    RECT { left: placed.x, top: from, right: placed.x + placed.w, bottom: from + long }
                } else {
                    RECT { left: from, top: placed.y, right: from + long, bottom: placed.y + placed.h }
                })
            })
            .unwrap_or(false);
        if inside(window) || on_tile {
            p.away_since = None;
        } else if p.away_since.get_or_insert_with(Instant::now).elapsed().as_secs() >= PANEL_AWAY_SECONDS {
            self.close_panel("the mouse was away for 30 seconds");
        }
    }

    /// Another window came to the front: the one moment the bar's place, a full-screen program
    /// or the taskbar's icons are likely to have changed. Look now, and once more when the
    /// taskbar has finished moving its icons.
    fn front_changed(&mut self) {
        if self.off {
            return;
        }
        self.place();
        wake_reader();
        unsafe {
            SetTimer(self.hwnd, TIMER_SETTLE, 700, None);
        }
    }

    /// Windows' colours may have changed (light or dark, the accent colour): match them.
    fn colours_changed(&mut self) {
        let now = theme::current();
        if now != self.themes {
            self.themes = now;
            self.painter.theme = now.0;
            if let Some(p) = &mut self.panel {
                p.painter.theme = now.1;
            }
            self.log(&format!("colours changed: bar text {}, panels {}", if now.0.light { "dark" } else { "light" }, if now.1.light { "light" } else { "dark" }));
            self.paint();
            self.paint_panel();
        }
    }

    /// Gives memory the program no longer touches back to Windows. What it needs comes back
    /// by itself as it is used; what was only needed to start up, or by a closed panel, does not.
    fn trim(&mut self) {
        if self.panel.is_none() && self.drag.is_none() {
            unsafe {
                let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            }
        }
    }

    /// Shows what the program is and its license. With the bar off there is no panel to show
    /// it in, so the license opens as a text file instead.
    fn open_about(&mut self) {
        if self.off || !self.shown {
            self.open_license();
        } else {
            self.open_panel(panel::Kind::About, self.placed.start());
        }
    }

    /// Opens the license in the user's own text program, where it can be saved or printed.
    fn open_license(&mut self) {
        let file = exe_dir().join("LICENSE.txt");
        if std::fs::read_to_string(&file).ok().as_deref() != Some(panel::LICENSE) {
            let _ = std::fs::write(&file, panel::LICENSE);
        }
        let path: Vec<u16> = file.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let opened = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
        self.log(&format!("license opened as a text file: {}", opened.0 as usize > 32));
    }

    fn save_settings(&mut self) -> bool {
        let saved = std::fs::write(settings_file(), self.settings.text()).is_ok();
        if !saved {
            self.log("the settings could not be saved");
        }
        saved
    }

    /// Carries out a click in the settings. Every change shows and is saved at once.
    fn change(&mut self, action: panel::Action) {
        use panel::Action::*;
        let usable = self.sources.usable();
        let changed = match action {
            Show(t) => self.settings.toggle(t, &usable),
            Left(t) => self.settings.shift(t, false, &usable),
            Right(t) => self.settings.shift(t, true, &usable),
            Longer(t) => self.settings.rank(t, false, &usable),
            Shorter(t) => self.settings.rank(t, true, &usable),
            StartWithWindows => {
                let done = settings::start_with_windows(!self.starts_with_windows);
                self.starts_with_windows = settings::starts_with_windows();
                self.log(&format!("start with Windows: {} (worked: {done})", self.starts_with_windows));
                self.paint_panel();
                return;
            }
            OpenLicense => return self.open_license(),
            Done => return self.close_panel("Done was clicked"),
        };
        if changed {
            self.follow_settings();
            self.save_settings();
            let text = self.settings.text().replace('\n', " ");
            self.log(&format!("settings: {text}"));
            self.hover = Hit::None;
            self.place();
            self.paint();
            self.paint_panel();
        }
    }

    /// Puts the tiles as chosen, and lets the background checks rest when their tile is off.
    fn follow_settings(&mut self) {
        self.sources.follow(&self.settings);
        for (tile, want, reader) in [(Tile::Disk, &WANT_HEALTH, &HEALTH_READER), (Tile::Protection, &WANT_PROTECTION, &PROTECTION_READER)] {
            let on = self.sources.shows(tile);
            if want.swap(on, Ordering::Relaxed) != on && on {
                if let Some(reader) = reader.get() {
                    reader.unpark();
                }
            }
        }
    }

    /// The menu, opened by a right-click on the bar or a click on the tray icon.
    fn menu(&mut self) {
        self.starts_with_windows = settings::starts_with_windows();
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, w!("Settings"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_POWER, if self.off { w!("Turn the bar on") } else { w!("Turn the bar off") });
            if self.settings.length(self.placed.edge.upright()).is_some() && !self.off {
                let _ = AppendMenuW(menu, MF_STRING, MENU_FULL, w!("Back to full size"));
            }
            let _ = AppendMenuW(menu, if self.starts_with_windows { MF_STRING | MF_CHECKED } else { MF_STRING }, MENU_STARTUP, w!("Start with Windows"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_ABOUT, w!("Information and agreement"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_RESTART, w!("Restart"));
            let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, w!("Close Monitor Panel"));
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            let _ = SetForegroundWindow(self.hwnd); // so the menu closes on a click elsewhere
            let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, at.x, at.y, 0, self.hwnd, None);
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0)); // Windows asks for this after a tray menu
            let _ = DestroyMenu(menu);
            self.command(chosen.0 as usize);
        }
    }

    fn command(&mut self, chosen: usize) {
        match chosen {
            MENU_SETTINGS => self.open_settings(),
            MENU_ABOUT => self.open_about(),
            MENU_POWER => self.turn(!self.off),
            MENU_STARTUP => self.change(panel::Action::StartWithWindows),
            MENU_FULL => {
                self.answer(false, "full size chosen");
                *self.settings.length(self.placed.edge.upright()) = None;
                self.save_settings();
                self.log("back to full size, from the menu");
                self.place();
            }
            MENU_RESTART => {
                let again = std::env::current_exe().and_then(|exe| {
                    let args = std::env::args().skip(1).filter(|a| a != "--restarted");
                    std::process::Command::new(exe).args(args).arg("--restarted").spawn()
                });
                match again {
                    Ok(_) => self.quit("restarting"),
                    Err(e) => self.log(&format!("could not restart: {e}")),
                }
            }
            MENU_EXIT => self.quit("closed from the menu"),
            _ => {}
        }
    }

    fn quit(&mut self, why: &str) {
        self.close_panel("the bar is closing");
        self.log(why);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    /// Turns the bar off or on. While it is off nothing is read at all; only the tray icon stays.
    fn turn(&mut self, off: bool) {
        if off == self.off {
            return;
        }
        self.off = off;
        WANT_BAR.store(!off, Ordering::Relaxed);
        unsafe {
            if off {
                self.place(); // hides the bar and closes its panel
                for timer in [TIMER_READ, TIMER_PLACE, TIMER_SETTLE] {
                    let _ = KillTimer(self.hwnd, timer);
                }
                WANT_HEALTH.store(false, Ordering::Relaxed);
                WANT_PROTECTION.store(false, Ordering::Relaxed);
                SetTimer(self.hwnd, TIMER_TRIM, 3000, None);
            } else {
                SetTimer(self.hwnd, TIMER_READ, READ_IDLE_MS, None);
                SetTimer(self.hwnd, TIMER_PLACE, PLACE_MS, None);
                self.follow_settings(); // wakes the checks whose tiles show
                wake_reader();
                self.sources.sample();
                self.place();
            }
        }
        self.tray(false);
    }

    /// Puts the icon in the tray, or updates its words when it is already there.
    fn tray(&mut self, afresh: bool) {
        if afresh {
            self.in_tray = false;
        }
        let mut icon = self.tray_data();
        icon.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        icon.uCallbackMessage = WM_TRAY;
        icon.hIcon = self.icon;
        let words = if self.off { "Monitor Panel (bar is off)" } else { "Monitor Panel" };
        for (to, from) in icon.szTip.iter_mut().zip(words.encode_utf16()) {
            *to = from;
        }
        let done = unsafe { Shell_NotifyIconW(if self.in_tray { NIM_MODIFY } else { NIM_ADD }, &icon).as_bool() };
        if !self.in_tray && done {
            self.log("tray icon added");
        }
        self.in_tray = done;
    }

    fn tray_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() }
    }
}

fn point(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *app;
    match msg {
        WM_TIMER if wp.0 == TIMER_READ => app.read(),
        WM_TIMER if wp.0 == TIMER_PLACE => app.place(),
        WM_TIMER if wp.0 == TIMER_ASK => app.ask_tick(),
        WM_TIMER if wp.0 == TIMER_SETTLE => {
            let _ = KillTimer(hwnd, TIMER_SETTLE);
            app.place();
            wake_reader();
        }
        WM_TIMER if wp.0 == TIMER_TRIM => {
            let _ = KillTimer(hwnd, TIMER_TRIM);
            app.trim();
        }
        WM_FRONT => app.front_changed(),
        WM_HEALTH => {
            if let Some(found) = HEALTH.lock().unwrap().take() {
                app.sources.set_health(found);
                app.place();
                app.paint();
                app.paint_panel();
            }
        }
        // A disk was added or removed: read the health again.
        WM_DEVICECHANGE => {
            if let Some(reader) = HEALTH_READER.get() {
                reader.unpark();
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_PROTECTION => {
            if let Some(checks) = PROTECTION.lock().unwrap().take() {
                app.sources.set_protection(checks);
                app.place(); // a warning can change which tiles fit
                app.paint();
                app.paint_panel();
            }
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_ACCENT_CHANGED => {
            app.colours_changed();
            app.place();
        }
        WM_SPOT | WM_DISPLAYCHANGE | WM_DPICHANGED => app.place(),
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            app.mouse_moved(x, y);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(lp);
            app.mouse_down(x, y);
        }
        WM_LBUTTONUP => {
            let (x, y) = point(lp);
            app.mouse_up(x, y);
        }
        // Something else took the mouse in the middle of a drag: treat it as letting go.
        // (Windows also sends this when the bar takes the mouse itself; that is not a loss.)
        WM_CAPTURECHANGED => {
            if lp.0 != hwnd.0 as isize {
                app.end_drag();
            }
        }
        WM_MOUSELEAVE => {
            app.tracking = false;
            if app.hover != Hit::None && app.drag.is_none() {
                app.hover = Hit::None;
                app.paint();
            }
        }
        WM_SETCURSOR => {
            // A two-way arrow over the divider, to show it can be dragged.
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            if app.drag.is_some() || app.hit(at.x - app.placed.x, at.y - app.placed.y) == Hit::Divider {
                SetCursor(LoadCursorW(None, if app.placed.edge.upright() { IDC_SIZENS } else { IDC_SIZEWE }).unwrap_or_default());
                return LRESULT(1);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_PANEL_FOCUS => app.panel_focus(lp.0, wp.0 != 0),
        WM_OPEN_SETTINGS => app.open_settings(),
        WM_RBUTTONUP => app.menu(),
        WM_TRAY if matches!(lp.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) => app.menu(),
        WM_COMMAND => app.command(wp.0),
        WM_TURN_ON => app.turn(false),
        m if m == app.taskbar_created => app.tray(true),
        WM_CLOSE => app.quit("asked to close"),
        WM_DESTROY => {
            let _ = Shell_NotifyIconW(NIM_DELETE, &app.tray_data());
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// Windows calls this when another window comes to the front. It only passes the news on.
unsafe extern "system" fn front_window_changed(_: HWINEVENTHOOK, _event: u32, _window: HWND, _object: i32, _child: i32, _thread: u32, _time: u32) {
    let _ = PostMessageW(HWND(MAIN.load(Ordering::Relaxed) as *mut _), WM_FRONT, WPARAM(0), LPARAM(0));
}

/// The panel's window. Gaining and losing the keyboard can arrive in the middle of the bar's
/// own work, so that news is only passed on as a message and handled afterwards.
unsafe extern "system" fn panel_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_ACTIVATE {
        let gained = (wp.0 & 0xFFFF) != 0;
        let _ = PostMessageW(HWND(MAIN.load(Ordering::Relaxed) as *mut _), WM_PANEL_FOCUS, WPARAM(gained as usize), LPARAM(hwnd.0 as isize));
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *app;
    // Only the panel that is open now is listened to.
    if app.panel.as_ref().map(|p| p.hwnd) != Some(hwnd) {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_KEYDOWN if wp.0 == KEY_ESCAPE => app.close_panel("Escape was pressed"),
        WM_MOUSEMOVE => {
            let (x, y) = point(lp);
            app.panel_mouse(x, y);
        }
        WM_MOUSELEAVE => app.panel_mouse_left(),
        WM_LBUTTONUP => {
            let (x, y) = point(lp);
            app.panel_clicked(x, y);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

/// Reads the taskbar on its own thread, so a slow answer from Windows never freezes the bar.
fn start_taskbar_reader(window: isize) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let _ = READER.set(std::thread::current());
        let scanner = loop {
            match Scanner::new() {
                Ok(s) => break s,
                Err(_) => std::thread::sleep(Duration::from_secs(2)),
            }
        };
        let mut last: Option<Option<Spot>> = None;
        let mut full: Option<Spot> = None; // the last reading of the whole taskbar
        let mut quick_ok = false; // the quick reading agreed with the full one
        let mut round = 0u32;
        loop {
            rest_while_off(&WANT_BAR);
            // A full reading every half minute or so; in between, only the Start button is read,
            // which costs Explorer far less and still follows the icons as they spread.
            let quick = if quick_ok && round % 10 != 0 { full.as_ref().and_then(|f| scanner.quick_spot(f)) } else { None };
            let now = match taskbar::pretend().or(quick) {
                Some(q) => Some(q),
                None => {
                    full = scanner.spot();
                    quick_ok = match &full {
                        Some(f) => scanner.quick_spot(f) == full,
                        None => false,
                    };
                    full
                }
            };
            round = round.wrapping_add(1);
            if last != Some(now) {
                *SPOT.lock().unwrap() = now;
                last = Some(now);
                unsafe {
                    let _ = PostMessageW(HWND(window as *mut _), WM_SPOT, WPARAM(0), LPARAM(0));
                }
            }
            // Wait three seconds, or less: the bar wakes this thread the moment a window comes
            // to the front, which is when the taskbar's icons are likely to have moved.
            std::thread::park_timeout(Duration::from_millis(3000));
        }
    });
}

/// The colour for a drive in trouble; None when it is well or could not be read.
fn trouble_colour(state: protect::State) -> Option<draw::Color> {
    match state {
        protect::State::Warn => Some(draw::WARN),
        protect::State::Bad => Some(draw::BAD),
        _ => None,
    }
}

fn read_health(before: &mut Vec<health::Disk>) -> Vec<health::Verdict> {
    let drives: Vec<(char, u64)> = readings::fixed_drives().iter().map(|d| (d.letter, d.total)).collect();
    health::read(&drives, before, &exe_dir().join("monitor-panel.health"))
}

/// Reads disk health on its own thread once an hour, because a failing disk can take long to answer.
fn start_health_reader(window: isize) {
    std::thread::spawn(move || {
        let _ = HEALTH_READER.set(std::thread::current());
        let mut before = Vec::new();
        loop {
            rest_while_off(&WANT_HEALTH);
            let found = read_health(&mut before);
            *HEALTH.lock().unwrap() = Some(found);
            unsafe {
                let _ = PostMessageW(HWND(window as *mut _), WM_HEALTH, WPARAM(0), LPARAM(0));
            }
            std::thread::park_timeout(Duration::from_secs(3600));
            // Plugging in a disk sends several notices at once: let them settle into one reading.
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

/// Runs the protection checks on their own thread: about once a minute, and every
/// 15 seconds while something is wrong, so a fix shows soon.
fn start_protection_reader(window: isize) {
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let _ = PROTECTION_READER.set(std::thread::current());
        loop {
            rest_while_off(&WANT_PROTECTION);
            let checks = protect::read();
            let troubled = protect::verdict(&checks).0 >= protect::State::Warn;
            *PROTECTION.lock().unwrap() = Some(checks);
            unsafe {
                let _ = PostMessageW(HWND(window as *mut _), WM_PROTECTION, WPARAM(0), LPARAM(0));
            }
            std::thread::park_timeout(Duration::from_secs(if troubled { 15 } else { 60 }));
        }
    });
}

/// Writes what is on the taskbar to taskbar-layout.txt, for working out the placing rule.
/// Names of open programs are left out: only kinds, ids and places are written.
fn write_layout() {
    let mut out = String::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    match (Scanner::new(), Scanner::taskbar_window()) {
        (Ok(scanner), Some(hwnd)) => {
            let mut bar = RECT::default();
            unsafe {
                let _ = GetWindowRect(hwnd, &mut bar);
            }
            let _ = writeln!(out, "taskbar {},{} to {},{}", bar.left, bar.top, bar.right, bar.bottom);
            match scanner.items(hwnd) {
                Ok(items) => {
                    for i in &items {
                        let id: String = i.id.chars().take(48).collect();
                        let _ = writeln!(
                            out,
                            "type {} left {:5} right {:5} top {:5} bottom {:5}  class [{}] id [{}]",
                            i.control_type, i.rect.left, i.rect.right, i.rect.top, i.rect.bottom, i.class, id
                        );
                    }
                    let spot = taskbar::free_part(bar, true, &items);
                    let _ = writeln!(out, "free part: {} to {}", spot.free_start, spot.free_end);
                }
                Err(e) => {
                    let _ = writeln!(out, "could not read the taskbar items: {e}");
                }
            }
        }
        (Err(e), _) => {
            let _ = writeln!(out, "could not start UI Automation: {e}");
        }
        (_, None) => {
            let _ = writeln!(out, "no taskbar window found");
        }
    }
    let _ = std::fs::write(exe_dir().join("taskbar-layout.txt"), out);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|a| a == name);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if has("--layout") {
            write_layout();
            return;
        }
        if has("--readings") {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut sources = Sources::new();
            std::thread::sleep(Duration::from_millis(1100)); // rates need two readings a moment apart
            sources.sample();
            sources.set_protection(protect::read());
            sources.set_health(read_health(&mut Vec::new()));
            let _ = std::fs::write(exe_dir().join("readings.txt"), sources.report());
            return;
        }
        if has("--settings") {
            if let Ok(running) = FindWindowW(CLASS, PCWSTR::null()) {
                let _ = PostMessageW(running, WM_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
            }
            return;
        }
        if has("--exit") {
            if let Ok(running) = FindWindowW(CLASS, PCWSTR::null()) {
                let _ = PostMessageW(running, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return;
        }
        // Only one bar at a time.
        // After "Restart" the new one waits up to 10 seconds for the old one to be gone.
        let mut tries = if has("--restarted") { 100 } else { 0 };
        let _only_one = loop {
            // A pretend taskbar (development builds only) may run beside the real bar.
            let name = if taskbar::pretend().is_some() { w!("MonitorPanel.Pretend") } else { w!("MonitorPanel.OnlyOne") };
            let mine = CreateMutexW(None, true, name);
            if GetLastError() != ERROR_ALREADY_EXISTS {
                break mine;
            }
            if let Ok(theirs) = mine {
                let _ = CloseHandle(theirs);
            }
            if tries == 0 {
                // Opened while it is already running: turn that bar on, in case it was turned off.
                if let Ok(running) = FindWindowW(CLASS, PCWSTR::null()) {
                    let _ = PostMessageW(running, WM_TURN_ON, WPARAM(0), LPARAM(0));
                }
                return;
            }
            tries -= 1;
            std::thread::sleep(Duration::from_millis(100));
        };

        let Ok(module) = GetModuleHandleW(None) else { return };
        let instance = HINSTANCE::from(module);
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return;
        }
        let panel_class = WNDCLASSW { lpfnWndProc: Some(panel_proc), lpszClassName: PANEL_CLASS, ..class };
        if RegisterClassW(&panel_class) == 0 {
            return;
        }
        // No frame, never takes the keyboard, not in Alt+Tab, see-through where nothing is drawn.
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            CLASS,
            w!("Monitor Panel"),
            WS_POPUP,
            0, 0, 1, 1,
            None,
            None,
            instance,
            None,
        ) else {
            return;
        };
        MAIN.store(hwnd.0 as isize, Ordering::Relaxed);
        let Ok(mut painter) = draw::Painter::new() else { return };
        let themes = theme::current();
        painter.theme = themes.0;
        let log = has("--log").then(|| std::fs::File::create(exe_dir().join("monitor-panel.log")).ok()).flatten();
        let side = GetSystemMetrics(SM_CXSMICON);
        let icon = LoadImageW(instance, PCWSTR(1 as *const u16), IMAGE_ICON, side, side, LR_DEFAULTCOLOR).map(|h| HICON(h.0)).unwrap_or_default();
        let settings = load_settings();
        let saved_w = settings.width;
        let app = Box::into_raw(Box::new(App {
            hwnd,
            painter,
            sources: Sources::new(),
            placed: Placement::default(),
            shown: false,
            hidden_why: "",
            hover: Hit::None,
            pressed: Hit::None,
            tracking: false,
            drag: None,
            ask: None,
            settings,
            starts_with_windows: false,
            off: false,
            icon,
            in_tray: false,
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            live_w: None,
            log,
            started: Instant::now(),
            raises: 0,
            panel: None,
            just_closed: None,
            pressed_at: Instant::now(),
            themes,
        }));
        (*app).follow_settings();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        (*app).log(&match saved_w {
            Some(w) => format!("started; saved width {w:.0}"),
            None => "started; full size".to_string(),
        });
        (*app).tray(true);
        start_taskbar_reader(hwnd.0 as isize);
        start_protection_reader(hwnd.0 as isize);
        start_health_reader(hwnd.0 as isize);
        SetTimer(hwnd, TIMER_READ, READ_IDLE_MS, None);
        SetTimer(hwnd, TIMER_PLACE, PLACE_MS, None);
        SetTimer(hwnd, TIMER_TRIM, 20_000, None);
        // Be told when another window comes to the front, instead of checking on a clock.
        // This is the notice screen readers use; it carries no key presses or mouse moves.
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(front_window_changed), 0, 0, WINEVENT_OUTOFCONTEXT);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(Box::from_raw(app));
    }
}

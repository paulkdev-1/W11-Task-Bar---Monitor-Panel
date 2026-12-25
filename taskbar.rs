//! Finds the Windows taskbar and the empty spot on it.
//!
//! Windows 11 draws the taskbar's buttons inside one window, so their places
//! cannot be read from child windows. They are read through UI Automation,
//! the same interface screen readers use. Nothing on the taskbar is changed.

use windows::core::{w, Result, PCWSTR, VARIANT};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition,
    TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId,
    UIA_ButtonControlTypeId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect, IsWindowVisible};

/// One thing found on the taskbar.
#[derive(Clone, Debug)]
pub struct Item {
    pub rect: RECT,
    pub control_type: i32,
    pub class: String,
    pub id: String,
}

impl Item {
    pub fn is_button(&self) -> bool {
        self.control_type == UIA_ButtonControlTypeId.0
    }
}

/// The side of the screen the taskbar is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Edge {
    #[default]
    Bottom,
    Top,
    Left,
    Right,
}

impl Edge {
    pub fn of(taskbar: &RECT, screen: &RECT) -> Self {
        // Twice the middle, so nothing is lost to rounding.
        if is_upright(taskbar) {
            if taskbar.left + taskbar.right < screen.left + screen.right { Edge::Left } else { Edge::Right }
        } else if taskbar.top + taskbar.bottom < screen.top + screen.bottom {
            Edge::Top
        } else {
            Edge::Bottom
        }
    }

    /// The taskbar runs up and down, so the tiles are stacked.
    pub fn upright(self) -> bool {
        matches!(self, Edge::Left | Edge::Right)
    }
}

pub fn is_upright(taskbar: &RECT) -> bool {
    taskbar.bottom - taskbar.top > taskbar.right - taskbar.left
}

/// How many pixels of the taskbar's thickness are on the screen. An auto-hidden one leaves only a thin edge.
pub fn thickness_showing(taskbar: &RECT, screen: &RECT) -> i32 {
    if is_upright(taskbar) {
        taskbar.right.min(screen.right) - taskbar.left.max(screen.left)
    } else {
        taskbar.bottom.min(screen.bottom) - taskbar.top.max(screen.top)
    }
}

/// Where a panel of the given size goes: beside the taskbar, level with its tile, never off the screen
/// and never over the taskbar. `anchor` is where the tile starts, along the taskbar.
pub fn panel_place(edge: Edge, taskbar: &RECT, screen: &RECT, anchor: i32, (w, h): (i32, i32), scale: f32) -> (i32, i32) {
    let margin = (8.0 * scale).round() as i32;
    let gap = (10.0 * scale).round() as i32;
    let x_level = anchor.min(screen.right - w - margin).max(screen.left + margin);
    let y_level = anchor.min(screen.bottom - h - margin).max(screen.top + margin);
    match edge {
        Edge::Bottom => (x_level, (taskbar.top - h - gap).max(screen.top)),
        Edge::Top => (x_level, taskbar.bottom + gap),
        Edge::Left => (taskbar.right + gap, y_level),
        Edge::Right => (taskbar.left - w - gap, y_level),
    }
}

/// Where the taskbar is and which part of it is free, in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub taskbar: RECT,
    pub visible: bool,
    /// Where the free part starts: its left edge, or its top on an upright taskbar.
    pub free_start: i32,
    /// Where the free part ends: at the first taskbar button.
    pub free_end: i32,
}

pub struct Scanner {
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    everything: IUIAutomationCondition,
    start_button: IUIAutomationCondition,
}

impl Scanner {
    /// COM must already be started on the calling thread.
    pub fn new() -> Result<Self> {
        unsafe {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            // One request fetches all four facts for every item in a single call to Explorer.
            let cache = uia.CreateCacheRequest()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            cache.AddProperty(UIA_ControlTypePropertyId)?;
            cache.AddProperty(UIA_ClassNamePropertyId)?;
            cache.AddProperty(UIA_AutomationIdPropertyId)?;
            let everything = uia.CreateTrueCondition()?;
            let start_button = uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from("StartButton"))?;
            Ok(Self { uia, cache, everything, start_button })
        }
    }

    /// The main taskbar window, if there is one.
    pub fn taskbar_window() -> Option<HWND> {
        unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok().filter(|h| !h.is_invalid()) }
    }

    /// Everything on the taskbar that has a place on screen.
    pub fn items(&self, taskbar: HWND) -> Result<Vec<Item>> {
        unsafe {
            let root = self.uia.ElementFromHandle(taskbar)?;
            let found = root.FindAllBuildCache(TreeScope_Descendants, &self.everything, &self.cache)?;
            let count = found.Length()?;
            let mut items = Vec::with_capacity(count as usize);
            for i in 0..count {
                let element = found.GetElement(i)?;
                let rect = element.CachedBoundingRectangle()?;
                if rect.right <= rect.left || rect.bottom <= rect.top {
                    continue;
                }
                items.push(Item {
                    rect,
                    control_type: element.CachedControlType()?.0,
                    class: element.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                    id: element.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                });
            }
            Ok(items)
        }
    }

    /// Only the Start button. Far cheaper than `items`, and enough to follow the icons
    /// as they spread, because Start is the first button of the centred group.
    fn start_button(&self, taskbar: HWND) -> Option<Item> {
        unsafe {
            let root = self.uia.ElementFromHandle(taskbar).ok()?;
            let e = root.FindFirstBuildCache(TreeScope_Descendants, &self.start_button, &self.cache).ok()?;
            let rect = e.CachedBoundingRectangle().ok()?;
            (rect.right > rect.left).then(|| Item {
                rect,
                control_type: UIA_ButtonControlTypeId.0,
                class: String::new(),
                id: "StartButton".into(),
            })
        }
    }

    fn window_state(hwnd: HWND) -> Option<(RECT, bool)> {
        let mut taskbar = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut taskbar).ok()? };
        Some((taskbar, unsafe { IsWindowVisible(hwnd).as_bool() }))
    }

    /// Reads the whole taskbar and works out the free part before the first button.
    pub fn spot(&self) -> Option<Spot> {
        let hwnd = Self::taskbar_window()?;
        let (taskbar, visible) = Self::window_state(hwnd)?;
        let items = self.items(hwnd).ok()?;
        Some(free_part(taskbar, visible, &items))
    }

    /// The quick reading used between full ones. `full` is the last full reading.
    /// Returns None when the quick way cannot be trusted and a full reading is needed.
    pub fn quick_spot(&self, full: &Spot) -> Option<Spot> {
        let hwnd = Self::taskbar_window()?;
        let (taskbar, visible) = Self::window_state(hwnd)?;
        let start = self.start_button(hwnd)?;
        if is_upright(&taskbar) != is_upright(&full.taskbar) {
            return None; // the taskbar was moved to another side: read it all afresh
        }
        // Keep what the full reading found at the very start (the Widgets button, if any).
        let from = |r: &RECT| if is_upright(&taskbar) { r.top } else { r.left };
        let free_start = from(&taskbar) + (full.free_start - from(&full.taskbar));
        Some(Spot { taskbar, visible, free_start, free_end: from(&start.rect).max(free_start) })
    }
}

/// The free part runs from the taskbar's left edge (its top, when it is upright) to the first button.
/// If the Widgets (weather) button sits at the very start, the free part starts after it.
pub fn free_part(taskbar: RECT, visible: bool, items: &[Item]) -> Spot {
    let upright = is_upright(&taskbar);
    // A thing's start and end along the taskbar.
    let along = |r: &RECT| if upright { (r.top, r.bottom) } else { (r.left, r.right) };
    let (first, last) = along(&taskbar);
    let thick = if upright { taskbar.right - taskbar.left } else { taskbar.bottom - taskbar.top }.max(1);
    let mut free_start = first;
    let mut free_end = last;
    for item in items.iter().filter(|i| i.is_button()) {
        let (start, end) = along(&item.rect);
        // Skip anything that is not really on the bar (flyouts report odd places).
        if end <= first || start >= last || end - start > thick * 8 {
            continue;
        }
        if start - first < thick / 2 && item.id == "WidgetsButton" {
            free_start = free_start.max(end);
        } else {
            free_end = free_end.min(start);
        }
    }
    Spot { taskbar, visible, free_start, free_end: free_end.max(free_start) }
}

/// Development builds only: MP_EDGE=left, right, top or bottom pretends the taskbar is on that side,
/// to check the bar without moving the real one. MP_THICK sets its thickness, MP_FREE its free length.
#[cfg(debug_assertions)]
pub fn pretend() -> Option<Spot> {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let number = |name: &str, or: i32| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let edge = std::env::var("MP_EDGE").ok()?;
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let (thick, free_end) = (number("MP_THICK", 48), number("MP_FREE", 400));
    let taskbar = match edge.as_str() {
        "left" => RECT { left: 0, top: 0, right: thick, bottom: h },
        "right" => RECT { left: w - thick, top: 0, right: w, bottom: h },
        "top" => RECT { left: 0, top: 0, right: w, bottom: thick },
        "bottom" => RECT { left: 0, top: h - thick, right: w, bottom: h },
        _ => return None,
    };
    Some(Spot { taskbar, visible: true, free_start: 0, free_end })
}

#[cfg(not(debug_assertions))]
pub fn pretend() -> Option<Spot> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAR: RECT = RECT { left: 0, top: 1032, right: 1920, bottom: 1080 };

    fn button(id: &str, left: i32, right: i32) -> Item {
        Item { rect: RECT { left, top: 1032, right, bottom: 1080 }, control_type: UIA_ButtonControlTypeId.0, class: String::new(), id: id.into() }
    }

    #[test]
    fn centred_icons_leave_the_left_free() {
        // The layout read from a real Windows 11 taskbar on 2026-12-23.
        let items = [button("StartButton", 674, 719), button("TaskViewButton", 719, 763), button("SystemTrayIcon", 1710, 1742)];
        let spot = free_part(BAR, true, &items);
        assert_eq!((spot.free_start, spot.free_end), (0, 674));
    }

    #[test]
    fn more_open_programs_shrink_the_free_part() {
        let items = [button("StartButton", 300, 345), button("Appid: x", 345, 389)];
        assert_eq!(free_part(BAR, true, &items).free_end, 300);
    }

    #[test]
    fn widgets_button_at_the_far_left_is_stepped_over() {
        let items = [button("WidgetsButton", 0, 160), button("StartButton", 674, 719)];
        let spot = free_part(BAR, true, &items);
        assert_eq!((spot.free_start, spot.free_end), (160, 674));
    }

    #[test]
    fn left_aligned_taskbar_has_no_free_part() {
        let items = [button("StartButton", 0, 45), button("TaskViewButton", 45, 89)];
        let spot = free_part(BAR, true, &items);
        assert_eq!(spot.free_end - spot.free_start, 0);
    }

    #[test]
    fn containers_and_things_off_the_bar_are_ignored() {
        let frame = Item { rect: BAR, control_type: 50033, class: "Taskbar.TaskbarFrameAutomationPeer".into(), id: "TaskbarFrame".into() };
        let wide = button("Flyout", 0, 1920);
        let items = [frame, wide, button("StartButton", 674, 719)];
        assert_eq!(free_part(BAR, true, &items).free_end, 674);
    }

    const SCREEN: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    const LEFT_BAR: RECT = RECT { left: 0, top: 0, right: 48, bottom: 1080 };
    const RIGHT_BAR: RECT = RECT { left: 1872, top: 0, right: 1920, bottom: 1080 };
    const TOP_BAR: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 48 };

    fn stacked(id: &str, bar: RECT, top: i32, bottom: i32) -> Item {
        Item { rect: RECT { top, bottom, ..bar }, control_type: UIA_ButtonControlTypeId.0, class: String::new(), id: id.into() }
    }

    #[test]
    fn the_side_is_told_from_the_taskbars_place() {
        assert_eq!([BAR, TOP_BAR, LEFT_BAR, RIGHT_BAR].map(|b| Edge::of(&b, &SCREEN)), [Edge::Bottom, Edge::Top, Edge::Left, Edge::Right]);
        // A second screen to the left has places below zero.
        let screen = RECT { left: -1920, top: 0, right: 0, bottom: 1080 };
        assert_eq!(Edge::of(&RECT { left: -48, top: 0, right: 0, bottom: 1080 }, &screen), Edge::Right);
    }

    #[test]
    fn an_upright_taskbar_is_free_above_its_first_button() {
        for bar in [LEFT_BAR, RIGHT_BAR] {
            let items = [stacked("StartButton", bar, 380, 424), stacked("SystemTrayIcon", bar, 950, 980)];
            let spot = free_part(bar, true, &items);
            assert_eq!((spot.free_start, spot.free_end), (0, 380));
            let items = [stacked("WidgetsButton", bar, 0, 48), stacked("StartButton", bar, 380, 424)];
            assert_eq!(free_part(bar, true, &items).free_start, 48);
            let items = [stacked("StartButton", bar, 0, 44)];
            let spot = free_part(bar, true, &items);
            assert_eq!(spot.free_end - spot.free_start, 0, "icons at the top leave no room");
        }
    }

    #[test]
    fn an_auto_hidden_taskbar_shows_only_a_thin_edge_on_any_side() {
        for bar in [BAR, TOP_BAR, LEFT_BAR, RIGHT_BAR] {
            assert_eq!(thickness_showing(&bar, &SCREEN), 48);
        }
        for bar in [
            RECT { top: 1078, bottom: 1126, ..BAR },
            RECT { top: -46, bottom: 2, ..TOP_BAR },
            RECT { left: -46, right: 2, ..LEFT_BAR },
            RECT { left: 1918, right: 1966, ..RIGHT_BAR },
        ] {
            assert_eq!(thickness_showing(&bar, &SCREEN), 2);
        }
    }

    #[test]
    fn a_panel_never_covers_the_taskbar_or_leaves_the_screen() {
        for bar in [BAR, TOP_BAR, LEFT_BAR, RIGHT_BAR] {
            for anchor in [0, 300, 1070, 1900] {
                let (w, h) = (380, 600);
                let (x, y) = panel_place(Edge::of(&bar, &SCREEN), &bar, &SCREEN, anchor, (w, h), 1.0);
                assert!(x >= 0 && y >= 0 && x + w <= 1920 && y + h <= 1080, "off the screen at {x},{y}");
                assert!(x >= bar.right || x + w <= bar.left || y >= bar.bottom || y + h <= bar.top, "over the taskbar at {x},{y}");
            }
        }
    }
}

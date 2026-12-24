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

/// Where the taskbar is and which part of it is free, in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub taskbar: RECT,
    pub visible: bool,
    /// Left edge of the free part.
    pub free_left: i32,
    /// Right edge of the free part: the left edge of the first taskbar button.
    pub free_right: i32,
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

    /// Reads the whole taskbar and works out the free part at its left.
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
        // Keep what the full reading found at the far left (the Widgets button, if any).
        let free_left = taskbar.left + (full.free_left - full.taskbar.left);
        Some(Spot { taskbar, visible, free_left, free_right: start.rect.left.max(free_left) })
    }
}

/// The free part runs from the taskbar's left edge to the first button.
/// If the Widgets (weather) button sits at the far left, the free part starts after it.
pub fn free_part(taskbar: RECT, visible: bool, items: &[Item]) -> Spot {
    let height = (taskbar.bottom - taskbar.top).max(1);
    let mut free_left = taskbar.left;
    let mut free_right = taskbar.right;
    for item in items.iter().filter(|i| i.is_button()) {
        let r = item.rect;
        // Skip anything that is not really on the bar (flyouts report odd places).
        if r.right <= taskbar.left || r.left >= taskbar.right || r.right - r.left > height * 8 {
            continue;
        }
        let at_far_left = r.left - taskbar.left < height / 2;
        if at_far_left && item.id == "WidgetsButton" {
            free_left = free_left.max(r.right);
        } else {
            free_right = free_right.min(r.left);
        }
    }
    Spot { taskbar, visible, free_left, free_right: free_right.max(free_left) }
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
        assert_eq!((spot.free_left, spot.free_right), (0, 674));
    }

    #[test]
    fn more_open_programs_shrink_the_free_part() {
        let items = [button("StartButton", 300, 345), button("Appid: x", 345, 389)];
        assert_eq!(free_part(BAR, true, &items).free_right, 300);
    }

    #[test]
    fn widgets_button_at_the_far_left_is_stepped_over() {
        let items = [button("WidgetsButton", 0, 160), button("StartButton", 674, 719)];
        let spot = free_part(BAR, true, &items);
        assert_eq!((spot.free_left, spot.free_right), (160, 674));
    }

    #[test]
    fn left_aligned_taskbar_has_no_free_part() {
        let items = [button("StartButton", 0, 45), button("TaskViewButton", 45, 89)];
        let spot = free_part(BAR, true, &items);
        assert_eq!(spot.free_right - spot.free_left, 0);
    }

    #[test]
    fn containers_and_things_off_the_bar_are_ignored() {
        let frame = Item { rect: BAR, control_type: 50033, class: "Taskbar.TaskbarFrameAutomationPeer".into(), id: "TaskbarFrame".into() };
        let wide = button("Flyout", 0, 1920);
        let items = [frame, wide, button("StartButton", 674, 719)];
        assert_eq!(free_part(BAR, true, &items).free_right, 674);
    }
}

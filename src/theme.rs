//! The colours, chosen to match how Windows is set: light or dark, and whether
//! the taskbar wears the accent colour. Read from the user's own settings in the
//! registry (reading only), and read again whenever Windows says they changed.

use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

use crate::draw::{rgba, Color};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    /// True when text is dark on a light background.
    pub light: bool,
    pub ink: Color,
    pub ink_soft: Color,
    /// A panel's background.
    pub panel: Color,
    /// The box that shows a graph's values under the mouse.
    pub tip: Color,
    /// The background of the "Keep this size?" question.
    pub cover: Color,
    /// The divider line between the bar and the Start button.
    pub divider: Color,
    /// Activity strips, drive bars and the main line of a graph.
    pub accent: Color,
}

impl Theme {
    pub const fn dark() -> Self {
        Self {
            light: false,
            ink: rgba(0xef, 0xef, 0xef, 1.0),
            ink_soft: rgba(0xa5, 0xa2, 0xb0, 1.0),
            panel: rgba(0x22, 0x1f, 0x2b, 1.0),
            tip: rgba(15, 13, 20, 0.98),
            cover: rgba(20, 17, 28, 0.97),
            divider: rgba(5, 4, 8, 1.0),
            accent: rgba(0x33, 0x8c, 0xed, 1.0),
        }
    }

    pub const fn light() -> Self {
        Self {
            light: true,
            ink: rgba(0x19, 0x19, 0x19, 1.0),
            ink_soft: rgba(0x5c, 0x5c, 0x66, 1.0),
            panel: rgba(0xf6, 0xf6, 0xf8, 1.0),
            tip: rgba(255, 255, 255, 0.98),
            cover: rgba(246, 246, 248, 0.97),
            divider: rgba(0x3a, 0x3a, 0x42, 1.0),
            accent: rgba(0x25, 0x7d, 0xe0, 1.0),
        }
    }

    /// A faint layer over the background: white on dark, black on light.
    /// Used for hover, tracks and thin lines.
    pub fn wash(&self, strength: f32) -> Color {
        if self.light {
            rgba(0, 0, 0, strength)
        } else {
            rgba(255, 255, 255, strength)
        }
    }

    pub fn hairline(&self) -> Color {
        self.wash(if self.light { 0.14 } else { 0.10 })
    }
}

fn setting(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, Some(&mut value as *mut u32 as *mut _), Some(&mut size)).is_ok().then_some(value)
    }
}

/// Whether text should be dark, given how Windows is set.
/// `system_light`: the taskbar uses the light look. `accent_on_taskbar`: the taskbar wears
/// the accent colour, given as (red, green, blue).
pub fn dark_text(system_light: bool, accent_on_taskbar: Option<(u8, u8, u8)>) -> bool {
    match accent_on_taskbar {
        // On a coloured taskbar the text must stand out from that colour: dark on a bright one.
        Some((r, g, b)) => 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0,
        None => system_light,
    }
}

/// The colours for the bar (which sits on the taskbar) and for the panels, as Windows is set now.
pub fn current() -> (Theme, Theme) {
    const PERSONALIZE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let system_light = setting(PERSONALIZE, w!("SystemUsesLightTheme")) == Some(1);
    let accent_on_taskbar = (setting(PERSONALIZE, w!("ColorPrevalence")) == Some(1))
        .then(|| setting(w!("Software\\Microsoft\\Windows\\DWM"), w!("AccentColor")))
        .flatten()
        // stored as alpha, blue, green, red
        .map(|c| ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8));
    // Development builds only: MP_LOOK=light shows the light look without changing Windows.
    #[cfg(debug_assertions)]
    if std::env::var("MP_LOOK").as_deref() == Ok("light") {
        return (Theme::light(), Theme::light());
    }
    let pick = |light: bool| if light { Theme::light() } else { Theme::dark() };
    (pick(dark_text(system_light, accent_on_taskbar)), pick(system_light))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_follows_the_light_or_dark_setting() {
        assert!(!dark_text(false, None), "dark taskbar: light text");
        assert!(dark_text(true, None), "light taskbar: dark text");
    }

    #[test]
    fn on_a_coloured_taskbar_text_stands_out_from_the_colour() {
        assert!(!dark_text(true, Some((0, 90, 158))), "deep blue: light text even in light mode");
        assert!(dark_text(false, Some((255, 220, 90))), "bright yellow: dark text even in dark mode");
        assert!(!dark_text(false, Some((200, 30, 40))), "red: light text");
    }

    #[test]
    fn the_wash_is_white_on_dark_and_black_on_light() {
        assert_eq!(Theme::dark().wash(0.1).r, 1.0);
        assert_eq!(Theme::light().wash(0.1).r, 0.0);
    }
}

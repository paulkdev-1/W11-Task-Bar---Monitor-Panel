//! Drawing. `Painter` owns a picture in memory and the tools to draw on it
//! (boxes, lines, text), and hands the finished picture to a window. The picture
//! has see-through parts, so the taskbar shows between and behind the bar's tiles.
//!
//! This file also draws the bar itself. The panels are drawn in `panel.rs` with
//! the same tools. Everything given to a drawing call is already in screen pixels.

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::layout::Form;
use crate::theme::Theme;

pub type Color = D2D1_COLOR_F;

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
}
pub const WHITE: Color = rgba(255, 255, 255, 1.0);
/// The Yes button, and a graph's main line.
pub const BLUE: Color = rgba(0x33, 0x8c, 0xed, 1.0);
/// The second line on a graph (upload).
pub const ORANGE: Color = rgba(0xe7, 0x66, 0x24, 1.0);
pub const GOOD: Color = rgba(0x0a, 0xac, 0x23, 1.0);
pub const LITE: Color = rgba(0x86, 0xd3, 0x6b, 1.0);
pub const WARN: Color = rgba(0xfb, 0xb3, 0x15, 1.0);
pub const BAD: Color = rgba(0xdc, 0x3c, 0x3d, 1.0);
/// Just enough to make a see-through area take the mouse; not visible.
const FAINT: f32 = 0.012;

/// Green when low, light green, amber, then red near the top.
pub fn level(percent: f32) -> Color {
    if percent >= 90.0 {
        BAD
    } else if percent >= 75.0 {
        WARN
    } else if percent >= 50.0 {
        LITE
    } else {
        GOOD
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

fn pt(x: f32, y: f32) -> D2D_POINT_2F {
    D2D_POINT_2F { x, y }
}

pub enum StripColor {
    /// Coloured by how close to the top: the value is 0 to 100.
    Level(f32),
    /// Always blue.
    Activity,
}

/// One drive on the Disk tile: a small upright bar with the drive letter under it. On an upright
/// bar it lies flat in a row of its own, with the letter beside it, and `x` is the row's top.
pub struct DriveBar {
    pub x: f32,
    pub letter: char,
    /// 0 empty to 1 full.
    pub used: f32,
    pub nearly_full: bool,
    /// The disk is in trouble: its letter (and when failing, its bar) takes this colour.
    pub trouble: Option<Color>,
}

/// Places run along the taskbar: `x` and `w` are the top and the height on an upright bar.
pub struct TileView<'a> {
    pub x: f32,
    pub w: f32,
    /// Width of the part that holds the number and the strip.
    pub text_w: f32,
    /// Drive bars, at the right of the tile. Empty for every tile but Disk.
    pub bars: Vec<DriveBar>,
    pub label: &'a str,
    pub text: &'a str,
    /// Some(1) rising, Some(-1) falling, Some(0) steady, None when the arrow is dropped.
    pub arrow: Option<i8>,
    /// How full the strip is, 0 to 1.
    pub strip: f32,
    pub color: StripColor,
    /// Under the mouse, or its panel is open.
    pub hover: bool,
    /// The protection tile draws a shield instead of a number: its colour, and whether all is well.
    pub shield: Option<(Color, bool)>,
    /// A mark beside the tile's name: something it covers is in trouble.
    pub alarm: Option<Color>,
}

/// The "Keep this size?" question, drawn over the tiles.
pub struct AskView {
    pub form: Form,
    pub label: (f32, f32),
    pub yes: (f32, f32),
    pub no: (f32, f32),
    pub seconds: Option<(f32, f32)>,
    pub seconds_left: u32,
    pub hover_yes: bool,
    pub hover_no: bool,
}

pub struct View<'a> {
    /// 1.0 at normal size, 1.5 when Windows is set to 150%, and so on.
    pub scale: f32,
    /// The tiles are stacked, for a taskbar at the left or right of the screen.
    pub upright: bool,
    /// On an upright bar: drive letters go at the right, for a taskbar at the right of the screen.
    pub letters_right: bool,
    /// Length of the tile area.
    pub bar_w: f32,
    pub tiles: Vec<TileView<'a>>,
    /// The "more" mark: left edge, width, under the mouse.
    pub more: Option<(f32, f32, bool)>,
    /// The area that takes the mouse for dragging: left edge and width.
    pub grip: (f32, f32),
    pub divider_x: f32,
    pub divider_w: f32,
    /// Under the mouse or being dragged.
    pub divider_hot: bool,
    pub ask: Option<AskView>,
}

/// The picture in memory that Windows shows as the window.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Surface {
    fn new(w: i32, h: i32) -> Result<Self> {
        unsafe {
            let dc = CreateCompatibleDC(HDC::default());
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // rows from the top down
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let before = SelectObject(dc, bitmap);
            Ok(Self { dc, bitmap, before, w, h })
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// The ways text is written. Sizes follow the display scaling.
pub struct Fonts {
    // The bar
    pub label: IDWriteTextFormat,
    pub number: IDWriteTextFormat,
    /// The question's words: centred top to bottom.
    pub ask: IDWriteTextFormat,
    /// Button words: centred both ways.
    pub button: IDWriteTextFormat,
    /// The names and units on an upright bar: like `label`, centred.
    pub label_mid: IDWriteTextFormat,
    /// Drive letters: small, centred under their bar.
    pub letter: IDWriteTextFormat,
    // The panels. All of these are centred top to bottom in the box they are given.
    /// A panel's headline number, set against the right edge.
    pub big: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    /// Like `body`, set against the right edge.
    pub value: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    /// Like `small`, set against the right edge.
    pub small_right: IDWriteTextFormat,
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Left,
    Middle,
    Right,
}

pub struct Painter {
    d2d: ID2D1Factory,
    text: IDWriteFactory,
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    surface: Option<Surface>,
    fonts: Option<Fonts>,
    scale: f32,
    /// The colours in use; set to match how Windows is set.
    pub theme: Theme,
}

fn new_target(d2d: &ID2D1Factory) -> Result<(ID2D1DCRenderTarget, ID2D1SolidColorBrush)> {
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        // Drawn by the processor, not the graphics card: the picture is small, and this
        // keeps the program from loading the graphics drivers, which cost memory.
        r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    unsafe {
        let target = d2d.CreateDCRenderTarget(&props)?;
        target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush = target.CreateSolidColorBrush(&WHITE, None)?;
        Ok((target, brush))
    }
}

impl Painter {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let text: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let (target, brush) = new_target(&d2d)?;
            let round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )?;
            Ok(Self { d2d, text, target, brush, round, surface: None, fonts: None, scale: 0.0, theme: Theme::dark() })
        }
    }

    fn font(&self, size: f32, weight: DWRITE_FONT_WEIGHT, side: Side, middle: bool) -> Result<IDWriteTextFormat> {
        unsafe {
            // "Segoe UI Variable Text" is the Windows 11 interface font; plain Segoe UI is the fallback.
            let make = |family: PCWSTR| {
                self.text.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size * self.scale, w!("en-us"))
            };
            let f = make(w!("Segoe UI Variable Text")).or_else(|_| make(w!("Segoe UI")))?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            match side {
                Side::Left => {}
                Side::Middle => f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?,
                Side::Right => f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?,
            }
            if middle {
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            }
            Ok(f)
        }
    }

    /// Makes the picture the given size. Cheap when nothing changed.
    pub fn resize(&mut self, w: i32, h: i32, scale: f32) -> Result<()> {
        if self.surface.as_ref().map(|s| (s.w, s.h)) != Some((w, h)) {
            self.surface = None;
            self.surface = Some(Surface::new(w.max(1), h.max(1))?);
        }
        if self.scale != scale || self.fonts.is_none() {
            self.scale = scale;
            let (normal, bold) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD);
            self.fonts = Some(Fonts {
                label: self.font(9.5, normal, Side::Left, false)?,
                number: self.font(13.0, bold, Side::Left, false)?,
                ask: self.font(12.5, normal, Side::Left, true)?,
                button: self.font(12.0, bold, Side::Middle, true)?,
                label_mid: self.font(9.5, normal, Side::Middle, true)?,
                letter: self.font(8.5, bold, Side::Middle, false)?,
                big: self.font(26.0, bold, Side::Right, true)?,
                body: self.font(13.0, normal, Side::Left, true)?,
                value: self.font(13.0, normal, Side::Right, true)?,
                small: self.font(11.0, normal, Side::Left, true)?,
                small_right: self.font(11.0, normal, Side::Right, true)?,
            });
        }
        Ok(())
    }

    pub fn fonts(&self) -> Option<&Fonts> {
        self.fonts.as_ref()
    }

    pub fn fill(&self, r: D2D_RECT_F, radius: f32, color: Color) {
        unsafe {
            self.brush.SetColor(&color);
            self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &self.brush);
        }
    }

    pub fn outline(&self, r: D2D_RECT_F, radius: f32, color: Color) {
        // Half a pixel in, so a one-pixel line lands exactly on the pixels.
        let r = D2D_RECT_F { left: r.left + 0.5, top: r.top + 0.5, right: r.right - 0.5, bottom: r.bottom - 0.5 };
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &self.brush, 1.0, None);
        }
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, color: Color) {
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawLine(pt(a.0, a.1), pt(b.0, b.1), &self.brush, width, None);
        }
    }

    pub fn dot(&self, x: f32, y: f32, radius: f32, color: Color) {
        unsafe {
            self.brush.SetColor(&color);
            self.target.FillEllipse(&D2D1_ELLIPSE { point: pt(x, y), radiusX: radius, radiusY: radius }, &self.brush);
        }
    }

    /// Writes text inside the box; anything that does not fit is cut off, never wrapped.
    pub fn write(&self, text: &str, format: &IDWriteTextFormat, r: D2D_RECT_F, color: Color) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.brush.SetColor(&color);
            self.target.DrawText(&wide, format, &r, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    /// A shape through the given points: filled and closed, or an open line of the given width.
    fn shape(&self, points: &[(f32, f32)], line: Option<f32>, color: Color) -> Result<()> {
        let Some((first, rest)) = points.split_first() else { return Ok(()) };
        unsafe {
            let shape = self.d2d.CreatePathGeometry()?;
            let sink = shape.Open()?;
            sink.BeginFigure(pt(first.0, first.1), if line.is_some() { D2D1_FIGURE_BEGIN_HOLLOW } else { D2D1_FIGURE_BEGIN_FILLED });
            for p in rest {
                sink.AddLine(pt(p.0, p.1));
            }
            sink.EndFigure(if line.is_some() { D2D1_FIGURE_END_OPEN } else { D2D1_FIGURE_END_CLOSED });
            sink.Close()?;
            self.brush.SetColor(&color);
            match line {
                Some(width) => self.target.DrawGeometry(&shape, &self.brush, width, &self.round),
                None => self.target.FillGeometry(&shape, &self.brush, None),
            }
            Ok(())
        }
    }

    /// A filled shape with corners at the given points.
    pub fn filled(&self, points: &[(f32, f32)], color: Color) -> Result<()> {
        self.shape(points, None, color)
    }

    /// A line through the given points, with rounded bends.
    pub fn path(&self, points: &[(f32, f32)], width: f32, color: Color) -> Result<()> {
        self.shape(points, Some(width), color)
    }

    /// A shield, 22 wide, with a tick or an exclamation mark in it. Its colour says it all; no words beside it.
    fn shield(&self, x: f32, y: f32, s: f32, color: Color, well: bool) -> Result<()> {
        let at = |px: f32, py: f32| (x + px * s, y + py * s);
        self.filled(&[at(11.0, 1.5), at(19.0, 4.5), at(19.0, 11.0), at(17.6, 15.0), at(15.0, 18.2), at(11.0, 20.6), at(7.0, 18.2), at(4.4, 15.0), at(3.0, 11.0), at(3.0, 4.5)], color)?;
        if well {
            self.path(&[at(7.2, 11.2), at(10.0, 14.0), at(15.0, 8.0)], 2.0 * s, WHITE)?;
        } else {
            self.line(at(11.0, 6.5), at(11.0, 12.5), 2.2 * s, WHITE);
            self.dot(x + 11.0 * s, y + 16.0 * s, 1.3 * s, WHITE);
        }
        Ok(())
    }

    fn tile(&self, t: &TileView, fonts: &Fonts, s: f32, h: f32) -> Result<()> {
        let pad = 8.0 * s;
        // A faint wash keeps the whole tile clickable; brighter under the mouse.
        self.fill(rect(t.x, 0.0, t.w, h), 6.0 * s, self.theme.wash(if t.hover { 0.09 } else { FAINT }));
        if let Some((color, well)) = t.shield {
            return self.shield(t.x + pad, (h - 22.0 * s) / 2.0, s, color, well);
        }
        self.write(t.label, &fonts.label, rect(t.x + pad, 3.5 * s, t.w, 13.0 * s), self.theme.ink_soft);
        if let Some(color) = t.alarm {
            self.dot(t.x + pad + 29.0 * s, 10.0 * s, 3.0 * s, color);
        }

        let mut x = t.x + pad;
        if let Some(trend) = t.arrow {
            self.arrow(trend, x, 19.5 * s, s)?;
            x += 12.0 * s;
        }
        self.write(t.text, &fonts.number, rect(x, 13.5 * s, t.w, 19.0 * s), self.theme.ink);

        self.strip(t, t.x + pad, 33.5 * s, t.text_w, s);

        // One upright bar per drive, filled from the bottom to how full the drive is.
        for b in &t.bars {
            let (top, tall, wide) = (5.5 * s, 18.0 * s, 7.0 * s);
            self.fill(rect(b.x + 1.0 * s, top, wide, tall), 2.0 * s, self.theme.wash(0.14));
            let filled = (tall * b.used.clamp(0.0, 1.0)).max(2.0 * s);
            self.fill(rect(b.x + 1.0 * s, top + tall - filled, wide, filled), 2.0 * s, self.drive_color(b));
            let mut utf8 = [0u8; 4];
            self.write(b.letter.encode_utf8(&mut utf8), &fonts.letter, rect(b.x - 3.0 * s, 24.0 * s, 15.0 * s, 12.0 * s), b.trouble.unwrap_or(self.theme.ink_soft));
        }
        Ok(())
    }

    /// The strip: how full, and a colour for how close to the top.
    fn strip(&self, t: &TileView, x: f32, y: f32, w: f32, s: f32) {
        self.fill(rect(x, y, w, 3.0 * s), 1.5 * s, self.theme.wash(0.13));
        let color = match t.color {
            StripColor::Level(percent) => level(percent),
            StripColor::Activity => self.theme.accent,
        };
        self.fill(rect(x, y, w * t.strip.clamp(0.04, 1.0), 3.0 * s), 1.5 * s, color);
    }

    /// Rising, falling or steady: 8 wide and 7 tall at full size.
    fn arrow(&self, trend: i8, x: f32, top: f32, s: f32) -> Result<()> {
        let (mid, bottom) = (top + 4.0 * s, top + 7.0 * s);
        match trend {
            1 => self.filled(&[(x + 4.0 * s, top), (x + 7.5 * s, bottom), (x + 0.5 * s, bottom)], self.theme.ink_soft)?,
            -1 => self.filled(&[(x + 4.0 * s, bottom), (x + 7.5 * s, top), (x + 0.5 * s, top)], self.theme.ink_soft)?,
            _ => self.fill(rect(x + 1.0 * s, mid - 0.8 * s, 6.0 * s, 1.6 * s), 0.0, self.theme.ink_soft),
        }
        Ok(())
    }

    fn drive_color(&self, b: &DriveBar) -> Color {
        if b.trouble == Some(BAD) { BAD } else if b.nearly_full { WARN } else { self.theme.accent }
    }

    /// A tile on an upright bar, `w` wide: name, number, unit if it has one, and the strip, all centred.
    fn tile_upright(&self, t: &TileView, fonts: &Fonts, s: f32, w: f32, letters_right: bool) -> Result<()> {
        self.fill(rect(0.0, t.x, w, t.w), 6.0 * s, self.theme.wash(if t.hover { 0.09 } else { FAINT }));
        if let Some((color, well)) = t.shield {
            return self.shield((w - 22.0 * s) / 2.0, t.x + (t.w - 22.0 * s) / 2.0, s, color, well);
        }
        self.write(t.label, &fonts.label_mid, rect(0.0, t.x + 3.0 * s, w, 12.0 * s), self.theme.ink_soft);
        if let Some(color) = t.alarm {
            self.dot(w - 4.5 * s, t.x + 5.5 * s, 3.0 * s, color);
        }
        if let Some(trend) = t.arrow {
            self.arrow(trend, 2.0 * s, t.x + 6.5 * s, 0.75 * s)?; // small enough to stand before the name
        }
        let (number, unit) = t.text.split_once(' ').unwrap_or((t.text, ""));
        self.write(number, &fonts.button, rect(0.0, t.x + 15.0 * s, w, 17.0 * s), self.theme.ink);
        self.write(unit, &fonts.label_mid, rect(0.0, t.x + 31.0 * s, w, 12.0 * s), self.theme.ink_soft);
        let rows = crate::readings::drive_rows_height(t.bars.len()) * s;
        self.strip(t, 5.0 * s, t.x + t.w - rows - 7.0 * s, w - 10.0 * s, s);
        // A row per drive: the letter at the screen's edge, and its bar lying flat, filled from the letter on.
        for b in &t.bars {
            let (letter_w, wide, tall) = (10.0 * s, w - 19.0 * s, 6.0 * s);
            let (letter_x, bar_x) = if letters_right { (w - 4.0 * s - letter_w, 5.0 * s) } else { (4.0 * s, 14.0 * s) };
            let top = b.x + 2.5 * s;
            self.fill(rect(bar_x, top, wide, tall), 2.0 * s, self.theme.wash(0.14));
            let filled = (wide * b.used.clamp(0.0, 1.0)).max(2.0 * s);
            let from = if letters_right { bar_x + wide - filled } else { bar_x };
            self.fill(rect(from, top, filled, tall), 2.0 * s, self.drive_color(b));
            let mut utf8 = [0u8; 4];
            self.write(b.letter.encode_utf8(&mut utf8), &fonts.letter, rect(letter_x, b.x - 0.5 * s, letter_w, 12.0 * s), b.trouble.unwrap_or(self.theme.ink_soft));
        }
        Ok(())
    }

    /// The question on an upright bar, `w` wide: its parts stacked.
    fn question_upright(&self, a: &AskView, fonts: &Fonts, length: f32, s: f32, w: f32) {
        self.fill(rect(0.0, 0.0, w, length), 6.0 * s, self.theme.cover);
        self.outline(rect(0.0, 0.0, w, length), 6.0 * s, BLUE);
        self.write("Keep?", &fonts.label_mid, rect(0.0, a.label.0, w, a.label.1), self.theme.ink);
        let across = |part: (f32, f32)| rect(4.0 * s, part.0, w - 8.0 * s, part.1);
        let (yes, no) = (across(a.yes), across(a.no));
        self.fill(yes, 5.0 * s, if a.hover_yes { rgba(0x5a, 0xa5, 0xf5, 1.0) } else { BLUE });
        self.fill(no, 5.0 * s, self.theme.wash(if a.hover_no { 0.22 } else { 0.12 }));
        self.outline(no, 5.0 * s, self.theme.wash(0.18));
        self.write("Yes", &fonts.button, yes, WHITE);
        self.write("No", &fonts.button, no, self.theme.ink);
        if let Some((y, h)) = a.seconds {
            self.write(&format!("{} s", a.seconds_left), &fonts.label_mid, rect(0.0, y, w, h), self.theme.ink_soft);
        }
    }

    fn question(&self, a: &AskView, fonts: &Fonts, bar_w: f32, s: f32, h: f32) {
        self.fill(rect(0.0, 0.0, bar_w, h), 6.0 * s, self.theme.cover);
        self.outline(rect(0.0, 0.0, bar_w, h), 6.0 * s, BLUE);
        let words = if a.form == Form::Full { "Keep this size?" } else { "Keep?" };
        self.write(words, &fonts.ask, rect(a.label.0, 0.0, a.label.1 + 4.0 * s, h), self.theme.ink);

        let (top, tall) = ((h - 24.0 * s) / 2.0, 24.0 * s);
        let yes = rect(a.yes.0, top, a.yes.1, tall);
        let no = rect(a.no.0, top, a.no.1, tall);
        self.fill(yes, 5.0 * s, if a.hover_yes { rgba(0x5a, 0xa5, 0xf5, 1.0) } else { BLUE });
        self.fill(no, 5.0 * s, self.theme.wash(if a.hover_no { 0.22 } else { 0.12 }));
        self.outline(no, 5.0 * s, self.theme.wash(0.18));
        if a.form == Form::Tiny {
            // A tick and a cross instead of words.
            let (cx, cy) = (a.yes.0 + a.yes.1 / 2.0, h / 2.0);
            self.line((cx - 5.0 * s, cy), (cx - 1.5 * s, cy + 3.5 * s), 1.8 * s, WHITE);
            self.line((cx - 1.5 * s, cy + 3.5 * s), (cx + 5.0 * s, cy - 4.0 * s), 1.8 * s, WHITE);
            let cx = a.no.0 + a.no.1 / 2.0;
            self.line((cx - 4.0 * s, cy - 4.0 * s), (cx + 4.0 * s, cy + 4.0 * s), 1.8 * s, self.theme.ink);
            self.line((cx - 4.0 * s, cy + 4.0 * s), (cx + 4.0 * s, cy - 4.0 * s), 1.8 * s, self.theme.ink);
        } else {
            self.write("Yes", &fonts.button, yes, WHITE);
            self.write("No", &fonts.button, no, self.theme.ink);
        }
        if let Some((x, w)) = a.seconds {
            self.write(&format!("{} s", a.seconds_left), &fonts.ask, rect(x, 0.0, w + 6.0 * s, h), self.theme.ink_soft);
        }
    }

    /// Draws the bar: its tiles (or the question over them) and the divider.
    pub fn bar(&self, v: &View, w: f32, h: f32) -> Result<()> {
        let s = v.scale;
        let Some(fonts) = &self.fonts else { return Ok(()) };

        if v.upright {
            return self.bar_upright(v, fonts, w);
        }
        if let Some(ask) = &v.ask {
            self.question(ask, fonts, v.bar_w, s, h);
        } else {
            for t in &v.tiles {
                self.tile(t, fonts, s, h)?;
            }
            if let Some((x, w, hover)) = v.more {
                self.fill(rect(x, 0.0, w, h), 6.0 * s, self.theme.wash(if hover { 0.09 } else { FAINT }));
                for i in -1..=1 {
                    self.dot(x + w / 2.0 + i as f32 * 5.0 * s, h / 2.0, 1.5 * s, self.theme.ink_soft);
                }
            }
        }

        // The divider between the bar and the Start button. It is also the handle for resizing,
        // so a faint wash around it takes the mouse a few pixels to either side.
        self.fill(rect(v.grip.0, 0.0, v.grip.1, h), 0.0, self.theme.wash(FAINT));
        let line = rect(v.divider_x, 4.0 * s, v.divider_w, h - 8.0 * s);
        let edge = if v.divider_hot { BLUE } else { self.theme.wash(0.13) };
        self.fill(rect(line.left - 1.0, line.top - 1.0, v.divider_w + 2.0, h - 8.0 * s + 2.0), 3.5 * s, edge);
        self.fill(line, 2.5 * s, self.theme.divider);
        Ok(())
    }

    /// The same bar for a taskbar at the left or right of the screen: stacked, the divider under it.
    fn bar_upright(&self, v: &View, fonts: &Fonts, w: f32) -> Result<()> {
        let s = v.scale;
        if let Some(ask) = &v.ask {
            self.question_upright(ask, fonts, v.bar_w, s, w);
        } else {
            for t in &v.tiles {
                self.tile_upright(t, fonts, s, w, v.letters_right)?;
            }
            if let Some((y, tall, hover)) = v.more {
                self.fill(rect(0.0, y, w, tall), 6.0 * s, self.theme.wash(if hover { 0.09 } else { FAINT }));
                for i in -1..=1 {
                    self.dot(w / 2.0 + i as f32 * 5.0 * s, y + tall / 2.0, 1.5 * s, self.theme.ink_soft);
                }
            }
        }
        self.fill(rect(0.0, v.grip.0, w, v.grip.1), 0.0, self.theme.wash(FAINT));
        let line = rect(4.0 * s, v.divider_x, w - 8.0 * s, v.divider_w);
        let edge = if v.divider_hot { BLUE } else { self.theme.wash(0.13) };
        self.fill(rect(line.left - 1.0, line.top - 1.0, w - 8.0 * s + 2.0, v.divider_w + 2.0), 3.5 * s, edge);
        self.fill(line, 2.5 * s, self.theme.divider);
        Ok(())
    }

    /// Clears the picture, lets `draw` fill it, and hands it to the window at the given
    /// place on screen. `draw` is given the picture's width and height.
    pub fn present(&mut self, hwnd: HWND, x: i32, y: i32, draw: impl FnOnce(&Painter, f32, f32) -> Result<()>) -> Result<()> {
        let Some(surface) = &self.surface else { return Ok(()) };
        let (w, h, dc) = (surface.w, surface.h, surface.dc);
        unsafe {
            self.target.BindDC(dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            self.target.BeginDraw();
            self.target.Clear(Some(&rgba(0, 0, 0, 0.0)));
            let drawn = draw(self, w as f32, h as f32);
            let ended = self.target.EndDraw(None, None);
            if drawn.is_err() || ended.is_err() {
                // The drawing device was lost (for example after a display change): start a fresh one.
                let (target, brush) = new_target(&self.d2d)?;
                self.target = target;
                self.brush = brush;
                return drawn.and(ended);
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w, cy: h }),
                dc,
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

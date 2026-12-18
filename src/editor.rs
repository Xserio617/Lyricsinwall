//! Position editor: a dimmed layer over the lyrics screen with a frame around the text box.
//! Drag the frame to move it, drag its side handles to change the width. The lyrics move
//! live underneath (with sample text when nothing is playing).
//!
//! The bar at the top picks the layout (Normal, Scattered, Rings, Cascade, Circle; keys 1–5),
//! the order the lines take a composition's spots in (O), the extra text (none, trail or
//! copies; E) and how much of it (+ / −).
//!
//! Enter, a double click or a right click saves; Esc puts everything back. Switching to
//! another window saves too, so the layer never stays over the screen.

use std::cell::RefCell;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::styles::{layout_extent, layout_slots, LAYOUTS};

const CLASS: windows::core::PCWSTR = w!("LyricsinwallEditor");
/// Darkness of the layer outside the frame (0–255).
const VEIL: u32 = 110;

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Move,
    Left,
    Right,
}

/// Where the text goes and how it is laid out, as in the settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pos {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    /// Index in `styles::LAYOUTS`.
    pub layout: usize,
    pub shuffle: bool,
    /// Extra text: 0 none, 1 trail, 2 copies (as `EXTRAS`).
    pub extra: usize,
    pub count: u8,
}

/// Values of the `extra` setting, in the bar's order.
pub const EXTRAS: [&str; 3] = ["none", "trail", "copies"];
const EXTRA_NAMES: [&str; 3] = ["No extra", "Trail", "Copies"];

/// The clickable parts of the bar.
#[derive(Clone, Copy, PartialEq)]
enum Chip {
    Layout(usize),
    Order,
    Extra,
    Less,
    More,
}

const LAYOUT_NAMES: [&str; 5] = ["Normal", "Scattered", "Rings", "Cascade", "Circle"];

struct Editor {
    hwnd: HWND,
    /// Work area of the lyrics screen (screen pixels).
    area: (i32, i32, i32, i32),
    scale: f32,
    /// How far the box reaches above and below the main line's center (normal layout).
    above: f32,
    below: f32,
    /// Line height of the main line (for the compositions).
    lh: f32,
    /// The bar's buttons as last drawn (layer pixels).
    chips: Vec<(RECT, Chip)>,
    orig: Pos,
    pos: Pos,
    drag: Option<(Grab, POINT, Pos)>,
    snap: (bool, bool),
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    font: HFONT,
    on_change: fn(Pos, bool),
}

thread_local! {
    static ED: RefCell<Option<Editor>> = const { RefCell::new(None) };
}

pub fn hwnd() -> Option<HWND> {
    ED.with(|e| e.borrow().as_ref().map(|e| e.hwnd))
}

pub fn is_open() -> bool {
    ED.with(|e| e.borrow().is_some())
}

/// What the frame needs to know about the text.
pub struct Opts {
    pub area: (f32, f32, f32, f32),
    pub scale: f32,
    pub size: f32,
    pub show_next: bool,
    pub show_prev: bool,
    pub pos: Pos,
    /// For development: draw the layer without showing it (see `pixels`).
    pub hidden: bool,
}

/// For development: the layer's pixels (premultiplied BGRA, top-down) and size; closes it.
pub fn take_pixels() -> Option<(i32, i32, Vec<u8>)> {
    let px = ED.with(|e| {
        let g = e.borrow();
        let ed = g.as_ref()?;
        let n = (ed.area.2 * ed.area.3) as usize;
        let px = unsafe { std::slice::from_raw_parts(ed.bits as *const u8, n * 4) }.to_vec();
        Some((ed.area.2, ed.area.3, px))
    });
    close(false);
    px
}

/// Opens the editor (or brings it forward). `on_change(pos, finished)` is called on every
/// change; on Esc it is called with the starting position.
pub fn open(o: Opts, on_change: fn(Pos, bool)) {
    if let Some(h) = ED.with(|e| e.borrow().as_ref().map(|e| e.hwnd)) {
        unsafe {
            let _ = SetForegroundWindow(h);
        }
        return;
    }
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let (x, y, w, h) = (o.area.0 as i32, o.area.1 as i32, o.area.2 as i32, o.area.3 as i32);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            CLASS,
            w!("Lyricsinwall position"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };
        // Pixels for the whole layer (top-down, premultiplied BGRA).
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        ReleaseDC(None, screen);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            let _ = DestroyWindow(hwnd);
            return;
        };
        let old = SelectObject(dc, bmp.into());
        let font = CreateFontW(
            -(14.0 * o.scale) as i32,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Segoe UI"),
        );
        SelectObject(dc, font.into());
        let font_px = o.size * o.scale;
        let next = if o.show_next { 0.6 * font_px * 1.3 + 6.0 * o.scale } else { 0.0 };
        let prev = if o.show_prev { 0.6 * font_px * 1.3 + 6.0 * o.scale } else { 0.0 };
        ED.with(|e| {
            *e.borrow_mut() = Some(Editor {
                hwnd,
                area: (x, y, w, h),
                scale: o.scale,
                above: font_px * 0.75 + prev + 10.0 * o.scale,
                below: font_px * 0.75 + next + 10.0 * o.scale,
                lh: font_px * 1.33,
                chips: Vec::new(),
                orig: o.pos,
                pos: o.pos,
                drag: None,
                snap: (false, false),
                dc,
                bmp,
                old,
                bits: bits as *mut u32,
                font,
                on_change,
            })
        });
        paint();
        if o.hidden {
            return;
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
    }
}

impl Editor {
    /// Frame in layer pixels: (left, top, right, bottom).
    fn frame(&self) -> (f32, f32, f32, f32) {
        let (aw, ah) = (self.area.2 as f32, self.area.3 as f32);
        let w = aw * self.pos.w;
        let l = (aw * self.pos.x - w / 2.0).clamp(0.0, aw - w);
        let cy = ah * self.pos.y;
        let (above, below) = self.reach(w);
        (l, cy - above, l + w, cy + below)
    }

    /// How far the frame reaches above and below its center for a text area `w` wide.
    fn reach(&self, w: f32) -> (f32, f32) {
        let ah = self.area.3 as f32;
        let slots = layout_slots(LAYOUTS[self.pos.layout], (0.0, 0.0), w, self.lh, ah);
        if slots.is_empty() {
            return (self.above, self.below);
        }
        let e = layout_extent(&slots, (0.0, 0.0), self.lh);
        let m = 10.0 * self.scale;
        (-e.1 + m, e.3 + m)
    }

    fn chip_at(&self, x: i32, y: i32) -> Option<Chip> {
        self.chips.iter().find(|(r, _)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|c| c.1)
    }

    fn press(&mut self, chip: Chip) {
        match chip {
            Chip::Layout(k) => self.pos.layout = k,
            Chip::Order => self.pos.shuffle = !self.pos.shuffle,
            Chip::Extra => self.pos.extra = (self.pos.extra + 1) % EXTRAS.len(),
            Chip::Less => self.pos.count = self.pos.count.saturating_sub(1).max(1),
            Chip::More => self.pos.count = (self.pos.count + 1).min(6),
        }
        // The composition may be taller: keep it on screen.
        let ah = self.area.3 as f32;
        let (above, below) = self.reach(self.area.2 as f32 * self.pos.w);
        let cy = (ah * self.pos.y).clamp(above.min(ah / 2.0), (ah - below).max(ah / 2.0));
        self.pos.y = cy / ah;
    }

    fn grab_at(&self, x: i32, y: i32) -> Option<Grab> {
        let (l, t, r, b) = self.frame();
        let (x, y) = (x as f32, y as f32);
        let m = 10.0 * self.scale;
        if y < t - m || y > b + m {
            return None;
        }
        if (x - l).abs() <= m {
            Some(Grab::Left)
        } else if (x - r).abs() <= m {
            Some(Grab::Right)
        } else if x > l && x < r && y >= t && y <= b {
            Some(Grab::Move)
        } else {
            None
        }
    }

    /// New position while dragging.
    fn dragged(&mut self, to: POINT) {
        let Some((grab, from, start)) = self.drag else { return };
        let (aw, ah) = (self.area.2 as f32, self.area.3 as f32);
        let (dx, dy) = ((to.x - from.x) as f32, (to.y - from.y) as f32);
        let w0 = aw * start.w;
        let l0 = (aw * start.x - w0 / 2.0).clamp(0.0, aw - w0);
        let (above, below) = self.reach(w0);
        let snap_px = 10.0 * self.scale;
        self.snap = (false, false);
        match grab {
            Grab::Move => {
                let mut cx = (l0 + w0 / 2.0 + dx).clamp(w0 / 2.0, aw - w0 / 2.0);
                let mut cy = (ah * start.y + dy).clamp(above.min(ah / 2.0), (ah - below).max(ah / 2.0));
                if (cx - aw / 2.0).abs() < snap_px {
                    cx = aw / 2.0;
                    self.snap.0 = true;
                }
                if (cy - ah / 2.0).abs() < snap_px {
                    cy = ah / 2.0;
                    self.snap.1 = true;
                }
                self.pos = Pos { x: cx / aw, y: cy / ah, ..start };
            }
            Grab::Left | Grab::Right => {
                let min_w = aw * 0.2;
                let (mut l, mut r) = (l0, l0 + w0);
                if grab == Grab::Left {
                    l = (l + dx).clamp(0.0, r - min_w);
                } else {
                    r = (r + dx).clamp(l + min_w, aw);
                }
                self.pos = Pos { x: ((l + r) / 2.0) / aw, w: (r - l) / aw, ..start };
            }
        }
    }
}

/// Draws the layer and pushes it to the screen.
fn paint() {
    ED.with(|e| {
        let mut g = e.borrow_mut();
        let Some(ed) = g.as_mut() else { return };
        let (w, h) = (ed.area.2, ed.area.3);
        let px = unsafe { std::slice::from_raw_parts_mut(ed.bits, (w * h) as usize) };
        px.fill(VEIL << 24);
        let (l, t, r, b) = ed.frame();
        let rect = |px: &mut [u32], x0: f32, y0: f32, x1: f32, y1: f32, c: u32| {
            let (x0, x1) = ((x0.round() as i32).clamp(0, w), (x1.round() as i32).clamp(0, w));
            let (y0, y1) = ((y0.round() as i32).clamp(0, h), (y1.round() as i32).clamp(0, h));
            for y in y0..y1 {
                px[(y * w + x0) as usize..(y * w + x1) as usize].fill(c);
            }
        };
        // Inside: clear (alpha 1, so it still takes the mouse).
        rect(px, l, t, r, b, 1 << 24);
        let white = |a: u32| (a << 24) | (a << 16) | (a << 8) | a;
        // Center guides while snapped.
        if ed.snap.0 {
            rect(px, w as f32 / 2.0 - 0.5, 0.0, w as f32 / 2.0 + 0.5, h as f32, white(150));
        }
        if ed.snap.1 {
            rect(px, 0.0, h as f32 / 2.0 - 0.5, w as f32, h as f32 / 2.0 + 0.5, white(150));
        }
        // Frame line and the two side handles.
        let lw = (1.5 * ed.scale).max(1.0);
        rect(px, l, t, r, t + lw, white(230));
        rect(px, l, b - lw, r, b, white(230));
        rect(px, l, t, l + lw, b, white(230));
        rect(px, r - lw, t, r, b, white(230));
        let (hw, hh) = (6.0 * ed.scale, ((b - t) * 0.5).min(30.0 * ed.scale));
        let my = (t + b) / 2.0;
        rect(px, l - hw / 2.0, my - hh / 2.0, l + hw / 2.0, my + hh / 2.0, white(255));
        rect(px, r - hw / 2.0, my - hh / 2.0, r + hw / 2.0, my + hh / 2.0, white(255));

        // Help and the numbers, on a dark pill (at the top, or at the bottom if the frame is there).
        let text = format!(
            "Drag the box to move it, drag its side handles to change the width.\nEnter or double-click to save, Esc to cancel.\nX {}%   Y {}%   Width {}%",
            (ed.pos.x * 100.0).round(),
            (ed.pos.y * 100.0).round(),
            (ed.pos.w * 100.0).round()
        );
        // The bar: layout, order (compositions), extra text (not in the normal layout).
        let spread = ed.pos.layout != 0;
        let composed = ed.pos.layout >= 2;
        let mut items: Vec<(String, Option<Chip>, bool)> = vec![("Layout".into(), None, false)];
        for (k, name) in LAYOUT_NAMES.iter().enumerate() {
            items.push((format!("{} {name}", k + 1), Some(Chip::Layout(k)), ed.pos.layout == k));
        }
        if composed {
            items.push(("Order".into(), None, false));
            items.push(((if ed.pos.shuffle { "Shuffled" } else { "In order" }).into(), Some(Chip::Order), false));
        }
        if spread {
            items.push(("Extra".into(), None, false));
            items.push((EXTRA_NAMES[ed.pos.extra.min(2)].into(), Some(Chip::Extra), false));
            if ed.pos.extra != 0 {
                items.push(("−".into(), Some(Chip::Less), false));
                items.push((format!("{}", ed.pos.count), None, false));
                items.push(("+".into(), Some(Chip::More), false));
            }
        }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let mut tr = RECT { left: 0, top: 0, right: w, bottom: h };
            DrawTextW(ed.dc, &mut wide, &mut tr, DT_CALCRECT | DT_CENTER | DT_NOPREFIX);
            let pad = (12.0 * ed.scale) as i32;
            let (mut tw, th) = (tr.right - tr.left, tr.bottom - tr.top);
            // Sizes of the bar's items.
            let cpad = (9.0 * ed.scale) as i32;
            let gap = (6.0 * ed.scale) as i32;
            let sizes: Vec<(i32, i32)> = items
                .iter()
                .map(|(s, chip, _)| {
                    let wide: Vec<u16> = s.encode_utf16().collect();
                    let mut sz = SIZE::default();
                    let _ = GetTextExtentPoint32W(ed.dc, &wide, &mut sz);
                    (sz.cx + if chip.is_some() { 2 * cpad } else { cpad / 2 }, sz.cy)
                })
                .collect();
            let bar_w: i32 = sizes.iter().map(|s| s.0).sum::<i32>() + gap * (items.len() as i32 - 1);
            let bar_h = sizes.first().map_or(0, |s| s.1) + cpad;
            tw = tw.max(bar_w);
            let th = th + bar_h + pad;
            let px0 = (w - tw) / 2 - pad;
            let mut py0 = (24.0 * ed.scale) as i32;
            if (t as i32) < py0 + th + 3 * pad {
                py0 = h - th - 2 * pad - (24.0 * ed.scale) as i32;
            }
            let (pw, ph) = (tw + 2 * pad, th + 2 * pad);
            let bg = 235u32;
            let fill = (bg << 24) | (22 << 16) | (22 << 8) | 22;
            rect(px, px0 as f32, py0 as f32, (px0 + pw) as f32, (py0 + ph) as f32, fill);
            // The bar, then the help under it.
            let mut chips = Vec::new();
            let mut cx = px0 + pad + (tw - bar_w) / 2;
            let cy0 = py0 + pad;
            let mut labels = Vec::new();
            for ((s, chip, on), (iw, _)) in items.iter().zip(&sizes) {
                let r = RECT { left: cx, top: cy0, right: cx + iw, bottom: cy0 + bar_h };
                if let Some(chip) = chip {
                    let fill = if *on { white(225) } else { (235 << 24) | (52 << 16) | (52 << 8) | 52 };
                    rect(px, r.left as f32, r.top as f32, r.right as f32, r.bottom as f32, fill);
                    chips.push((r, *chip));
                }
                let color = if *on { 0x00161616 } else if chip.is_some() { 0x00F0F0F0 } else { 0x009A9A9A };
                labels.push((s.clone(), r, color));
                cx += iw + gap;
            }
            SetBkMode(ed.dc, TRANSPARENT);
            let _ = GdiFlush();
            for (s, mut r, color) in labels {
                let mut wide: Vec<u16> = s.encode_utf16().collect();
                SetTextColor(ed.dc, COLORREF(color));
                DrawTextW(ed.dc, &mut wide, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            }
            let top = cy0 + bar_h + pad;
            let mut tr = RECT { left: px0 + pad, top, right: px0 + pad + tw, bottom: py0 + pad + th };
            SetTextColor(ed.dc, COLORREF(0x00E8E8E8));
            DrawTextW(ed.dc, &mut wide, &mut tr, DT_CENTER | DT_NOPREFIX);
            let _ = GdiFlush();
            ed.chips = chips;
            // GDI leaves alpha at 0: make the pill opaque again (premultiplied).
            for y in py0.max(0)..(py0 + ph).min(h) {
                for x in px0.max(0)..(px0 + pw).min(w) {
                    let p = &mut px[(y * w + x) as usize];
                    let c = *p & 0x00FF_FFFF;
                    // Chips keep their own (lighter) fill: GDI wrote its color, alpha is the pill's.
                    let ch = |s: u32| ((c >> s) & 255).min(bg) << s;
                    *p = (bg << 24) | ch(16) | ch(8) | ch(0);
                }
            }

            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
            let screen = GetDC(None);
            let _ = UpdateLayeredWindow(
                ed.hwnd,
                Some(screen),
                Some(&POINT { x: ed.area.0, y: ed.area.1 }),
                Some(&SIZE { cx: w, cy: h }),
                Some(ed.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen);
        }
    });
}

/// Closes the editor; `save` false puts the starting position back.
fn close(save: bool) {
    let Some(ed) = ED.with(|e| e.borrow_mut().take()) else { return };
    let pos = if save { ed.pos } else { ed.orig };
    unsafe {
        SelectObject(ed.dc, ed.old);
        let _ = DeleteObject(ed.bmp.into());
        let _ = DeleteObject(ed.font.into());
        let _ = DeleteDC(ed.dc);
        let _ = DestroyWindow(ed.hwnd);
    }
    (ed.on_change)(pos, true);
}

fn point(lp: LPARAM) -> POINT {
    POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_LBUTTONDOWN => {
                let p = point(lp);
                let pressed = ED.with(|e| {
                    let mut g = e.borrow_mut();
                    let ed = g.as_mut()?;
                    let chip = ed.chip_at(p.x, p.y)?;
                    ed.press(chip);
                    Some(())
                });
                if pressed.is_some() {
                    changed(false);
                    return LRESULT(0);
                }
                ED.with(|e| {
                    if let Some(ed) = e.borrow_mut().as_mut() {
                        let grab = ed.grab_at(p.x, p.y);
                        // A click outside the box brings the box there.
                        if grab.is_none() {
                            let (aw, ah) = (ed.area.2 as f32, ed.area.3 as f32);
                            let w = aw * ed.pos.w;
                            let cx = (p.x as f32).clamp(w / 2.0, aw - w / 2.0);
                            ed.pos = Pos { x: cx / aw, y: (p.y as f32 / ah).clamp(0.0, 1.0), ..ed.pos };
                        }
                        ed.drag = Some((grab.unwrap_or(Grab::Move), p, ed.pos));
                    }
                });
                SetCapture(hwnd);
                changed(false);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let p = point(lp);
                let moved = ED.with(|e| {
                    let mut g = e.borrow_mut();
                    let ed = g.as_mut()?;
                    ed.drag?;
                    let before = ed.pos;
                    ed.dragged(p);
                    Some(before != ed.pos)
                });
                if moved == Some(true) {
                    changed(false);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                ED.with(|e| {
                    if let Some(ed) = e.borrow_mut().as_mut() {
                        ed.drag = None;
                        ed.snap = (false, false);
                    }
                });
                let _ = ReleaseCapture();
                paint();
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let _ = ScreenToClient(hwnd, &mut p);
                let (grab, chip) = ED.with(|e| {
                    e.borrow().as_ref().map_or((None, false), |ed| (ed.drag.map(|d| d.0).or(ed.grab_at(p.x, p.y)), ed.drag.is_none() && ed.chip_at(p.x, p.y).is_some()))
                });
                let id = match grab {
                    _ if chip => IDC_HAND,
                    Some(Grab::Left | Grab::Right) => IDC_SIZEWE,
                    Some(Grab::Move) => IDC_SIZEALL,
                    None => IDC_ARROW,
                };
                SetCursor(LoadCursorW(None, id).ok());
                LRESULT(1)
            }
            WM_LBUTTONDBLCLK | WM_RBUTTONUP => {
                close(true);
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let key = VIRTUAL_KEY(wp.0 as u16);
                let chip = match key {
                    VK_RETURN => {
                        close(true);
                        None
                    }
                    VK_ESCAPE => {
                        close(false);
                        None
                    }
                    VK_1 | VK_NUMPAD1 => Some(Chip::Layout(0)),
                    VK_2 | VK_NUMPAD2 => Some(Chip::Layout(1)),
                    VK_3 | VK_NUMPAD3 => Some(Chip::Layout(2)),
                    VK_4 | VK_NUMPAD4 => Some(Chip::Layout(3)),
                    VK_5 | VK_NUMPAD5 => Some(Chip::Layout(4)),
                    VK_O => Some(Chip::Order),
                    VK_E => Some(Chip::Extra),
                    VK_OEM_PLUS | VK_ADD => Some(Chip::More),
                    VK_OEM_MINUS | VK_SUBTRACT => Some(Chip::Less),
                    _ => None,
                };
                if let Some(chip) = chip {
                    ED.with(|e| {
                        if let Some(ed) = e.borrow_mut().as_mut() {
                            ed.press(chip);
                        }
                    });
                    changed(false);
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                // Another window came forward: keep what was set and get out of the way.
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    let _ = PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            WM_APP => {
                if GetForegroundWindow() != hwnd {
                    close(true);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Redraws the layer and tells the app the new position.
fn changed(finished: bool) {
    paint();
    let cb = ED.with(|e| e.borrow().as_ref().map(|ed| (ed.on_change, ed.pos)));
    if let Some((f, pos)) = cb {
        f(pos, finished);
    }
}

//! Renderer: draws the blocks the styles produce into a transparent bitmap with
//! DirectWrite and pushes it to the desktop with `UpdateLayeredWindow`.
//!
//! Direct2D is not used: even in software mode it loads Direct3D and the WARP
//! rasterizer and holds ~3 MB of memory. Instead we draw glyphs straight onto
//! DirectWrite's GDI bitmap target.
//!
//! That target has no alpha channel, so the color channels are used as coverage
//! masks: green = text opacity, red = shadow opacity. Text drawn over the shadow
//! erases the red by itself ("overprint"). When drawing is done the two masks are
//! turned into real color and premultiplied alpha.
//!
//! On every frame the window is only as big as the area the text covers; if it matches
//! the previous frame nothing is drawn at all.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::{implement, Ref, Result, BOOL, HSTRING, IUnknown};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

use crate::desktop::WallSample;
use crate::media::Cover;
use crate::paint::{self, Composer, Look, Panel, WallBlur};
use crate::settings::Settings;
use crate::styles::{split_units, Align, Block, Fx, Measure, Role, Shape, ShapeKind, Split};

/// Position of a unit (letter/word) within the text box, and its own layout.
#[derive(Clone)]
struct UnitBox {
    layout: Option<IDWriteTextLayout>,
    /// Position in the block's text (UTF-16).
    start: usize,
    len: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// Laid-out text and unit boxes (kept in a cache).
struct Laid {
    layout: IDWriteTextLayout,
    left: f32,
    top: f32,
    w: f32,
    h: f32,
    chars: Option<Vec<UnitBox>>,
    words: Option<Vec<UnitBox>>,
    /// Frame it was last used in.
    used: u64,
}

type Key = (String, Role, u32, Align);

/// Canvas: DirectWrite's bitmap target and its DIB pixels.
struct Canvas {
    target: IDWriteBitmapRenderTarget,
    dc: HDC,
    bits: *mut u8,
    /// Row stride (bytes); negative for a bottom-up DIB.
    stride: isize,
    w: i32,
    h: i32,
}

impl Canvas {
    /// Start of row `row`.
    unsafe fn row(&self, row: i32) -> *mut u8 {
        unsafe {
            if self.stride >= 0 {
                self.bits.offset(self.stride * row as isize)
            } else {
                self.bits.offset(-self.stride * (self.h - 1 - row) as isize)
            }
        }
    }
}

/// DirectWrite text renderer: puts the glyphs of a layout onto the bitmap target.
#[implement(IDWriteTextRenderer)]
struct Renderer {
    target: IDWriteBitmapRenderTarget,
    params: IDWriteRenderingParams,
    ink: Arc<AtomicU32>,
    /// t for each UTF-16 unit of the layout being drawn (spread mode); empty means one color.
    tmap: Arc<Mutex<Vec<u8>>>,
}
// COM wants Send + Sync; the renderer is only ever used on the window thread.
unsafe impl Send for Renderer {}
unsafe impl Sync for Renderer {}

impl IDWritePixelSnapping_Impl for Renderer_Impl {
    fn IsPixelSnappingDisabled(&self, _: *const c_void) -> Result<BOOL> {
        // Subpixel positions for smooth animation.
        Ok(true.into())
    }
    fn GetCurrentTransform(&self, _: *const c_void, t: *mut DWRITE_MATRIX) -> Result<()> {
        unsafe { self.target.GetCurrentTransform(t) }
    }
    fn GetPixelsPerDip(&self, _: *const c_void) -> Result<f32> {
        Ok(1.0)
    }
}

impl IDWriteTextRenderer_Impl for Renderer_Impl {
    fn DrawGlyphRun(
        &self,
        _: *const c_void,
        x: f32,
        y: f32,
        mode: DWRITE_MEASURING_MODE,
        run: *const DWRITE_GLYPH_RUN,
        desc: *const DWRITE_GLYPH_RUN_DESCRIPTION,
        _: Ref<IUnknown>,
    ) -> Result<()> {
        let ink = self.ink.load(Ordering::Relaxed);
        let g = (ink >> 8) & 0xff;
        let tmap = self.tmap.lock().unwrap();
        unsafe {
            if g == 0 || tmap.is_empty() || desc.is_null() || (*desc).clusterMap.is_null() {
                return self.target.DrawGlyphRun(x, y, mode, run, &self.params, COLORREF(ink), None);
            }
            // Spread: split the glyph run into sub-runs that each carry a single t.
            let (r, d) = (&*run, &*desc);
            let n = r.glyphCount as usize;
            let mut glyph_t = vec![u8::MAX; n];
            let cmap = std::slice::from_raw_parts(d.clusterMap, d.stringLength as usize);
            for (i, &gi) in cmap.iter().enumerate() {
                let gi = gi as usize;
                if gi < n && glyph_t[gi] == u8::MAX {
                    glyph_t[gi] = tmap.get(d.textPosition as usize + i).copied().unwrap_or(0);
                }
            }
            for i in 0..n {
                if glyph_t[i] == u8::MAX {
                    glyph_t[i] = if i > 0 { glyph_t[i - 1] } else { 0 };
                }
            }
            let dir = if r.bidiLevel & 1 == 1 { -1.0 } else { 1.0 };
            let (mut start, mut pen) = (0usize, x);
            while start < n {
                let t = glyph_t[start];
                let mut end = start + 1;
                while end < n && glyph_t[end] == t {
                    end += 1;
                }
                // Bitwise copy: fontFace is ManuallyDrop, ownership does not change.
                let mut sub: DWRITE_GLYPH_RUN = std::ptr::read(r);
                sub.glyphCount = (end - start) as u32;
                sub.glyphIndices = r.glyphIndices.add(start);
                if !r.glyphAdvances.is_null() {
                    sub.glyphAdvances = r.glyphAdvances.add(start);
                }
                if !r.glyphOffsets.is_null() {
                    sub.glyphOffsets = r.glyphOffsets.add(start);
                }
                let b = (g * t as u32 + 127) / 255;
                self.target.DrawGlyphRun(pen, y, mode, &sub, &self.params, COLORREF(ink | (b << 16)), None)?;
                if !r.glyphAdvances.is_null() {
                    for k in start..end {
                        pen += dir * *r.glyphAdvances.add(k);
                    }
                }
                start = end;
            }
            Ok(())
        }
    }
    fn DrawUnderline(&self, _: *const c_void, _: f32, _: f32, _: *const DWRITE_UNDERLINE, _: Ref<IUnknown>) -> Result<()> {
        Ok(())
    }
    fn DrawStrikethrough(&self, _: *const c_void, _: f32, _: f32, _: *const DWRITE_STRIKETHROUGH, _: Ref<IUnknown>) -> Result<()> {
        Ok(())
    }
    fn DrawInlineObject(&self, _: *const c_void, _: f32, _: f32, _: Ref<IDWriteInlineObject>, _: BOOL, _: BOOL, _: Ref<IUnknown>) -> Result<()> {
        Ok(())
    }
}

pub struct Overlay {
    hwnd: HWND,
    dw: IDWriteFactory,
    /// [Main, Next]: wrapping, aligned within the box.
    fmt: [IDWriteTextFormat; 2],
    /// [Main, Next]: non-wrapping, left-aligned (for laying out a single unit).
    unit_fmt: [IDWriteTextFormat; 2],
    canvas: Canvas,
    /// In the scattered layout each text sits in its own small layered window
    /// (instead of one screen-sized canvas): (window, visible).
    pieces: Vec<(HWND, bool)>,
    /// The painted glass panel, kept until it moves or the wallpaper changes.
    panel_layer: Option<paint::PanelLayer>,
    /// Whether the main window is empty (1x1 transparent) in the scattered layout.
    main_blank: bool,
    renderer: IDWriteTextRenderer,
    ink: Arc<AtomicU32>,
    tmap: Arc<Mutex<Vec<u8>>>,
    cache: HashMap<Key, Laid>,
    /// Frame counter (for dropping layouts not used lately).
    frame: u64,
    /// Frames in a row the canvas has been much larger than needed, or nothing was shown.
    oversized: u32,
    blank: u32,
    last_sig: u64,
    look: Look,
    composer: Composer,
    /// Where the colors come from ("palette" | "cover" | "auto"), and the album cover.
    color_src: String,
    cover: Option<Arc<Cover>>,
    /// Automatic colors: whether the text is dark at the moment (kept near the middle).
    auto_dark: bool,
    /// Wallpaper copy, and its blurred version for glass and automatic colors.
    wall: Option<Arc<WallSample>>,
    wall_blur: Option<WallBlur>,
    /// Text coverage of the region being painted, kept for glass letters.
    mask: Vec<u8>,
    /// The glass panel as drawn (fixed to the text area; only its opacity eases), and
    /// whether it is still fading.
    panel: Option<Panel>,
    panel_moving: bool,
    /// Text area from the settings: (anchor_x, anchor_y, width, next line, previous line).
    text_area: (f32, f32, f32, bool, bool),
    /// Continuous clock (s), for the rainbow flow.
    time: f32,
    last_time: f32,
    /// Candidates for random fonts; if empty, the single font from the settings everywhere.
    fonts: Vec<HSTRING>,
    /// Whether the font changes per word (otherwise per line).
    font_per_word: bool,
    pub scale: f32,
    /// Screen the lyrics show on (for fullscreen detection).
    pub monitor: HMONITOR,
    /// Work area (x, y, w, h) in pixels.
    pub area: (f32, f32, f32, f32),
    /// All screens together (x, y, w, h).
    desktop: (f32, f32, f32, f32),
}

fn role_idx(r: Role) -> usize {
    match r {
        Role::Main => 0,
        Role::Next => 1,
    }
}

fn dw_align(a: Align) -> DWRITE_TEXT_ALIGNMENT {
    match a {
        Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
        Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
        Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
    }
}

/// Finds the DIB of the bitmap target.
unsafe fn dib_of(target: &IDWriteBitmapRenderTarget) -> Result<(HDC, *mut u8, isize, i32, i32)> {
    unsafe {
        let dc = target.GetMemoryDC();
        let bmp = GetCurrentObject(dc, OBJ_BITMAP);
        let mut ds = DIBSECTION::default();
        if GetObjectW(bmp, std::mem::size_of::<DIBSECTION>() as i32, Some(&mut ds as *mut _ as *mut c_void)) == 0
            || ds.dsBm.bmBits.is_null()
            || ds.dsBm.bmBitsPixel != 32
        {
            return Err(E_FAIL.into());
        }
        let stride = ds.dsBm.bmWidthBytes as isize;
        let bits = ds.dsBm.bmBits as *mut u8;
        // Test the row direction without trusting GetObject: set a pixel at (0,0) and look at the start of memory.
        let _ = GdiFlush();
        let first = *(bits as *const u32);
        SetPixel(dc, 0, 0, COLORREF(0x0001_0203));
        let _ = GdiFlush();
        let top_down = *(bits as *const u32) & 0x00ff_ffff == 0x0003_0201;
        *(bits as *mut u32) = first;
        if !top_down {
            SetPixel(dc, 0, 0, COLORREF(0));
        }
        Ok((dc, bits, if top_down { stride } else { -stride }, ds.dsBm.bmWidth, ds.dsBm.bmHeight))
    }
}

fn to_dw(m: &Matrix3x2) -> DWRITE_MATRIX {
    DWRITE_MATRIX { m11: m.m11, m12: m.m12, m21: m.m21, m22: m.m22, dx: m.m31, dy: m.m32 }
}

/// Coverage mask colors: green = text, red = shadow.
fn ink(text: f32, shadow: f32) -> u32 {
    let g = (text.clamp(0.0, 1.0) * 255.0).round() as u32;
    let r = (shadow.clamp(0.0, 1.0) * 255.0).round() as u32;
    r | (g << 8)
}

impl Overlay {
    pub fn new(hwnd: HWND, s: &Settings) -> Result<Self> {
        unsafe {
            // The chosen screen (or the primary one) and its scale.
            let mons = monitors();
            let mon = mons.get(s.monitor as usize).or(mons.first()).copied();
            let (hmon, work) = match mon {
                Some(m) => (m.handle, m.work),
                None => {
                    let mut work = RECT::default();
                    SystemParametersInfoW(
                        SPI_GETWORKAREA,
                        0,
                        Some(&mut work as *mut _ as *mut _),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    )?;
                    (HMONITOR::default(), work)
                }
            };
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let scale = dx.max(96) as f32 / 96.0;

            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let target = dw.GetGdiInterop()?.CreateBitmapRenderTarget(None, 64, 64)?;
            target.SetPixelsPerDip(1.0)?;
            // No ClearType on a transparent surface; grayscale antialiasing.
            if let Ok(t1) = windows::core::Interface::cast::<IDWriteBitmapRenderTarget1>(&target) {
                let _ = t1.SetTextAntialiasMode(DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            }
            // Linear blending (gamma 1, no contrast): channel values are the coverage itself.
            let params = dw.CreateCustomRenderingParams(1.0, 0.0, 0.0, DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC)?;
            let (dc, bits, stride, w, h) = dib_of(&target)?;
            let ink_cell = Arc::new(AtomicU32::new(0));
            let tmap = Arc::new(Mutex::new(Vec::new()));
            let renderer: IDWriteTextRenderer = Renderer { target: target.clone(), params, ink: ink_cell.clone(), tmap: tmap.clone() }.into();

            let family = HSTRING::from(s.font_family.as_str());
            let locale = HSTRING::from("tr-tr");
            let mk = |weight: u16, px: f32, wrap: bool| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(
                    &family,
                    None,
                    DWRITE_FONT_WEIGHT(weight as i32),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    px,
                    &locale,
                )?;
                f.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
                Ok(f)
            };
            let main_px = s.size * scale;
            let next_px = s.size * 0.6 * scale;
            let next_w = s.font_weight.min(400);
            let fmt = [mk(s.font_weight, main_px, true)?, mk(next_w, next_px, true)?];
            let unit_fmt = [mk(s.font_weight, main_px, false)?, mk(next_w, next_px, false)?];

            let fonts: Vec<HSTRING> = match s.font_mode.as_str() {
                "secili" => s.fonts.iter().map(|f| HSTRING::from(f.as_str())).collect(),
                "rastgele" => usable_fonts(&dw).iter().map(|f| HSTRING::from(f.as_str())).collect(),
                _ => Vec::new(),
            };
            Ok(Self {
                hwnd,
                dw,
                fmt,
                unit_fmt,
                canvas: Canvas { target, dc, bits, stride, w, h },
                pieces: Vec::new(),
                panel_layer: None,
                main_blank: false,
                renderer,
                ink: ink_cell,
                tmap,
                cache: HashMap::new(),
                desktop: (
                    GetSystemMetrics(SM_XVIRTUALSCREEN) as f32,
                    GetSystemMetrics(SM_YVIRTUALSCREEN) as f32,
                    GetSystemMetrics(SM_CXVIRTUALSCREEN) as f32,
                    GetSystemMetrics(SM_CYVIRTUALSCREEN) as f32,
                ),
                frame: 0,
                oversized: 0,
                blank: 0,
                last_sig: 0,
                look: Look::from(s),
                composer: Composer::default(),
                color_src: s.color_source.clone(),
                cover: None,
                auto_dark: false,
                wall: None,
                wall_blur: None,
                mask: Vec::new(),
                panel: None,
                panel_moving: false,
                text_area: (s.anchor_x, s.anchor_y, s.width, s.show_next, s.show_prev),
                time: 0.0,
                last_time: 0.0,
                fonts,
                font_per_word: s.font_unit == "kelime",
                scale,
                monitor: hmon,
                area: (
                    work.left as f32,
                    work.top as f32,
                    (work.right - work.left) as f32,
                    (work.bottom - work.top) as f32,
                ),
            })
        }
    }

    fn laid(&mut self, text: &str, role: Role, w: f32, align: Align) -> Option<&mut Laid> {
        let key: Key = (text.to_string(), role, w.round() as u32, align);
        if !self.cache.contains_key(&key) {
            // Each layout takes tens of kilobytes (letters have their own): keep the recent ones.
            if self.cache.len() >= 24 {
                let old = self.frame.saturating_sub(30);
                self.cache.retain(|_, l| l.used >= old);
            }
            let wide: Vec<u16> = text.encode_utf16().collect();
            unsafe {
                let layout = self.dw.CreateTextLayout(&wide, &self.fmt[role_idx(role)], w.max(1.0), 100_000.0).ok()?;
                let _ = layout.SetTextAlignment(dw_align(align));
                for (start, len, f) in self.font_runs(text) {
                    let _ = layout.SetFontFamilyName(&self.fonts[f], DWRITE_TEXT_RANGE { startPosition: start, length: len });
                }
                let mut m = DWRITE_TEXT_METRICS::default();
                layout.GetMetrics(&mut m).ok()?;
                self.cache.insert(
                    key.clone(),
                    Laid { layout, left: m.left, top: m.top, w: m.width, h: m.height, chars: None, words: None, used: 0 },
                );
            }
        }
        let frame = self.frame;
        let l = self.cache.get_mut(&key)?;
        l.used = frame;
        Some(l)
    }

    /// Font runs of the text: (utf16 start, length, index into `fonts`).
    /// Derived from the text: the same line always comes in the same font.
    fn font_runs(&self, text: &str) -> Vec<(u32, u32, usize)> {
        let n = self.fonts.len() as u64;
        if n == 0 {
            return Vec::new();
        }
        let key = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        let pick = |k: u64| (paint::mix(key ^ k.wrapping_mul(0x9e37_79b9_7f4a_7c15)) % n) as usize;
        if !self.font_per_word {
            let len = text.encode_utf16().count() as u32;
            return vec![(0, len, pick(0))];
        }
        let mut prev = usize::MAX;
        split_units(text, Split::Words)
            .into_iter()
            .enumerate()
            .map(|(k, (start, len, _))| {
                let mut f = pick(k as u64 + 1);
                if n > 1 && f == prev {
                    f = (f + 1) % n as usize;
                }
                prev = f;
                (start, len, f)
            })
            .collect()
    }

    /// Changes the color and effect settings (without rebuilding).
    pub fn set_look(&mut self, s: &Settings) {
        let blur = self.look.blur_radius();
        self.look = Look::from(s);
        self.panel_layer = None;
        if self.look.blur_radius() != blur {
            self.wall_blur = None;
        }
        self.text_area = (s.anchor_x, s.anchor_y, s.width, s.show_next, s.show_prev);
        self.color_src = s.color_source.clone();
        self.apply_palette();
        self.last_sig = 0;
    }

    /// Album cover of the playing song (its colors are used when the color source is "cover").
    pub fn set_cover(&mut self, cover: Option<Arc<Cover>>) {
        let same = match (&cover, &self.cover) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.cover = cover;
            self.apply_palette();
            self.last_sig = 0;
        }
    }

    /// Whether glass or automatic colors need a copy of the wallpaper.
    pub fn wants_wall(&self) -> bool {
        self.look.theme.is_some() || self.look.panel.is_some() || self.color_src == "auto"
    }

    /// New wallpaper copy (or none).
    pub fn set_wall(&mut self, wall: Option<Arc<WallSample>>) {
        let same = match (&wall, &self.wall) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.wall = wall;
            self.wall_blur = None;
            self.panel_layer = None;
            self.last_sig = 0;
        }
    }

    fn apply_palette(&mut self) {
        if self.color_src == "cover" {
            if let Some(c) = &self.cover {
                self.look.palette = c.palette.clone();
            }
        }
    }

    /// The blurred wallpaper copy (made when first needed).
    fn blur(&mut self) -> Option<&WallBlur> {
        let r = self.look.blur_radius().unwrap_or(2);
        if self.wall_blur.as_ref().is_none_or(|b| b.radius != r) {
            self.panel_layer = None;
            self.wall_blur = self.wall.as_ref().map(|w| WallBlur::new(w, r));
        }
        self.wall_blur.as_ref()
    }

    /// Automatic colors from what lies behind the box (x0, y0, x1, y1), screen pixels.
    fn auto_colors(&mut self, area: (f32, f32, f32, f32)) {
        if self.color_src != "auto" {
            return;
        }
        let theme = self.look.panel;
        let Some(b) = self.blur() else { return };
        let mut bg = b.mean(area);
        if let Some(t) = theme {
            for i in 0..3 {
                bg[i] = bg[i] * (1.0 - t.tint_a) + t.tint[i] * t.tint_a;
            }
        }
        let (pal, dark) = paint::auto_palette(bg, self.auto_dark);
        self.auto_dark = dark;
        self.look.palette = pal;
    }

    /// How far the arc moves the ends of a line of width `lw` (pixels).
    fn arc_grow(&self, b: &Block, lw: f32) -> f32 {
        if b.fx.bend != 0.0 {
            // Sagitta of the arc (the ends move this far off the straight line).
            let k = b.fx.bend.abs();
            let phi = (lw * 0.5 * k).min(std::f32::consts::PI);
            return (1.0 - phi.cos()) / k + 0.1 * lw * phi.min(1.0);
        }
        if b.role == Role::Main { self.look.curve.abs() * 0.13 * lw } else { 0.0 }
    }

    /// Screen box a block may paint in: its text box (x, y, w, h) bent, scaled and turned
    /// around its middle, plus `pad` (letter motion, shadow, glow).
    fn block_region(&self, b: &Block, (x, y, w, h): (f32, f32, f32, f32), pad: f32) -> (f32, f32, f32, f32) {
        let arc = self.arc_grow(b, w);
        let k = b.fx.scale.max(1.0);
        // Bent letters lean over the ends by up to half their height.
        let (hw, hh) = ((w * 0.5 + if arc > 0.0 { h * 0.5 } else { 0.0 }) * k, (h * 0.5 + arc) * k);
        let (sn, cs) = b.fx.rot.to_radians().sin_cos();
        let (ex, ey) = (cs.abs() * hw + sn.abs() * hh + pad * k, sn.abs() * hw + cs.abs() * hh + pad * k);
        let (cx, cy) = (x + w * 0.5, y + h * 0.5);
        (cx - ex, cy - ey, cx + ex, cy + ey)
    }

    /// How far above its box a bent line reaches (pixels).
    fn arc_rise(&self, b: &Block, lw: f32) -> f32 {
        if b.fx.bend != 0.0 {
            return self.arc_grow(b, lw);
        }
        if b.role == Role::Main { self.look.curve.abs() * 0.125 * lw } else { 0.0 }
    }

    /// Whether the color changes by itself (needs continuous drawing).
    pub fn animates(&self) -> bool {
        self.look.animates() || self.panel_moving
    }

    /// Draws the blocks. Does nothing if the image matches the previous frame.
    /// `time`: continuous clock (s), for the rainbow flow.
    pub fn draw(&mut self, blocks: &[Block], shapes: &[Shape], time: f32) -> Result<()> {
        self.frame += 1;
        // Nothing on screen for a while (paused, no lyrics): give the drawing memory back.
        self.blank = if blocks.is_empty() && shapes.is_empty() { self.blank.saturating_add(1) } else { 0 };
        if self.blank == 50 {
            self.cache.clear();
            self.composer.release();
            self.panel_layer = None;
            self.mask = Vec::new();
            self.resize_canvas(64, 64)?;
        }
        self.last_time = self.time;
        self.time = time;
        let mut sig = signature(blocks) ^ shape_signature(shapes);
        if self.look.animates() || self.panel_moving {
            sig ^= ((time * 30.0) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        if sig == self.last_sig {
            return Ok(());
        }
        self.last_sig = sig;
        if self.look.layered {
            return self.draw_pieces(blocks);
        }
        self.hide_pieces(0);
        self.main_blank = false;
        let (bx, by, bw, bh) = self.render(blocks, shapes)?;

        // Push to the desktop.
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let screen = GetDC(None);
            let r = UpdateLayeredWindow(
                self.hwnd,
                Some(screen),
                Some(&POINT { x: bx, y: by }),
                Some(&SIZE { cx: bw, cy: bh }),
                Some(self.canvas.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen);
            r
        }
    }

    /// Scattered layout: each piece goes to its own window; unused ones are hidden.
    fn draw_pieces(&mut self, blocks: &[Block]) -> Result<()> {
        if !self.main_blank {
            self.ensure_canvas(1, 1)?;
            unsafe {
                std::ptr::write_bytes(self.canvas.row(0), 0, 4);
            }
            self.present(self.hwnd, (self.area.0 as i32, self.area.1 as i32, 1, 1))?;
            self.main_blank = true;
        }
        let mut n = 0;
        self.render_pieces(blocks, &mut |ov, rect| {
            let hwnd = match ov.pieces.get(n) {
                Some(&(h, _)) => h,
                None => {
                    let h = new_piece_window()?;
                    ov.pieces.push((h, false));
                    h
                }
            };
            ov.present(hwnd, rect)?;
            if !ov.pieces[n].1 {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                crate::game::place(hwnd);
                ov.pieces[n].1 = true;
            }
            n += 1;
            Ok(())
        })?;
        self.hide_pieces(n);
        Ok(())
    }

    /// Puts the main window and the pieces at their level (desktop, or above a game).
    pub fn place(&self) {
        crate::game::place(self.hwnd);
        for (h, _) in &self.pieces {
            crate::game::place(*h);
        }
    }

    fn hide_pieces(&mut self, from: usize) {
        for p in self.pieces.iter_mut().skip(from) {
            if p.1 {
                unsafe {
                    let _ = ShowWindow(p.0, SW_HIDE);
                }
                p.1 = false;
            }
        }
    }

    /// Pushes the top-left (w, h) part of the canvas to a window; `rect` is the screen position and size.
    fn present(&self, hwnd: HWND, (x, y, w, h): (i32, i32, i32, i32)) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&POINT { x, y }),
                Some(&SIZE { cx: w, cy: h }),
                Some(self.canvas.dc),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    /// In the scattered layout, draws and paints the blocks one at a time in the canvas corner;
    /// `emit(screen position and size)` is called as each piece is ready. The canvas is only
    /// as big as the largest piece.
    fn render_pieces(&mut self, blocks: &[Block], emit: &mut dyn FnMut(&mut Self, (i32, i32, i32, i32)) -> Result<()>) -> Result<()> {
        let font_px = self.fmt_px(Role::Main);
        let pad = 0.6 * font_px + 4.0 * self.scale + self.look.glow_reach(font_px);
        // Color gradients span all of the text: first the total text area.
        let mut tb: Option<(f32, f32, f32, f32)> = None;
        let mut regions = Vec::with_capacity(blocks.len());
        for b in blocks {
            let Some(l) = self.laid(&b.text, b.role, b.w, b.align) else {
                regions.push(None);
                continue;
            };
            let (lw, lh) = (l.w, l.h);
            let (x0, y0) = (b.x + l.left + b.fx.dx, b.y + l.top + b.fx.dy);
            if b.fx.alpha > 0.003 {
                let t = (x0, y0, x0 + lw, y0 + lh);
                tb = Some(match tb {
                    None => t,
                    Some(a) => (a.0.min(t.0), a.1.min(t.1), a.2.max(t.2), a.3.max(t.3)),
                });
            }
            regions.push(Some(self.block_region(b, (x0, y0, lw, lh), pad)));
        }
        self.blur();
        let tb = tb.unwrap_or_default();
        // Painted main blocks (block index, screen region, rotation center, pixels): copies are
        // stamped from these, rotated, instead of being drawn and painted from scratch.
        let mut layers: Vec<(usize, (i32, i32, i32, i32), (f32, f32), Vec<u8>)> = Vec::new();
        let mut biggest = (1, 1);
        for (j, (b, r)) in blocks.iter().zip(&regions).enumerate() {
            let Some(r) = *r else { continue };
            if b.fx.alpha <= 0.003 {
                continue;
            }
            let center = self.rot_center(b, 0, 0);
            if let Some((i, reg, src_c, px)) = layers.iter().find(|(i, ..)| is_copy(&blocks[*i], b)) {
                let deg = b.fx.rot - blocks[*i].fx.rot;
                let (x0, y0, x1, y1) = rotated_bounds(*reg, *src_c, center, deg);
                let (w, h) = (x1 - x0, y1 - y0);
                if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
                    continue;
                }
                self.ensure_canvas(w, h)?;
                self.clear_canvas(w, h);
                self.blit_rotated(px, *reg, *src_c, (center.0 - x0 as f32, center.1 - y0 as f32), deg, w, h);
                biggest = (biggest.0.max(w), biggest.1.max(h));
                emit(self, (x0, y0, w, h))?;
                continue;
            }
            let (x0, y0) = (r.0.floor() as i32, r.1.floor() as i32);
            let (w, h) = (((r.2.ceil() as i32) - x0).clamp(1, 8192), ((r.3.ceil() as i32) - y0).clamp(1, 8192));
            self.ensure_canvas(w, h)?;
            self.clear_canvas(w, h);
            self.auto_colors(r);
            self.draw_block(b, -(x0 as f32), -(y0 as f32));
            let local = (tb.0 - x0 as f32, tb.1 - y0 as f32, (tb.2 - tb.0).max(1.0), (tb.3 - tb.1).max(1.0));
            unsafe {
                let mut rows: Vec<&mut [u8]> = (0..h).map(|y| std::slice::from_raw_parts_mut(self.canvas.row(y), w as usize * 4)).collect();
                self.keep_mask(&rows, w as usize);
                self.composer.compose(&self.look, &mut rows, w as usize, local, self.time, font_px);
                if let Some(t) = self.look.theme {
                    self.composer.glass_text(&t, &mut rows, &self.mask, w as usize, (x0 as f32, y0 as f32), self.wall_blur.as_ref(), font_px);
                }
                if b.role == Role::Main && blocks[j + 1..].iter().any(|o| is_copy(b, o)) {
                    if let Some((reg, px)) = crop_layer(&rows, w as usize, (x0, y0)) {
                        layers.push((j, reg, center, px));
                    }
                }
            }
            biggest = (biggest.0.max(w), biggest.1.max(h));
            emit(self, (x0, y0, w, h))?;
        }
        // Shrink the canvas if it grew very large earlier (e.g. on a non-scattered frame).
        let (cw, ch) = (self.canvas.w as i64, self.canvas.h as i64);
        let need = (biggest.0 as i64 * 5 / 4, biggest.1 as i64 * 5 / 4);
        if cw * ch > 3 * need.0 * need.1 && cw * ch > 512 * 512 {
            self.resize_canvas(need.0 as i32, need.1 as i32)?;
        }
        Ok(())
    }

    fn clear_canvas(&mut self, w: i32, h: i32) {
        unsafe {
            for y in 0..h {
                std::ptr::write_bytes(self.canvas.row(y), 0, w as usize * 4);
            }
        }
    }

    /// For development: draws the frame and returns (x, y, width, height, premultiplied BGRA pixels).
    pub fn snapshot(&mut self, blocks: &[Block], shapes: &[Shape], time: f32) -> Result<(i32, i32, i32, i32, Vec<u8>)> {
        self.last_time = self.time;
        self.time = time;
        if self.look.layered {
            // Merge the pieces into one image (premultiplied "over").
            let mut parts: Vec<((i32, i32, i32, i32), Vec<u8>)> = Vec::new();
            self.render_pieces(blocks, &mut |ov, (x, y, w, h)| {
                let mut px = Vec::with_capacity((w * h * 4) as usize);
                for row in 0..h {
                    px.extend_from_slice(unsafe { std::slice::from_raw_parts(ov.canvas.row(row), w as usize * 4) });
                }
                parts.push(((x, y, w, h), px));
                Ok(())
            })?;
            let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
            for ((x, y, w, h), _) in &parts {
                (x0, y0, x1, y1) = (x0.min(*x), y0.min(*y), x1.max(x + w), y1.max(y + h));
            }
            if parts.is_empty() {
                return Ok((0, 0, 1, 1, vec![0; 4]));
            }
            let (bw, bh) = (x1 - x0, y1 - y0);
            let mut out = vec![0u8; (bw * bh * 4) as usize];
            for ((x, y, w, h), px) in &parts {
                for r in 0..*h {
                    for c in 0..*w {
                        let s = &px[((r * w + c) * 4) as usize..][..4];
                        if s[3] == 0 {
                            continue;
                        }
                        let d = &mut out[(((y - y0 + r) * bw + (x - x0 + c)) * 4) as usize..][..4];
                        let keep = 255 - s[3] as u32;
                        for i in 0..4 {
                            d[i] = (s[i] as u32 + (d[i] as u32 * keep + 127) / 255).min(255) as u8;
                        }
                    }
                }
            }
            return Ok((x0, y0, bw, bh, out));
        }
        let (bx, by, bw, bh) = self.render(blocks, shapes)?;
        let mut px = Vec::with_capacity((bw * bh * 4) as usize);
        unsafe {
            for row in 0..bh {
                px.extend_from_slice(std::slice::from_raw_parts(self.canvas.row(row), (bw * 4) as usize));
            }
        }
        Ok((bx, by, bw, bh, px))
    }

    /// Draws the blocks onto the canvas; returns the region used (screen coordinates).
    fn render(&mut self, blocks: &[Block], shapes: &[Shape]) -> Result<(i32, i32, i32, i32)> {
        // 1) Bounding box (screen pixels).
        let font_px = self.fmt_px(Role::Main);
        let pad = 0.6 * font_px + 4.0 * self.scale + self.look.glow_reach(font_px);
        let mut bb: Option<(f32, f32, f32, f32)> = None;
        // Area the text itself covers (gradient/rainbow spread over this).
        let mut tb: Option<(f32, f32, f32, f32)> = None;
        // Padded box of each block: painting happens only inside these.
        let mut regions: Vec<(f32, f32, f32, f32)> = Vec::new();
        // For layered painting: the region of each block (in block order).
        let mut block_regions: Vec<Option<(f32, f32, f32, f32)>> = Vec::with_capacity(blocks.len());
        for b in blocks {
            let Some(l) = self.laid(&b.text, b.role, b.w, b.align) else {
                block_regions.push(None);
                continue;
            };
            let (lw, lh) = (l.w, l.h);
            let (x0, y0) = (b.x + l.left + b.fx.dx, b.y + l.top + b.fx.dy);
            let r = self.block_region(b, (x0, y0, lw, lh), pad);
            if b.fx.alpha > 0.003 {
                let t = (x0, y0 - self.arc_rise(b, lw), x0 + lw, y0 + lh);
                tb = Some(match tb {
                    None => t,
                    Some(a) => (a.0.min(t.0), a.1.min(t.1), a.2.max(t.2), a.3.max(t.3)),
                });
            }
            regions.push(r);
            block_regions.push(Some(r));
            bb = Some(match bb {
                None => r,
                Some(a) => (a.0.min(r.0), a.1.min(r.1), a.2.max(r.2), a.3.max(r.3)),
            });
        }
        // Shapes: the progress line (it glows like the text) and the cover.
        for sh in shapes.iter().filter(|s| s.alpha > 0.003) {
            let m = match sh.kind {
                ShapeKind::Bar(_) => self.look.glow_reach(font_px) + 4.0 * self.scale,
                ShapeKind::Cover => 2.0,
            };
            let r = (sh.x - m, sh.y - m, sh.x + sh.w + m, sh.y + sh.h + m);
            regions.push(r);
            bb = Some(match bb {
                None => r,
                Some(a) => (a.0.min(r.0), a.1.min(r.1), a.2.max(r.2), a.3.max(r.3)),
            });
        }
        // Glass panel: fixed to the text area (it does not follow each line's size).
        let panel = self.update_panel(blocks);
        if let Some(p) = panel {
            let r = p.bounds();
            regions.push(r);
            bb = Some(match bb {
                None => r,
                Some(a) => (a.0.min(r.0), a.1.min(r.1), a.2.max(r.2), a.3.max(r.3)),
            });
        }
        self.blur();
        if let Some(t) = tb {
            self.auto_colors(t);
        }
        let scale = self.scale;
        // Nothing is seen outside the screens (but ink there still glows a little into view).
        let m = self.look.glow_reach(font_px) + 2.0;
        let (sx, sy, sw, sh) = self.desktop;
        let bb = bb
            .map(|(x0, y0, x1, y1)| (x0.max(sx - m), y0.max(sy - m), x1.min(sx + sw + m), y1.min(sy + sh + m)))
            .filter(|(x0, y0, x1, y1)| x1 > x0 && y1 > y0);
        let (bx, by, bw, bh) = match bb {
            Some((x0, y0, x1, y1)) => (x0.floor() as i32, y0.floor() as i32, (x1 - x0).ceil() as i32, (y1 - y0).ceil() as i32),
            // Empty frame: 1x1 transparent.
            None => (self.area.0 as i32, self.area.1 as i32, 1, 1),
        };
        let (bw, bh) = (bw.clamp(1, 16384), bh.clamp(1, 16384));

        // 2) Fit the canvas, clear the region to use.
        self.trim_canvas(bw, bh)?;
        self.ensure_canvas(bw, bh)?;
        unsafe {
            for row in 0..bh {
                std::ptr::write_bytes(self.canvas.row(row), 0, (bw * 4) as usize);
            }
        }

        let text_box = match tb {
            Some((x0, y0, x1, y1)) => (x0 - bx as f32, y0 - by as f32, x1 - x0, y1 - y0),
            None => (0.0, 0.0, bw as f32, bh as f32),
        };

        // 3) Draw the masks.
        for b in blocks {
            self.draw_block(b, -(bx as f32), -(by as f32));
        }
        for sh in shapes {
            if let ShapeKind::Bar(p) = sh.kind {
                self.draw_bar(sh, p, bx, by, bw, bh);
            }
        }

        // 4) Turn masks into color (color mode + neon glow).
        // Overlapping boxes are merged and each region is painted separately.
        for (x0, y0, x1, y1) in merge_regions(regions, bx, by, bw, bh) {
            let rw = (x1 - x0) as usize;
            let local = (text_box.0 - x0 as f32, text_box.1 - y0 as f32, text_box.2, text_box.3);
            unsafe {
                let mut rows: Vec<&mut [u8]> = (y0..y1)
                    .map(|r| std::slice::from_raw_parts_mut(self.canvas.row(r).add(x0 as usize * 4), rw * 4))
                    .collect();
                self.keep_mask(&rows, rw);
                self.composer.compose(&self.look, &mut rows, rw, local, self.time, font_px);
                if let Some(t) = self.look.theme {
                    self.composer.glass_text(&t, &mut rows, &self.mask, rw, ((bx + x0) as f32, (by + y0) as f32), self.wall_blur.as_ref(), font_px);
                }
                if let (Some(t), Some(p)) = (self.look.panel, panel) {
                    if self.panel_layer.as_ref().is_none_or(|l| !l.is(&p)) {
                        self.panel_layer = Some(paint::PanelLayer::new(&t, &p, self.wall_blur.as_ref(), scale));
                    }
                    if let Some(l) = &self.panel_layer {
                        l.under(&mut rows, rw, (bx + x0, by + y0), p.alpha);
                    }
                }
            }
        }
        // 5) The cover goes on top, as it is.
        for sh in shapes {
            if sh.kind == ShapeKind::Cover {
                self.draw_cover(sh, bx, by, bw, bh);
            }
        }
        Ok((bx, by, bw, bh))
    }

    /// Progress line into the text mask: a faint track and the part already played.
    fn draw_bar(&mut self, sh: &Shape, p: f32, bx: i32, by: i32, bw: i32, bh: i32) {
        let a = sh.alpha * self.look.alpha[0];
        if a <= 0.003 {
            return;
        }
        let (x0, y0) = (sh.x - bx as f32, sh.y - by as f32);
        let r = sh.h / 2.0;
        let fill_end = x0 + sh.w * p;
        let ys = ((y0 - 1.0).floor().max(0.0) as i32, ((y0 + sh.h + 1.0).ceil() as i32).min(bh));
        let xs = ((x0 - 1.0).floor().max(0.0) as i32, ((x0 + sh.w + 1.0).ceil() as i32).min(bw));
        for y in ys.0..ys.1 {
            let row = unsafe { std::slice::from_raw_parts_mut(self.canvas.row(y), bw as usize * 4) };
            for x in xs.0..xs.1 {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                // Capsule: distance to the middle segment, minus the radius.
                let cx = fx.clamp(x0 + r, x0 + sh.w - r);
                let d = ((fx - cx).powi(2) + (fy - (y0 + r)).powi(2)).sqrt() - r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let played = (fill_end - fx + 0.5).clamp(0.0, 1.0);
                let v = cov * a * (0.25 + 0.75 * played);
                let px = &mut row[x as usize * 4..x as usize * 4 + 4];
                px[1] = px[1].max((v * 255.0).round() as u8);
            }
        }
    }

    /// The album cover with rounded corners, over what is drawn (premultiplied "over").
    fn draw_cover(&mut self, sh: &Shape, bx: i32, by: i32, bw: i32, bh: i32) {
        let Some(cover) = self.cover.clone() else { return };
        let a = sh.alpha;
        if a <= 0.003 {
            return;
        }
        let n = cover.size as f32;
        let (x0, y0) = (sh.x - bx as f32, sh.y - by as f32);
        let r = sh.w * 0.12;
        let ys = (y0.floor().max(0.0) as i32, ((y0 + sh.h).ceil() as i32).min(bh));
        let xs = (x0.floor().max(0.0) as i32, ((x0 + sh.w).ceil() as i32).min(bw));
        for y in ys.0..ys.1 {
            let row = unsafe { std::slice::from_raw_parts_mut(self.canvas.row(y), bw as usize * 4) };
            for x in xs.0..xs.1 {
                let (fx, fy) = (x as f32 + 0.5 - x0, y as f32 + 0.5 - y0);
                let (qx, qy) = ((fx - sh.w / 2.0).abs() - sh.w / 2.0 + r, (fy - sh.h / 2.0).abs() - sh.h / 2.0 + r);
                let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
                let cov = (0.5 - d).clamp(0.0, 1.0) * a;
                if cov <= 0.0 {
                    continue;
                }
                // Bilinear from the cover image.
                let u = (fx / sh.w * n - 0.5).clamp(0.0, n - 1.0);
                let v = (fy / sh.h * n - 0.5).clamp(0.0, n - 1.0);
                let (ux, vy) = (u as usize, v as usize);
                let (ux1, vy1) = ((ux + 1).min(cover.size as usize - 1), (vy + 1).min(cover.size as usize - 1));
                let (wu, wv) = (u - ux as f32, v - vy as f32);
                let at = |xx: usize, yy: usize, c: usize| cover.px[(yy * cover.size as usize + xx) * 4 + c] as f32;
                let px = &mut row[x as usize * 4..x as usize * 4 + 4];
                let mut s = [0.0f32; 4];
                for (c, sv) in s.iter_mut().enumerate() {
                    let t = at(ux, vy, c) + (at(ux1, vy, c) - at(ux, vy, c)) * wu;
                    let b = at(ux, vy1, c) + (at(ux1, vy1, c) - at(ux, vy1, c)) * wu;
                    *sv = (t + (b - t) * wv) * cov;
                }
                let keep = 1.0 - s[3] / 255.0;
                for c in 0..4 {
                    px[c] = (s[c] + px[c] as f32 * keep).round().min(255.0) as u8;
                }
            }
        }
    }

    /// The glass panel for this frame: the text area from the settings (as the position
    /// editor shows it), so it keeps its size from line to line; it fades with the text.
    fn update_panel(&mut self, blocks: &[Block]) -> Option<Panel> {
        if self.look.panel.is_none() {
            self.panel = None;
            self.panel_moving = false;
            return None;
        }
        let (ax, ay, aw, ah) = self.area;
        let (anchor_x, anchor_y, width, next, prev) = self.text_area;
        let w = aw * width;
        let x = (ax + aw * anchor_x - w / 2.0).clamp(ax, ax + aw - w);
        let cy = ay + ah * anchor_y;
        let main_h = self.fmt_px(Role::Main) * 1.35;
        let extra = self.fmt_px(Role::Next) * 1.35 + 6.0 * self.scale;
        let top = cy - main_h / 2.0 - if prev { extra } else { 0.0 };
        let bottom = cy + main_h / 2.0 + if next { extra } else { 0.0 };
        let font_px = self.fmt_px(Role::Main);
        // The panel is as wide as the area (Panel::around pads it), with room above and below.
        let ix = font_px * 0.6;
        let target_a = blocks.iter().filter(|b| b.role == Role::Main).map(|b| b.fx.alpha).fold(0.0, f32::max).min(1.0);
        let dt = (self.time - self.last_time).clamp(0.0, 0.25);
        let cur_a = self.panel.map_or(0.0, |p| p.alpha);
        let k = if target_a > cur_a { 1.0 - (-dt * 8.0).exp() } else { 1.0 - (-dt * 1.5).exp() };
        let mut a = cur_a + (target_a - cur_a) * k;
        let moving = (a - target_a).abs() > 0.004;
        if !moving {
            a = target_a;
        }
        self.panel_moving = moving;
        let p = Panel::around((x + ix, top, (w - 2.0 * ix).max(font_px), bottom - top), font_px, a);
        self.panel = (a > 0.003).then_some(p);
        self.panel
    }

    /// With glass letters: keeps the text coverage (G channel) before `compose` paints over it.
    fn keep_mask(&mut self, rows: &[&mut [u8]], w: usize) {
        if self.look.theme.is_none() {
            if self.mask.capacity() > 0 {
                self.mask = Vec::new();
            }
            return;
        }
        self.mask.clear();
        for r in rows {
            self.mask.extend((0..w).map(|x| r[x * 4 + 1]));
        }
    }

    /// Point the block rotates around (canvas coordinates): the middle of the layout.
    fn rot_center(&mut self, b: &Block, bx: i32, by: i32) -> (f32, f32) {
        let (cx, cy) = self.laid(&b.text, b.role, b.w, b.align).map_or((0.0, 0.0), |l| (l.left + l.w / 2.0, l.top + l.h / 2.0));
        (b.x + b.fx.dx + cx - bx as f32, b.y + b.fx.dy + cy - by as f32)
    }

    /// Rotates a painted layer (premultiplied BGRA) by `deg` degrees and stamps it over the canvas
    /// with its center at `dst_c` (bilinear sampling).
    #[allow(clippy::too_many_arguments)]
    fn blit_rotated(&mut self, px: &[u8], reg: (i32, i32, i32, i32), src_c: (f32, f32), dst_c: (f32, f32), deg: f32, bw: i32, bh: i32) {
        let (sw, sh) = ((reg.2 - reg.0) as usize, (reg.3 - reg.1) as usize);
        if sw == 0 || sh == 0 {
            return;
        }
        // Rotation center in layer coordinates.
        let (scx, scy) = (src_c.0 - reg.0 as f32, src_c.1 - reg.1 as f32);
        let (sn, cs) = deg.to_radians().sin_cos();
        // Bounding box in the target: the layer's four corners rotated.
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (u, v) in [(0.0, 0.0), (sw as f32, 0.0), (0.0, sh as f32), (sw as f32, sh as f32)] {
            let (dx, dy) = (u - scx, v - scy);
            let (x, y) = (dst_c.0 + dx * cs - dy * sn, dst_c.1 + dx * sn + dy * cs);
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        let (x0, y0) = ((x0.floor() as i32).max(0), (y0.floor() as i32).max(0));
        let (x1, y1) = ((x1.ceil() as i32).min(bw), (y1.ceil() as i32).min(bh));
        // The layer has a one-pixel empty margin: we only sample from the inner area,
        // so the four neighbors are always inside the layer.
        let (lo_x, hi_x, lo_y, hi_y) = (0.0, (sw - 1) as f32, 0.0, (sh - 1) as f32);
        for y in y0..y1 {
            let row = unsafe { std::slice::from_raw_parts_mut(self.canvas.row(y), bw as usize * 4) };
            let dy = y as f32 + 0.5 - dst_c.1;
            // Linear in x: sx = ax + cs·x, sy = ay − sn·x. The x range that stays inside:
            let ax = (0.5 - dst_c.0) * cs + dy * sn + scx - 0.5;
            let ay = -(0.5 - dst_c.0) * sn + dy * cs + scy - 0.5;
            let (mut from, mut to) = (x0 as f32, x1 as f32 - 1.0);
            for (base, k, lo, hi) in [(ax, cs, lo_x, hi_x), (ay, -sn, lo_y, hi_y)] {
                if k.abs() < 1e-6 {
                    if base < lo || base >= hi {
                        from = f32::MAX;
                    }
                } else {
                    let (t0, t1) = ((lo - base) / k, (hi - base) / k);
                    from = from.max(t0.min(t1).ceil());
                    to = to.min(t0.max(t1).floor());
                }
            }
            if from > to {
                continue;
            }
            for x in from as i32..=to as i32 {
                let sx = (ax + cs * x as f32).clamp(lo_x, hi_x - 0.001);
                let sy = (ay - sn * x as f32).clamp(lo_y, hi_y - 0.001);
                let (ix, iy) = (sx as usize, sy as usize);
                let i = (iy * sw + ix) * 4;
                let j = i + sw * 4;
                if px[i + 3] | px[i + 7] | px[j + 3] | px[j + 7] == 0 {
                    continue;
                }
                let (fx, fy) = (((sx - ix as f32) * 256.0) as u32, ((sy - iy as f32) * 256.0) as u32);
                let p = &mut row[x as usize * 4..x as usize * 4 + 4];
                let mut s = [0u32; 4];
                for c in 0..4 {
                    let top = px[i + c] as u32 * (256 - fx) + px[i + 4 + c] as u32 * fx;
                    let bot = px[j + c] as u32 * (256 - fx) + px[j + 4 + c] as u32 * fx;
                    s[c] = (top * (256 - fy) + bot * fy + (1 << 15)) >> 16;
                }
                let keep = 255 - s[3].min(255);
                for c in 0..4 {
                    p[c] = (s[c] + (p[c] as u32 * keep + 127) / 255).min(255) as u8;
                }
            }
        }
    }

    fn fmt_px(&self, role: Role) -> f32 {
        unsafe { self.fmt[role_idx(role)].GetFontSize() }
    }

    fn ensure_canvas(&mut self, w: i32, h: i32) -> Result<()> {
        let c = &self.canvas;
        if c.w >= w && c.h >= h {
            return Ok(());
        }
        // Some headroom, only in the direction that grew.
        let grow = |need: i32, have: i32| if need > have { (need + need / 16 + 63) / 64 * 64 } else { have };
        let (cw, ch) = (grow(w, c.w), grow(h, c.h));
        self.resize_canvas(cw, ch)
    }

    /// Shrinks the canvas when it has been much larger than needed for a while (a long line
    /// or a burst of motion is over). Before drawing: the pixels are lost.
    fn trim_canvas(&mut self, w: i32, h: i32) -> Result<()> {
        let have = self.canvas.w as i64 * self.canvas.h as i64;
        self.oversized = if have > 512 * 256 && have > 2 * w as i64 * h as i64 { self.oversized + 1 } else { 0 };
        if self.oversized > 120 {
            self.oversized = 0;
            self.resize_canvas(64, 64)?;
        }
        Ok(())
    }

    fn resize_canvas(&mut self, cw: i32, ch: i32) -> Result<()> {
        let c = &mut self.canvas;
        unsafe {
            c.target.Resize(cw as u32, ch as u32)?;
            let (dc, bits, stride, w, h) = dib_of(&c.target)?;
            (c.dc, c.bits, c.stride, c.w, c.h) = (dc, bits, stride, w, h);
        }
        Ok(())
    }

    fn draw_block(&mut self, b: &Block, ox: f32, oy: f32) {
        let base_a = self.look.alpha[role_idx(b.role)] * b.fx.alpha;
        if base_a <= 0.003 {
            return;
        }
        let ri = role_idx(b.role);
        // The arc bends the line letter by letter: a block without units is drawn per letter.
        let curve = if b.role == Role::Main && b.fx.bend == 0.0 { self.look.curve } else { 0.0 };
        let bend = b.fx.bend;
        let arc = curve.abs() > 0.01 || bend != 0.0;
        let split = b.units.as_ref().map(|u| u.0).or(arc.then_some(Split::Chars));
        let (center, layout, boxes, lw) = {
            let unit_fmt = self.unit_fmt[ri].clone();
            let dw = self.dw.clone();
            let runs = self.font_runs(&b.text);
            let fonts = self.fonts.clone();
            let Some(l) = self.laid(&b.text, b.role, b.w, b.align) else { return };
            let center = Vector2 { x: l.left + l.w / 2.0, y: l.top + l.h / 2.0 };
            let lw = l.w.max(1.0);
            let boxes = match split {
                Some(split) => unit_boxes(l, &dw, &unit_fmt, &b.text, split, &runs, &fonts).to_vec(),
                None => Vec::new(),
            };
            (center, l.layout.clone(), boxes, lw)
        };
        let plain;
        let units: Option<&Vec<Fx>> = match &b.units {
            Some((_, fx)) => Some(fx),
            None if arc => {
                plain = vec![Fx::ID; boxes.len()];
                Some(&plain)
            }
            None => None,
        };
        // Scale + rotate around the block's own center, then move it to its place on screen.
        let block_m = Matrix3x2::scale_around(b.fx.scale, b.fx.scale, center)
            * Matrix3x2::rotation_around(b.fx.rot, center)
            * Matrix3x2::translation(b.x + b.fx.dx + ox, b.y + b.fx.dy + oy);

        match units {
            None => {
                let tm = paint::tmap(&self.look, &b.text);
                self.shadowed(2, base_a, &block_m, &layout, 0.0, 0.0, &tm);
            }
            Some(fxs) => {
                let tm = paint::tmap(&self.look, &b.text);
                for (ub, fx) in boxes.iter().zip(fxs) {
                    let a = base_a * fx.alpha;
                    let Some(ul) = &ub.layout else { continue };
                    if a <= 0.003 {
                        continue;
                    }
                    let c = Vector2 { x: ub.x + ub.w / 2.0, y: ub.y + ub.h / 2.0 };
                    // Along the arc: lower (or higher) toward the ends, turned with the curve.
                    // The line never reaches below its own box (the next line is there): with
                    // the ends down, the whole line is lifted.
                    let (arc_dx, arc_dy, arc_rot) = if bend != 0.0 {
                        // On a circle of radius 1 / bend: the letter keeps its distance along
                        // the line and turns with the circle.
                        let u = c.x - center.x;
                        let phi = u * bend;
                        (phi.sin() / bend - u, (1.0 - phi.cos()) / bend, phi.to_degrees())
                    } else if arc {
                        let u = c.x - center.x;
                        (0.0, curve * 0.5 * u * u / lw - curve.max(0.0) * 0.125 * lw, (curve * u / lw).atan().to_degrees())
                    } else {
                        (0.0, 0.0, 0.0)
                    };
                    let m = Matrix3x2::scale_around(fx.scale, fx.scale, c)
                        * Matrix3x2::rotation_around(fx.rot + arc_rot, c)
                        * Matrix3x2::translation(fx.dx + arc_dx, fx.dy + arc_dy)
                        * block_m;
                    // A single shadow copy for units: halves the cost of many small draws.
                    let part = tm.get(ub.start..ub.start + ub.len).unwrap_or(&[]);
                    self.shadowed(1, a, &m, ul, ub.x, ub.y, part);
                }
            }
        }
    }

    /// First the soft shadow (`n` shifted copies), then the text itself.
    #[allow(clippy::too_many_arguments)]
    fn shadowed(&self, n: u8, a: f32, m: &Matrix3x2, layout: &IDWriteTextLayout, x: f32, y: f32, tmap: &[u8]) {
        unsafe {
            let _ = self.canvas.target.SetCurrentTransform(Some(&to_dw(m)));
            let draw = |dx: f32, dy: f32| {
                let _ = layout.Draw(None, &self.renderer, x + dx, y + dy);
            };
            // Outline: the text is drawn into the shadow channel shifted in eight directions around it.
            let r = self.look.outline_px(self.fmt_px(Role::Main));
            if r > 0.0 {
                self.ink.store(ink(0.0, a), Ordering::Relaxed);
                for k in 0..8 {
                    let (sn, cs) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                    draw(cs * r, sn * r);
                }
            }
            let shadow = self.look.shadow;
            if shadow > 0.0 {
                let d = 1.5 * self.scale;
                self.ink.store(ink(0.0, shadow * a * if n == 1 { 0.75 } else { 0.6 }), Ordering::Relaxed);
                draw(0.0, d);
                if n > 1 {
                    draw(d * 0.7, d * 1.6);
                }
            }
            {
                let mut t = self.tmap.lock().unwrap();
                t.clear();
                t.extend_from_slice(tmap);
            }
            self.ink.store(ink(a, 0.0), Ordering::Relaxed);
            draw(0.0, 0.0);
        }
    }
}

impl Measure for Overlay {
    fn size(&mut self, text: &str, role: Role, w: f32, align: Align) -> (f32, f32) {
        self.laid(text, role, w, align).map(|l| (l.w, l.h)).unwrap_or((0.0, 0.0))
    }
}

/// Computes the unit boxes and each unit's own layout (once).
fn unit_boxes<'a>(
    l: &'a mut Laid,
    dw: &IDWriteFactory,
    fmt: &IDWriteTextFormat,
    text: &str,
    split: Split,
    runs: &[(u32, u32, usize)],
    fonts: &[HSTRING],
) -> &'a [UnitBox] {
    let slot = match split {
        Split::Chars => &mut l.chars,
        Split::Words => &mut l.words,
    };
    if slot.is_none() {
        let mut v = Vec::new();
        for (start, len, s) in split_units(text, split) {
            unsafe {
                let (mut x, mut y) = (0.0f32, 0.0f32);
                let mut m0 = DWRITE_HIT_TEST_METRICS::default();
                let mut m1 = DWRITE_HIT_TEST_METRICS::default();
                if l.layout.HitTestTextPosition(start, false, &mut x, &mut y, &mut m0).is_err() {
                    continue;
                }
                let _ = l.layout.HitTestTextPosition(start + len - 1, false, &mut x, &mut y, &mut m1);
                // If a word is broken at the end of a line, use the width of the first part.
                let right = if (m1.top - m0.top).abs() < 0.5 { m1.left + m1.width } else { m0.left + m0.width };
                let wide: Vec<u16> = s.encode_utf16().collect();
                let layout = if s.trim().is_empty() { None } else { dw.CreateTextLayout(&wide, fmt, 10_000.0, 10_000.0).ok() };
                // A unit takes the font of the run it is in.
                if let (Some(lay), Some(&(_, _, f))) = (&layout, runs.iter().find(|r| start >= r.0 && start < r.0 + r.1)) {
                    let _ = lay.SetFontFamilyName(&fonts[f], DWRITE_TEXT_RANGE { startPosition: 0, length: len });
                }
                v.push(UnitBox { layout, start: start as usize, len: len as usize, x: m0.left, y: m0.top, w: (right - m0.left).max(0.0), h: m0.height });
            }
        }
        *slot = Some(v);
    }
    slot.as_deref().unwrap()
}

fn shape_signature(shapes: &[Shape]) -> u64 {
    let mut h = DefaultHasher::new();
    for s in shapes {
        let p = match s.kind {
            ShapeKind::Bar(p) => (p * 2000.0) as i32,
            ShapeKind::Cover => -1,
        };
        for v in [p, s.x as i32, s.y as i32, s.w as i32, s.h as i32, (s.alpha * 100.0) as i32] {
            v.hash(&mut h);
        }
    }
    h.finish()
}

fn signature(blocks: &[Block]) -> u64 {
    let mut h = DefaultHasher::new();
    let q = |v: f32| (v * 4.0).round() as i32; // quarter pixel / 0.25% precision
    blocks.len().hash(&mut h);
    for b in blocks {
        b.text.hash(&mut h);
        b.role.hash(&mut h);
        b.align.hash(&mut h);
        for v in [b.x, b.y, b.w, b.fx.dx, b.fx.dy, b.fx.scale * 100.0, b.fx.rot * 10.0, b.fx.alpha * 100.0, b.fx.bend * 1e5] {
            q(v).hash(&mut h);
        }
        if let Some((_, fx)) = &b.units {
            for f in fx {
                for v in [f.dx, f.dy, f.scale * 100.0, f.rot * 10.0, f.alpha * 100.0] {
                    q(v).hash(&mut h);
                }
            }
        }
    }
    h.finish() | 1
}

fn family_name(fam: &IDWriteFontFamily) -> Option<String> {
    unsafe {
        let names = fam.GetFamilyNames().ok()?;
        let mut idx = 0u32;
        let mut exists = windows::core::BOOL(0);
        let _ = names.FindLocaleName(windows::core::w!("en-us"), &mut idx, &mut exists);
        if !exists.as_bool() {
            idx = 0;
        }
        let len = names.GetStringLength(idx).ok()?;
        let mut buf = vec![0u16; len as usize + 1];
        names.GetString(idx, &mut buf).ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

fn families(dw: &IDWriteFactory) -> Vec<IDWriteFontFamily> {
    unsafe {
        let mut coll = None;
        if dw.GetSystemFontCollection(&mut coll, false).is_err() {
            return Vec::new();
        }
        let Some(coll) = coll else { return Vec::new() };
        (0..coll.GetFontFamilyCount()).filter_map(|i| coll.GetFontFamily(i).ok()).collect()
    }
}

/// Names of the font families installed on the system (alphabetical).
pub fn system_fonts() -> Vec<String> {
    let Ok(dw) = (unsafe { DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) }) else { return Vec::new() };
    let mut out: Vec<String> = families(&dw).iter().filter_map(family_name).collect();
    out.sort_by_key(|s| s.to_lowercase());
    out.dedup();
    out
}

/// Fonts suitable for "Random": not symbol/icon fonts, and containing
/// Turkish letters (ğ, ş, İ, ı), as a check that Latin Extended text is covered.
fn usable_fonts(dw: &IDWriteFactory) -> Vec<String> {
    let mut out = Vec::new();
    for fam in families(dw) {
        let Some(name) = family_name(&fam) else { continue };
        let lower = name.to_lowercase();
        if ["emoji", "icons", "assets", "mdl2", "symbol", "marlett", "holo"].iter().any(|w| lower.contains(w)) {
            continue;
        }
        unsafe {
            let Ok(font) = fam.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL) else { continue };
            if font.IsSymbolFont().as_bool() {
                continue;
            }
            let has = |c: char| font.HasCharacter(c as u32).map(|b| b.as_bool()).unwrap_or(false);
            if ['a', 'ğ', 'ş', 'İ', 'ı'].iter().all(|&c| has(c)) {
                out.push(name);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Converts screen boxes to canvas coordinates and merges the overlapping ones.
/// Result: (x0, y0, x1, y1) regions inside the canvas that do not touch.
fn merge_regions(rects: Vec<(f32, f32, f32, f32)>, bx: i32, by: i32, bw: i32, bh: i32) -> Vec<(i32, i32, i32, i32)> {
    let mut v: Vec<(i32, i32, i32, i32)> = rects
        .into_iter()
        .map(|(x0, y0, x1, y1)| {
            (
                (x0.floor() as i32 - bx).clamp(0, bw),
                (y0.floor() as i32 - by).clamp(0, bh),
                (x1.ceil() as i32 - bx).clamp(0, bw),
                (y1.ceil() as i32 - by).clamp(0, bh),
            )
        })
        .filter(|r| r.2 > r.0 && r.3 > r.1)
        .collect();
    loop {
        let mut merged = false;
        'outer: for i in 0..v.len() {
            for j in i + 1..v.len() {
                let (a, b) = (v[i], v[j]);
                if a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3 {
                    v[i] = (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
                    v.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            return v;
        }
    }
}

#[cfg(test)]
mod region_tests {
    #[test]
    fn merges_touching_regions_only() {
        let r = super::merge_regions(
            vec![(0.0, 0.0, 10.0, 10.0), (5.0, 5.0, 20.0, 20.0), (50.0, 50.0, 60.0, 60.0)],
            0, 0, 100, 100,
        );
        assert_eq!(r.len(), 2);
        assert!(r.contains(&(0, 0, 20, 20)) && r.contains(&(50, 50, 60, 60)));
    }
}

/// Is `b` a copy of `a` that differs only in position and angle (copies in the scattered layout)?
fn is_copy(a: &Block, b: &Block) -> bool {
    a.text == b.text
        && a.role == b.role
        && a.w == b.w
        && a.align == b.align
        && a.fx.scale == b.fx.scale
        && a.fx.alpha == b.fx.alpha
        && a.fx.bend == b.fx.bend
        && a.units == b.units
}

/// Crops a painted region to its inked part, leaving a one-pixel empty margin around it.
/// Returns: (region (x0, y0, x1, y1) in canvas coordinates, pixels).
fn crop_layer(rows: &[&mut [u8]], w: usize, (ox, oy): (i32, i32)) -> Option<((i32, i32, i32, i32), Vec<u8>)> {
    let (mut l, mut t, mut r, mut b) = (usize::MAX, usize::MAX, 0usize, 0usize);
    for (y, row) in rows.iter().enumerate() {
        let mut first = None;
        let mut last = 0;
        for x in 0..w {
            if row[x * 4 + 3] != 0 {
                first.get_or_insert(x);
                last = x;
            }
        }
        if let Some(f) = first {
            (l, r, t, b) = (l.min(f), r.max(last), t.min(y), y);
        }
    }
    if l == usize::MAX {
        return None;
    }
    let (cw, ch) = (r - l + 3, b - t + 3);
    let mut px = vec![0u8; cw * ch * 4];
    for y in t..=b {
        let src = &rows[y][l * 4..(r + 1) * 4];
        let at = ((y - t + 1) * cw + 1) * 4;
        px[at..at + src.len()].copy_from_slice(src);
    }
    let (x0, y0) = (ox + l as i32 - 1, oy + t as i32 - 1);
    Some(((x0, y0, x0 + cw as i32, y0 + ch as i32), px))
}

#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// Area without the taskbar.
    pub work: RECT,
    /// The whole screen.
    pub full: RECT,
    pub primary: bool,
}

/// Screens: the primary first, then the others from left to right.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        unsafe {
            let list = &mut *(data.0 as *mut Vec<Monitor>);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            if GetMonitorInfoW(h, &mut mi).as_bool() {
                list.push(Monitor { handle: h, work: mi.rcWork, full: mi.rcMonitor, primary: mi.dwFlags & 1 != 0 });
            }
        }
        BOOL(1)
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|m| (!m.primary, m.full.left, m.full.top));
    list
}

/// Screen names for the settings page: "1 · 2560×1440 · primary".
pub fn monitor_labels() -> Vec<String> {
    monitors()
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let (w, h) = (m.full.right - m.full.left, m.full.bottom - m.full.top);
            format!("{} · {w}×{h}{}", i + 1, if m.primary { " · primary" } else { "" })
        })
        .collect()
}

/// Is a fullscreen app (game, video, presentation) in front on the lyrics screen?
pub fn fullscreen_on(mon: HMONITOR) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        let cls = String::from_utf16_lossy(&cls[..n]);
        // The desktop, the taskbar and the Alt+Tab view do not count as fullscreen.
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "XamlExplorerHostIslandWindow", "MultitaskingViewFrame"].contains(&cls.as_str()) {
            return false;
        }
        if !mon.is_invalid() && MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) != mon {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        for (h, _) in self.pieces.drain(..) {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}

/// Box a rotated layer covers in the target (integers, screen coordinates).
fn rotated_bounds(reg: (i32, i32, i32, i32), src_c: (f32, f32), dst_c: (f32, f32), deg: f32) -> (i32, i32, i32, i32) {
    let (sn, cs) = deg.to_radians().sin_cos();
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (u, v) in [(reg.0, reg.1), (reg.2, reg.1), (reg.0, reg.3), (reg.2, reg.3)] {
        let (dx, dy) = (u as f32 - src_c.0, v as f32 - src_c.1);
        let (x, y) = (dst_c.0 + dx * cs - dy * sn, dst_c.1 + dx * sn + dy * cs);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    (x0.floor() as i32 - 1, y0.floor() as i32 - 1, x1.ceil() as i32 + 1, y1.ceil() as i32 + 1)
}

/// Window of one piece in the scattered layout: like the main window it is frameless,
/// click-through, not on the taskbar, and at desktop level.
fn new_piece_window() -> Result<HWND> {
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            if msg == WM_WINDOWPOSCHANGING && !crate::game::raised() {
                let pos = &mut *(lp.0 as *mut WINDOWPOS);
                pos.hwndInsertAfter = HWND_BOTTOM;
                pos.flags &= !SWP_NOZORDER;
                return LRESULT(0);
            }
            DefWindowProcW(h, msg, wp, lp)
        }
    }
    static REGISTER: std::sync::Once = std::sync::Once::new();
    let class = windows::core::w!("LyricsinwallPiece");
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?.into();
        REGISTER.call_once(|| {
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hinst, lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
        });
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            windows::core::w!(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst),
            None,
        )
    }
}

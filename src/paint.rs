//! Painting: turns the masks the renderer leaves into real color.
//!
//! The renderer leaves three channels in every pixel:
//! - green (G): text opacity
//! - blue (B): G × t; t is the palette position of that letter/word in "spread" mode
//! - red (R): shadow opacity (erased by itself where it falls under the text)
//!
//! This applies the color mode (solid, gradient, spread, rainbow) and, if wanted,
//! adds a neon glow from a blurred copy of the text. Glass panels (a blurred copy of the
//! wallpaper behind the text) are painted under the text here too.

use crate::desktop::WallSample;
use crate::settings::Settings;

#[derive(Clone, Copy, PartialEq)]
pub enum Dir {
    Horizontal,
    Vertical,
    Diagonal,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Solid,
    Gradient(Dir),
    /// A palette color for each word/letter.
    Distribute { words: bool, random: bool },
    /// Rainbow; the value is the flow speed.
    Rainbow(f32),
}

/// Color and effect settings (can change without rebuilding the renderer).
#[derive(Clone)]
pub struct Look {
    pub palette: Vec<[f32; 3]>,
    pub mode: Mode,
    /// Opacity of [current line, next line].
    pub alpha: [f32; 2],
    pub shadow: f32,
    /// Neon glow strength (0 = off).
    pub glow: f32,
    /// Glow spread (0–1).
    pub glow_size: f32,
    /// Text scattered across the screen: each block is painted in its own box.
    pub layered: bool,
    /// Outline thickness (0–1) and color.
    pub outline: f32,
    pub outline_color: [f32; 3],
    /// Glitch strength (0–1).
    pub glitch: f32,
    /// Backdrop opacity (0–1).
    pub backdrop: f32,
    /// Glass panel behind the text, if a theme is on.
    pub theme: Option<Theme>,
    /// Glass panel behind the text (fixed to the text area).
    pub panel: Option<Theme>,
    /// Arc the current line bends along (−1…1, 0 = straight).
    pub curve: f32,
}

/// How glass letters look (a texture on the text itself).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// Blur radius, in wallpaper-copy pixels.
    pub blur: usize,
    /// Color mixed over the blurred wallpaper, and how much.
    pub tint: [f32; 3],
    pub tint_a: f32,
    /// Strength of the light caught by the edges of the letters.
    pub rim: f32,
    /// How much the letters bend what is behind them (the "liquid" lens edge).
    pub refract: f32,
    /// Saturation of what shows through (1 = unchanged).
    pub sat: f32,
    /// How much of the text's own color tints the glass.
    pub own: f32,
    /// Soft shadow under a panel.
    pub shade: f32,
}

impl Theme {
    pub fn of(id: &str, blur: f32) -> Option<Theme> {
        let b = blur.clamp(0.0, 1.0);
        Some(match id {
            "glass" => Theme { blur: (1.0 + 5.0 * b) as usize, tint: [1.0; 3], tint_a: 0.06, rim: 1.0, refract: 1.4, sat: 1.4, own: 0.08, shade: 0.0 },
            "frost" => Theme { blur: (3.0 + 8.0 * b) as usize, tint: [0.97, 0.98, 1.0], tint_a: 0.45, rim: 0.6, refract: 0.4, sat: 1.05, own: 0.15, shade: 0.0 },
            "smoke" => Theme { blur: (2.0 + 6.0 * b) as usize, tint: [0.03, 0.035, 0.045], tint_a: 0.5, rim: 0.7, refract: 0.6, sat: 1.15, own: 0.12, shade: 0.0 },
            _ => return None,
        })
    }

    /// The same looks as a panel behind the text.
    pub fn panel(id: &str, blur: f32) -> Option<Theme> {
        let b = blur.clamp(0.0, 1.0);
        Some(match id {
            "glass" => Theme { blur: (2.0 + 7.0 * b) as usize, tint: [1.0; 3], tint_a: 0.07, rim: 0.9, refract: 1.0, sat: 1.3, own: 0.0, shade: 0.22 },
            "frost" => Theme { blur: (4.0 + 11.0 * b) as usize, tint: [0.97, 0.98, 1.0], tint_a: 0.34, rim: 0.45, refract: 0.35, sat: 1.05, own: 0.0, shade: 0.16 },
            "smoke" => Theme { blur: (3.0 + 9.0 * b) as usize, tint: [0.03, 0.035, 0.045], tint_a: 0.52, rim: 0.4, refract: 0.6, sat: 1.15, own: 0.0, shade: 0.3 },
            _ => return None,
        })
    }
}

/// A rounded panel on screen (screen pixels): center, half size, corner radius, opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    pub cx: f32,
    pub cy: f32,
    pub hw: f32,
    pub hh: f32,
    pub radius: f32,
    pub alpha: f32,
}

impl Panel {
    /// Around a text box (x, y, w, h), padded for the given font size.
    pub fn around((x, y, w, h): (f32, f32, f32, f32), font_px: f32, alpha: f32) -> Panel {
        let (px, py) = (font_px * 0.6, font_px * 0.32);
        let (hw, hh) = (w / 2.0 + px, h / 2.0 + py);
        Panel { cx: x + w / 2.0, cy: y + h / 2.0, hw, hh, radius: hh.min(font_px * 0.9), alpha }
    }

    /// How far outside the panel its shadow reaches.
    pub fn shadow_reach(&self) -> f32 {
        self.hh * 0.6 + 4.0
    }

    /// Screen box covering the panel and its shadow: (x0, y0, x1, y1).
    pub fn bounds(&self) -> (f32, f32, f32, f32) {
        let m = self.shadow_reach();
        (self.cx - self.hw - m, self.cy - self.hh - m, self.cx + self.hw + m, self.cy + self.hh + m * 1.4)
    }
}

/// The wallpaper copy blurred for glass: what shows through the letters.
pub struct WallBlur {
    x: f32,
    y: f32,
    /// Copy pixels per screen pixel.
    kx: f32,
    ky: f32,
    w: usize,
    h: usize,
    px: Vec<u8>,
    pub radius: usize,
}

impl WallBlur {
    pub fn new(ws: &WallSample, radius: usize) -> WallBlur {
        let (w, h) = (ws.w as usize, ws.h as usize);
        let mut px = ws.px.clone();
        if radius > 0 {
            let mut tmp = vec![0u8; px.len()];
            for _ in 0..3 {
                box_u8(&px, &mut tmp, w, h, radius, true);
                box_u8(&tmp, &mut px, w, h, radius, false);
            }
        }
        WallBlur { x: ws.x as f32, y: ws.y as f32, kx: ws.w as f32 / ws.sw as f32, ky: ws.h as f32 / ws.sh as f32, w, h, px, radius }
    }

    /// Color at a screen point (bilinear), r g b in 0–1.
    pub fn at(&self, sx: f32, sy: f32) -> [f32; 3] {
        let u = ((sx - self.x) * self.kx - 0.5).clamp(0.0, (self.w - 1) as f32);
        let v = ((sy - self.y) * self.ky - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (u as usize, v as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (u - x0 as f32, v - y0 as f32);
        let p = |x: usize, y: usize, c: usize| self.px[(y * self.w + x) * 4 + c] as f32;
        let mut out = [0.0; 3];
        for (i, c) in [2usize, 1, 0].into_iter().enumerate() {
            let top = p(x0, y0, c) + (p(x1, y0, c) - p(x0, y0, c)) * fx;
            let bot = p(x0, y1, c) + (p(x1, y1, c) - p(x0, y1, c)) * fx;
            out[i] = (top + (bot - top) * fy) / 255.0;
        }
        out
    }

    /// Average color over a screen box (x0, y0, x1, y1).
    pub fn mean(&self, (x0, y0, x1, y1): (f32, f32, f32, f32)) -> [f32; 3] {
        let mut sum = [0.0f32; 3];
        let n = 12;
        for j in 0..n {
            for i in 0..n {
                let c = self.at(x0 + (x1 - x0) * (i as f32 + 0.5) / n as f32, y0 + (y1 - y0) * (j as f32 + 0.5) / n as f32);
                for k in 0..3 {
                    sum[k] += c[k];
                }
            }
        }
        sum.map(|v| v / (n * n) as f32)
    }
}

/// Box blur of BGRX pixels along rows (`horizontal`) or columns; edges repeat.
fn box_u8(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize, horizontal: bool) {
    let (len, lines) = if horizontal { (w, h) } else { (h, w) };
    let idx = |line: usize, i: usize| if horizontal { (line * w + i) * 4 } else { (i * w + line) * 4 };
    let n = (2 * r + 1) as u32;
    for line in 0..lines {
        let mut acc = [0u32; 3];
        let get = |i: isize| idx(line, i.clamp(0, len as isize - 1) as usize);
        for i in -(r as isize)..=(r as isize) {
            let p = get(i);
            for c in 0..3 {
                acc[c] += src[p + c] as u32;
            }
        }
        for i in 0..len {
            let o = idx(line, i);
            for c in 0..3 {
                dst[o + c] = (acc[c] / n) as u8;
            }
            let (add, sub) = (get(i as isize + r as isize + 1), get(i as isize - r as isize));
            for c in 0..3 {
                acc[c] = acc[c] + src[add + c] as u32 - src[sub + c] as u32;
            }
        }
    }
}

/// Colors that stand out from a background color: light text on dark, dark text on light,
/// tinted with the background's hue. `dark_before` keeps the previous choice near the middle
/// so the text does not flip back and forth. Returns the palette and whether the text is dark.
pub fn auto_palette(bg: [f32; 3], dark_before: bool) -> (Vec<[f32; 3]>, bool) {
    let l = 0.2126 * bg[0] + 0.7152 * bg[1] + 0.0722 * bg[2];
    let dark = if dark_before { l > 0.47 } else { l > 0.6 };
    let (h, s) = {
        let mx = bg[0].max(bg[1]).max(bg[2]);
        let mn = bg[0].min(bg[1]).min(bg[2]);
        let d = mx - mn;
        let h = if d <= 1e-4 {
            0.0
        } else if mx == bg[0] {
            ((bg[1] - bg[2]) / d).rem_euclid(6.0) / 6.0
        } else if mx == bg[1] {
            ((bg[2] - bg[0]) / d + 2.0) / 6.0
        } else {
            ((bg[0] - bg[1]) / d + 4.0) / 6.0
        };
        (h, if mx > 0.0 { d / mx } else { 0.0 })
    };
    let pal = if dark {
        let s0 = (s * 0.7 + 0.2).min(0.8) * (s > 0.06) as u8 as f32;
        vec![hsv(h, s0, 0.15), hsv(h + 0.07, (s0 + 0.15).min(0.85), 0.28), hsv(h - 0.07, s0, 0.22)]
    } else {
        let s0 = (s * 0.35).min(0.3);
        vec![hsv(h, s0, 0.98), hsv(h + 0.08, (s0 + 0.2).min(0.45), 1.0), hsv(h - 0.08, (s0 + 0.12).min(0.4), 0.95)]
    };
    (pal, dark)
}

/// Paints a glass panel under what is already in `rows` (premultiplied BGRA).
/// `origin`: screen position of the first pixel of the rows.
pub fn glass(theme: &Theme, rows: &mut [&mut [u8]], w: usize, origin: (f32, f32), p: &Panel, wall: Option<&WallBlur>, scale: f32) {
    if p.alpha <= 0.003 {
        return;
    }
    let h = rows.len();
    let (bx0, by0, bx1, by1) = p.bounds();
    let xs = ((bx0 - origin.0).floor().max(0.0) as usize, ((bx1 - origin.0).ceil().max(0.0) as usize).min(w));
    let ys = ((by0 - origin.1).floor().max(0.0) as usize, ((by1 - origin.1).ceil().max(0.0) as usize).min(h));
    let r = p.radius.min(p.hw).min(p.hh);
    let edge = (p.hh.min(r * 1.4) * 0.85).max(2.0);
    let shr = p.shadow_reach();
    let light = (-0.45f32, -0.89f32);
    for y in ys.0..ys.1 {
        let row = &mut rows[y];
        for x in xs.0..xs.1 {
            let (lx, ly) = (origin.0 + x as f32 + 0.5 - p.cx, origin.1 + y as f32 + 0.5 - p.cy);
            let (qx, qy) = (lx.abs() - p.hw + r, ly.abs() - p.hh + r);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let sd = outside + qx.max(qy).min(0.0) - r;
            let px = &mut row[x * 4..x * 4 + 4];
            let ta = px[3] as f32 / 255.0;
            if sd > 0.5 {
                // Soft shadow, a little lower than the panel.
                let (qx2, qy2) = (lx.abs() - p.hw + r, (ly - shr * 0.25).abs() - p.hh + r);
                let sd2 = (qx2.max(0.0).powi(2) + qy2.max(0.0).powi(2)).sqrt() + qx2.max(qy2).min(0.0) - r;
                let t = (1.0 - sd2.max(0.0) / shr).clamp(0.0, 1.0);
                let sa = theme.shade * p.alpha * t * t;
                if sa > 0.003 {
                    px[3] = ((ta + sa * (1.0 - ta)) * 255.0).round().min(255.0) as u8;
                }
                continue;
            }
            let cov = (0.5 - sd).clamp(0.0, 1.0) * p.alpha;
            // Outward normal.
            let (nx, ny) = if qx > 0.0 || qy > 0.0 {
                let (ax, ay) = (qx.max(0.0) * lx.signum(), qy.max(0.0) * ly.signum());
                let l = (ax * ax + ay * ay).sqrt().max(1e-4);
                (ax / l, ay / l)
            } else if qx > qy {
                (lx.signum(), 0.0)
            } else {
                (0.0, ly.signum())
            };
            let te = (1.0 + sd / edge).clamp(0.0, 1.0);
            // The rim bends the view inward, like the edge of a lens.
            let bend = te.powf(2.2) * edge * 0.6 * theme.refract;
            let (sx, sy) = (origin.0 + x as f32 + 0.5 - nx * bend, origin.1 + y as f32 + 0.5 - ny * bend);
            let (mut c, cov) = match wall {
                Some(wb) => (wb.at(sx, sy), cov),
                None => (theme.tint, cov * 0.55),
            };
            let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
            for v in &mut c {
                *v = (lum + (*v - lum) * theme.sat).clamp(0.0, 1.0);
            }
            for i in 0..3 {
                c[i] = c[i] * (1.0 - theme.tint_a) + theme.tint[i] * theme.tint_a;
            }
            // Light caught by the rim: strongest on the side facing the light, a softer
            // reflection on the opposite side, and a thin bright edge all around.
            let facing = nx * light.0 + ny * light.1;
            let hl = te.powi(4) * theme.rim * (0.55 * facing.max(0.0) + 0.22 * (-facing).max(0.0))
                + (1.0 + sd / (1.3 * scale)).clamp(0.0, 1.0) * 0.28 * theme.rim;
            for v in &mut c {
                *v += (1.0 - *v) * hl.min(1.0);
            }
            let keep = 1.0 - ta;
            px[0] = (px[0] as f32 + c[2] * cov * keep * 255.0).round().min(255.0) as u8;
            px[1] = (px[1] as f32 + c[1] * cov * keep * 255.0).round().min(255.0) as u8;
            px[2] = (px[2] as f32 + c[0] * cov * keep * 255.0).round().min(255.0) as u8;
            px[3] = ((ta + cov * keep) * 255.0).round().min(255.0) as u8;
        }
    }
}

/// The glass panel painted once at full opacity. It only depends on its place and the
/// wallpaper, so most frames just lay it under the text.
pub struct PanelLayer {
    panel: Panel,
    x: i32,
    y: i32,
    w: usize,
    px: Vec<u8>,
}

impl PanelLayer {
    pub fn new(theme: &Theme, p: &Panel, wall: Option<&WallBlur>, scale: f32) -> PanelLayer {
        let panel = Panel { alpha: 1.0, ..*p };
        let (x0, y0, x1, y1) = panel.bounds();
        let (x, y) = (x0.floor() as i32, y0.floor() as i32);
        let w = (x1.ceil() as i32 - x).max(1) as usize;
        let h = (y1.ceil() as i32 - y).max(1) as usize;
        let mut px = vec![0u8; w * h * 4];
        let mut rows: Vec<&mut [u8]> = px.chunks_exact_mut(w * 4).collect();
        glass(theme, &mut rows, w, (x as f32, y as f32), &panel, wall, scale);
        PanelLayer { panel, x, y, w, px }
    }

    /// Whether this is the panel `p` (at any opacity).
    pub fn is(&self, p: &Panel) -> bool {
        self.panel == Panel { alpha: 1.0, ..*p }
    }

    /// Lays the panel under what is already in `rows`; `origin` is the screen position of
    /// their first pixel.
    pub fn under(&self, rows: &mut [&mut [u8]], w: usize, origin: (i32, i32), alpha: f32) {
        let al = (alpha.clamp(0.0, 1.0) * 256.0).round() as u32;
        let (x0, x1) = (self.x.max(origin.0), (self.x + self.w as i32).min(origin.0 + w as i32));
        if x1 <= x0 || al == 0 {
            return;
        }
        for (y, line) in self.px.chunks_exact(self.w * 4).enumerate() {
            let ry = self.y + y as i32 - origin.1;
            if ry < 0 || ry >= rows.len() as i32 {
                continue;
            }
            let src = &line[(x0 - self.x) as usize * 4..(x1 - self.x) as usize * 4];
            let dst = &mut rows[ry as usize][(x0 - origin.0) as usize * 4..(x1 - origin.0) as usize * 4];
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let k = (255 - d[3] as u32) * al;
                for c in 0..4 {
                    d[c] = (d[c] as u32 + (s[c] as u32 * k + 32_640) / 65_280).min(255) as u8;
                }
            }
        }
    }
}

impl Look {
    /// Blur radius of the wallpaper copy for glass (the panel's if there is one).
    pub fn blur_radius(&self) -> Option<usize> {
        self.panel.or(self.theme).map(|t| t.blur)
    }

    pub fn from(s: &Settings) -> Self {
        let mode = match s.color_mode.as_str() {
            "gecis" => Mode::Gradient(match s.grad_dir.as_str() {
                "dikey" => Dir::Vertical,
                "capraz" => Dir::Diagonal,
                _ => Dir::Horizontal,
            }),
            "dagilim" => Mode::Distribute { words: s.dist_unit != "harf", random: s.dist_order == "rastgele" },
            "gokkusagi" => Mode::Rainbow(s.rainbow_speed),
            _ => Mode::Solid,
        };
        let o = s.style_opts();
        Self {
            palette: s.palette(),
            mode,
            alpha: [s.main_alpha, s.next_alpha],
            shadow: s.shadow,
            glow: o.glow,
            glow_size: o.glow_size,
            layered: s.scattered(),
            outline: o.outline,
            outline_color: {
                let c = o.outline_color;
                [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
            },
            glitch: o.glitch,
            // A panel already is a backdrop; both would darken the same spot twice.
            backdrop: if s.panel != "none" && !s.scattered() { 0.0 } else { o.backdrop },
            theme: Theme::of(&s.theme, s.theme_blur),
            panel: Theme::panel(&s.panel, s.theme_blur),
            curve: s.curve,
        }
    }

    pub fn animates(&self) -> bool {
        matches!(self.mode, Mode::Rainbow(v) if v > 0.0) || self.glitch > 0.0
    }

    /// Outline radius (pixels).
    pub fn outline_px(&self, font_px: f32) -> f32 {
        self.outline * font_px * 0.075
    }

    /// How far the glow reaches beyond the text (pixels).
    pub fn glow_reach(&self, font_px: f32) -> f32 {
        if self.glow <= 0.0 {
            0.0
        } else {
            3.0 * self.box_radius(font_px) as f32
        }
    }

    fn box_radius(&self, font_px: f32) -> usize {
        // Three box blurs ≈ Gaussian; total spread ~ 3r.
        (1.0 + self.glow_size * font_px * 0.22).round() as usize
    }
}

/// t (0–255) for each UTF-16 unit of the text in spread mode; empty in other modes.
pub fn tmap(look: &Look, text: &str) -> Vec<u8> {
    let Mode::Distribute { words, random } = look.mode else { return Vec::new() };
    let n = look.palette.len().max(1) as u32;
    let mut out = Vec::with_capacity(text.len());
    let mut unit = 0u32;
    let mut in_word = false;
    let mut prev_idx = u32::MAX;
    let mut idx = 0u32;
    for ch in text.chars() {
        let space = ch.is_whitespace();
        let starts = if words { !space && !in_word } else { !space };
        if starts {
            idx = if random {
                // Fixed per text; neighboring units never share a color.
                let mut i = (mix(fnv(text) ^ unit as u64) % n as u64) as u32;
                if n > 1 && i == prev_idx {
                    i = (i + 1) % n;
                }
                i
            } else {
                unit % n
            };
            prev_idx = idx;
            unit += 1;
        }
        in_word = !space;
        let t = ((idx as f32 + 0.5) / n as f32 * 255.0).round() as u8;
        for _ in 0..ch.len_utf16() {
            out.push(t);
        }
    }
    out
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

pub fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Samples the palette over 0–1 with smooth blending.
fn sample(p: &[[f32; 3]], u: f32) -> [f32; 3] {
    if p.len() == 1 {
        return p[0];
    }
    let f = u.clamp(0.0, 1.0) * (p.len() - 1) as f32;
    let i = (f as usize).min(p.len() - 2);
    lerp3(p[i], p[i + 1], f - i as f32)
}

fn hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let i = h.floor();
    let f = h - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match i as i32 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Rounds a non-negative value to a byte (`f32::round` is a slow call on plain x86-64).
#[inline(always)]
fn to_u8(v: f32) -> u8 {
    (v + 0.5) as u8
}

/// A color times `k`, rounded to bytes (all four channels at once).
#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn glow_px(c: [f32; 4], k: f32) -> [u8; 4] {
    use std::arch::x86_64::*;
    // SSE2 is always there on x86-64.
    unsafe {
        let v = _mm_add_ps(_mm_mul_ps(_mm_loadu_ps(c.as_ptr()), _mm_set1_ps(k)), _mm_set1_ps(0.5));
        let i = _mm_cvttps_epi32(v);
        let s = _mm_packs_epi32(i, i);
        _mm_cvtsi128_si32(_mm_packus_epi16(s, s)).to_ne_bytes()
    }
}
#[cfg(not(target_arch = "x86_64"))]
fn glow_px(c: [f32; 4], k: f32) -> [u8; 4] {
    c.map(|v| to_u8(v * k))
}

/// How much the glow copy is shrunk for a blur radius.
fn glow_shrink(br: usize) -> usize {
    if br >= 10 { 4 } else { 2 }
}

/// The part of the rows with anything in it: (x0, y0, x1, y1), ends excluded.
fn ink_bounds(rows: &[&mut [u8]], w: usize) -> Option<(usize, usize, usize, usize)> {
    let lit = |p: &[u8]| p[0] | p[1] | p[2] != 0;
    let any = |r: &[u8]| r[..w * 4].iter().fold(0u8, |a, &b| a | b) != 0;
    let y0 = rows.iter().position(|r| any(r))?;
    let y1 = rows.iter().rposition(|r| any(r))? + 1;
    let (mut x0, mut x1) = (w, 0);
    for r in &rows[y0..y1] {
        // Only look outside what is already known to be inside.
        if let Some(x) = r[..x0 * 4].chunks_exact(4).position(lit) {
            x0 = x;
        }
        if let Some(x) = r[x1 * 4..w * 4].chunks_exact(4).rposition(lit) {
            x1 += x + 1;
        }
    }
    (x0 < x1).then_some((x0, y0, x1, y1))
}

/// Turns masks into color, keeping its buffers between frames.
#[derive(Default)]
pub struct Composer {
    /// Glow: opacity at half resolution and (in spread mode) premultiplied color.
    ga: Vec<f32>,
    gc: Vec<[f32; 3]>,
    tmp_a: Vec<f32>,
    tmp_c: Vec<[f32; 3]>,
    cols: Vec<[f32; 3]>,
    rows: Vec<[f32; 3]>,
}

impl Composer {
    /// `rows`: the region's rows (BGRX, masks), turned into premultiplied BGRA in place.
    /// `text_box`: the area the text covers (x, y, w, h), in region coordinates.
    pub fn compose(&mut self, look: &Look, rows: &mut [&mut [u8]], w: usize, text_box: (f32, f32, f32, f32), time: f32, font_px: f32) {
        // Regions have wide empty margins (room for motion): paint only around the ink.
        if let Some((x0, y0, x1, y1)) = ink_bounds(rows, w) {
            let (m, f) = if look.glow > 0.0 {
                let br = look.box_radius(font_px);
                let f = glow_shrink(br);
                (3 * (br / f).max(1) * f + 2 * f, f)
            } else {
                (0, 1)
            };
            // Starts on a whole cell of the shrunk glow copy, so the result does not depend on the crop.
            let (cx, cy) = (x0.saturating_sub(m) / f * f, y0.saturating_sub(m) / f * f);
            let (ex, ey) = ((x1 + m).min(w), (y1 + m).min(rows.len()));
            let mut part: Vec<&mut [u8]> = rows[cy..ey].iter_mut().map(|r| &mut r[cx * 4..ex * 4]).collect();
            let (tx, ty, tw, th) = text_box;
            self.paint_ink(look, &mut part, ex - cx, (tx - cx as f32, ty - cy as f32, tw, th), time, font_px);
        }
        if look.backdrop > 0.0 {
            self.backdrop(look, rows, w, font_px);
        }
        if look.glitch > 0.0 {
            glitch(look.glitch, rows, w, time, font_px);
        }
    }

    /// Gives the memory back (nothing is on screen).
    pub fn release(&mut self) {
        *self = Self::default();
    }

    /// Color and glow of the masks in `rows` (see `compose`).
    fn paint_ink(&mut self, look: &Look, rows: &mut [&mut [u8]], w: usize, text_box: (f32, f32, f32, f32), time: f32, font_px: f32) {
        let h = rows.len();
        let (tx, ty, tw, th) = text_box;
        let (tw, th) = (tw.max(1.0), th.max(1.0));
        let pal = &look.palette;
        let n = pal.len();

        // Color tables per column/row (for gradient and rainbow).
        self.cols.clear();
        self.rows.clear();
        match look.mode {
            Mode::Gradient(Dir::Horizontal) => self.cols.extend((0..w).map(|x| sample(pal, (x as f32 - tx) / tw))),
            Mode::Gradient(Dir::Vertical) => self.rows.extend((0..h).map(|y| sample(pal, (y as f32 - ty) / th))),
            Mode::Rainbow(speed) => {
                let shift = time * speed * 0.35;
                self.cols.extend((0..w).map(|x| hsv((x as f32 - tx) / tw * 0.85 - shift, 0.72, 1.0)));
            }
            _ => {}
        }
        let (cols, rws) = (&self.cols, &self.rows);
        // Color by position (and by t in spread mode).
        let color_at = |t: f32, x: usize, y: usize| -> [f32; 3] {
            match look.mode {
                Mode::Solid => pal[0],
                Mode::Gradient(Dir::Horizontal) | Mode::Rainbow(_) => cols[x],
                Mode::Gradient(Dir::Vertical) => rws[y],
                Mode::Gradient(Dir::Diagonal) => sample(pal, ((x as f32 - tx) / tw + (y as f32 - ty) / th) * 0.5),
                Mode::Distribute { .. } => pal[((t * n as f32) as usize).min(n - 1)],
            }
        };
        let tval = |p: &[u8]| (p[0] as f32 / p[1] as f32).min(1.0);
        let dist = matches!(look.mode, Mode::Distribute { .. });

        // Neon: blur a shrunk copy of the text (even smaller for a wide glow).
        let glow_on = look.glow > 0.0;
        let br = look.box_radius(font_px);
        let f = glow_shrink(br);
        let ff = f as f32;
        let (hw, hh) = (w.div_ceil(f), h.div_ceil(f));
        if glow_on {
            self.ga.clear();
            self.ga.resize(hw * hh, 0.0);
            if dist {
                self.gc.clear();
                self.gc.resize(hw * hh, [0.0; 3]);
            }
            for (y, row) in rows.iter().enumerate() {
                let base = (y / f) * hw;
                for (x, p) in row.chunks_exact(4).enumerate() {
                    if p[1] == 0 {
                        continue;
                    }
                    let a = p[1] as f32 / (255.0 * ff * ff);
                    self.ga[base + x / f] += a;
                    if dist {
                        let c = color_at(tval(p), x, y);
                        let g = &mut self.gc[base + x / f];
                        for i in 0..3 {
                            g[i] += c[i] * a;
                        }
                    }
                }
            }
            let r = (br / f).max(1);
            self.tmp_a.resize(hw * hh, 0.0);
            for _ in 0..3 {
                box_h(&self.ga, &mut self.tmp_a, hw, hh, r);
                box_v(&self.tmp_a, &mut self.ga, hw, hh, r);
            }
            if dist {
                self.tmp_c.resize(hw * hh, [0.0; 3]);
                for _ in 0..3 {
                    box_h(&self.gc, &mut self.tmp_c, hw, hh, r);
                    box_v(&self.tmp_c, &mut self.gc, hw, hh, r);
                }
            }
        }
        let k = look.glow * 3.2;
        // Upscaling tables: (x0, x1, weight) for each column.
        let wv = look.glow * 0.45;
        let xtab: Vec<(usize, usize, f32)> = if glow_on {
            (0..w)
                .map(|x| {
                    let fx = ((x as f32 + 0.5) / ff - 0.5).clamp(0.0, (hw - 1) as f32);
                    (fx as usize, (fx as usize + 1).min(hw - 1), fx.fract())
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut rowa = vec![0.0f32; if glow_on { hw } else { 0 }];
        // Small cells whose glow is above the threshold: the remaining empty pixels are skipped fast
        // (in the scattered layout most of a region is empty).
        let mut hot = vec![false; if glow_on { hw } else { 0 }];
        let mut rowc = vec![[0.0f32; 3]; if glow_on && dist { hw } else { 0 }];

        for (y, row) in rows.iter_mut().enumerate() {
            let mut row_glow = false;
            if glow_on {
                // Blend two rows of the small copy vertically into this row.
                let fy = ((y as f32 + 0.5) / ff - 0.5).clamp(0.0, (hh - 1) as f32);
                let (y0, wy) = (fy as usize, fy.fract());
                let y1 = (y0 + 1).min(hh - 1);
                let (r0, r1) = (&self.ga[y0 * hw..(y0 + 1) * hw], &self.ga[y1 * hw..(y1 + 1) * hw]);
                let mut mx = 0.0f32;
                for i in 0..hw {
                    rowa[i] = r0[i] + (r1[i] - r0[i]) * wy;
                    hot[i] = rowa[i] * k >= 0.002;
                    mx = mx.max(rowa[i]);
                }
                row_glow = mx * k >= 0.002;
                if dist && row_glow {
                    let (c0, c1) = (&self.gc[y0 * hw..(y0 + 1) * hw], &self.gc[y1 * hw..(y1 + 1) * hw]);
                    for i in 0..hw {
                        for j in 0..3 {
                            rowc[i][j] = c0[i][j] + (c1[i][j] - c0[i][j]) * wy;
                        }
                    }
                }
            }
            for (x, p) in row.chunks_exact_mut(4).enumerate() {
                let empty = p[0] | p[1] | p[2] == 0;
                if empty && !row_glow {
                    continue;
                }
                let mut ga = 0.0;
                let mut gx = (0usize, 0usize, 0.0f32);
                if row_glow {
                    gx = xtab[x];
                    if empty && !hot[gx.0] && !hot[gx.1] {
                        continue;
                    }
                    let a = rowa[gx.0] + (rowa[gx.1] - rowa[gx.0]) * gx.2;
                    ga = (a * k).min(1.0);
                }
                if empty && ga < 0.002 {
                    continue;
                }
                if empty && !dist {
                    // Only glow here (most of the lit pixels).
                    let gc = color_at(0.0, x, y);
                    p.copy_from_slice(&glow_px([gc[2], gc[1], gc[0], 1.0], ga * 255.0));
                    continue;
                }
                let at = p[1] as f32 / 255.0;
                let mut c = if at > 0.0 { color_at(if dist { tval(p) } else { 0.0 }, x, y) } else { [0.0; 3] };
                if glow_on {
                    // Neon tube: the inside of the text shifts toward white as it glows.
                    for v in &mut c {
                        *v += (1.0 - *v) * wv;
                    }
                }
                let gc = if ga < 0.002 {
                    ga = 0.0;
                    [0.0; 3]
                } else if dist {
                    let (x0, x1, wx) = gx;
                    let a = (rowa[x0] + (rowa[x1] - rowa[x0]) * wx).max(1e-6);
                    let m = |i: usize| (rowc[x0][i] + (rowc[x1][i] - rowc[x0][i]) * wx) / a;
                    [m(0), m(1), m(2)]
                } else {
                    color_at(0.0, x, y)
                };
                let sh = p[2] as f32 / 255.0;
                // Text > glow > shadow/outline (the shadow is already erased under the text).
                let a = at + (1.0 - at) * ga + (1.0 - ga) * sh;
                let oc = &look.outline_color;
                let out = |i: usize| {
                    to_u8((c[i] * at + (1.0 - at) * (gc[i] * ga + (1.0 - ga) * sh * oc[i])) * 255.0)
                };
                p[0] = out(2);
                p[1] = out(1);
                p[2] = out(0);
                p[3] = to_u8(a * 255.0);
            }
        }
    }

    /// Glass letters: replaces the text's fill (where `mask`, the text coverage taken before
    /// `compose`, is set) with the wallpaper behind it, bent near the edges like a lens, with
    /// light caught on the edges facing up-left and a little shade on the others. The shadow
    /// and glow around the letters stay as they are.
    /// `origin`: screen position of the region's first pixel.
    #[allow(clippy::too_many_arguments)]
    pub fn glass_text(&mut self, t: &Theme, rows: &mut [&mut [u8]], mask: &[u8], w: usize, origin: (f32, f32), wall: Option<&WallBlur>, font_px: f32) {
        let h = rows.len();
        if w == 0 || h == 0 || mask.len() < w * h {
            return;
        }
        // Height of the glass: the coverage blurred, so it rises smoothly from the edges inward.
        let r = ((font_px * 0.045).round() as usize).max(1);
        // Only the part with letters (and the reach of the blur around it).
        let row_ink = |y: usize| mask[y * w..(y + 1) * w].iter().any(|&m| m != 0);
        let Some(y0) = (0..h).find(|&y| row_ink(y)) else { return };
        let y1 = (y0..h).rev().find(|&y| row_ink(y)).map_or(y0, |y| y) + 1;
        let (mut x0, mut x1) = (w, 0);
        for line in mask[y0 * w..y1 * w].chunks_exact(w) {
            if let Some(a) = line.iter().position(|&m| m != 0) {
                x0 = x0.min(a);
                x1 = x1.max(line.iter().rposition(|&m| m != 0).unwrap_or(a) + 1);
            }
        }
        let m = 2 * r + 1;
        let (cx, cy, ex, ey) = (x0.saturating_sub(m), y0.saturating_sub(m), (x1 + m).min(w), (y1 + m).min(h));
        let (full_w, origin) = (w, (origin.0 + cx as f32, origin.1 + cy as f32));
        let (w, h) = (ex - cx, ey - cy);
        let cover = |x: usize, y: usize| mask[(y + cy) * full_w + x + cx];
        self.ga.clear();
        for y in cy..ey {
            self.ga.extend(mask[y * full_w + cx..y * full_w + ex].iter().map(|&m| m as f32 / 255.0));
        }
        self.tmp_a.clear();
        self.tmp_a.resize(w * h, 0.0);
        for _ in 0..2 {
            box_h(&self.ga, &mut self.tmp_a, w, h, r);
            box_v(&self.tmp_a, &mut self.ga, w, h, r);
        }
        let hg = &self.ga;
        // Steepest slope of the blurred height is about 1 / (2r + 1) per pixel at an edge.
        let slope = 2.0 * r as f32 + 1.0;
        let bend = font_px * 0.4 * t.refract;
        let light = (-0.45f32, -0.89f32);
        for (y, row) in rows[cy..ey].iter_mut().enumerate() {
            let row = &mut row[cx * 4..ex * 4];
            for x in 0..w {
                let m = cover(x, y);
                if m == 0 {
                    continue;
                }
                let m = m as f32 / 255.0;
                let px = &mut row[x * 4..x * 4 + 4];
                let a = px[3] as f32 / 255.0;
                // The text's own color (premultiplied, mostly text where the mask is full).
                let own = if a > 0.0 { [px[2] as f32 / 255.0 / a, px[1] as f32 / 255.0 / a, px[0] as f32 / 255.0 / a] } else { [1.0; 3] };
                let at = |xx: usize, yy: usize| hg[yy * w + xx];
                let (xl, xr) = (x.saturating_sub(1), (x + 1).min(w - 1));
                let (yu, yd) = (y.saturating_sub(1), (y + 1).min(h - 1));
                // Slope, scaled to about 1 at the edges; points inward.
                let gx = (at(xr, y) - at(xl, y)) * 0.5 * slope;
                let gy = (at(x, yd) - at(x, yu)) * 0.5 * slope;
                let g = (gx * gx + gy * gy).sqrt().min(1.0);
                // How deep inside the letter (0 at the edge, 1 in the middle of a stroke).
                let depth = ((at(x, y) - 0.5) * 2.0).clamp(0.0, 1.0);
                let (sx, sy) = (origin.0 + x as f32 + 0.5 - gx * bend, origin.1 + y as f32 + 0.5 - gy * bend);
                let mut c = match wall {
                    Some(wb) => wb.at(sx, sy),
                    None => own,
                };
                let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
                for v in &mut c {
                    *v = (lum + (*v - lum) * t.sat).clamp(0.0, 1.0);
                }
                for i in 0..3 {
                    c[i] = c[i] * (1.0 - t.tint_a) + t.tint[i] * t.tint_a;
                    c[i] = c[i] * (1.0 - t.own) + own[i].min(1.0) * t.own;
                }
                // Outward normal against the light: edges facing up-left catch it, the others
                // are a little darker, which gives the letters their volume.
                let (nx, ny) = if g > 1e-4 { (-gx / g, -gy / g) } else { (0.0, 0.0) };
                let facing = nx * light.0 + ny * light.1;
                // Bright edge on the lit side, a softer reflection on the other, a slight lift
                // in the body (light passing through the glass) and a darker band just inside
                // the edge, which outlines the letter.
                let rim = g.powf(1.5);
                let hl = (t.rim * rim * (1.0 * facing.max(0.0) + 0.55 * (-facing).max(0.0) + 0.2)).min(1.0);
                let band = t.rim * 0.22 * g * (1.0 - g) * 4.0 * (1.0 - depth);
                let lift = 0.06 * t.rim * depth;
                for v in &mut c {
                    *v = *v * (1.0 - band) + (1.0 - *v) * lift;
                    *v = (*v + (1.0 - *v) * hl).clamp(0.0, 1.0);
                }
                let keep = 1.0 - m;
                px[0] = to_u8(c[2] * m * 255.0 + px[0] as f32 * keep);
                px[1] = to_u8(c[1] * m * 255.0 + px[1] as f32 * keep);
                px[2] = to_u8(c[0] * m * 255.0 + px[2] as f32 * keep);
                px[3] = to_u8((m + a * keep) * 255.0);
            }
        }
    }

    /// Readability backdrop: a soft-edged dark patch from a very blurred copy of the text,
    /// under everything.
    fn backdrop(&mut self, look: &Look, rows: &mut [&mut [u8]], w: usize, font_px: f32) {
        let h = rows.len();
        let f = 8usize;
        let (hw, hh) = (w.div_ceil(f), h.div_ceil(f));
        self.ga.clear();
        self.ga.resize(hw * hh, 0.0);
        for (y, row) in rows.iter().enumerate() {
            let base = (y / f) * hw;
            for x in 0..w {
                let a = row[x * 4 + 3];
                if a != 0 {
                    self.ga[base + x / f] += a as f32 / (255.0 * (f * f) as f32);
                }
            }
        }
        let r = ((font_px * 0.45) / f as f32).round().max(1.0) as usize;
        self.tmp_a.resize(hw * hh, 0.0);
        for _ in 0..3 {
            box_h(&self.ga, &mut self.tmp_a, hw, hh, r);
            box_v(&self.tmp_a, &mut self.ga, hw, hh, r);
        }
        let strength = look.backdrop * 0.75;
        // Per column: the two cells to blend and the weight. Per row: the cells, already blended
        // vertically. Most of a region is empty; pixels between two empty cells are skipped.
        let xtab: Vec<(usize, usize, f32)> = (0..w)
            .map(|x| {
                let fx = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (hw - 1) as f32);
                (fx as usize, (fx as usize + 1).min(hw - 1), fx.fract())
            })
            .collect();
        let mut cells = vec![0.0f32; hw];
        for (y, row) in rows.iter_mut().enumerate() {
            let fy = ((y as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (hh - 1) as f32);
            let (y0, wy) = (fy as usize, fy.fract());
            let y1 = (y0 + 1).min(hh - 1);
            let (r0, r1) = (&self.ga[y0 * hw..(y0 + 1) * hw], &self.ga[y1 * hw..(y1 + 1) * hw]);
            let mut most = 0.0f32;
            for i in 0..hw {
                cells[i] = r0[i] + (r1[i] - r0[i]) * wy;
                most = most.max(cells[i]);
            }
            if most <= 0.01 {
                continue;
            }
            for (x, p) in row.chunks_exact_mut(4).enumerate() {
                let (x0, x1, wx) = xtab[x];
                if cells[x0] <= 0.01 && cells[x1] <= 0.01 {
                    continue;
                }
                let v = cells[x0] + (cells[x1] - cells[x0]) * wx;
                // Soft threshold: solid around the text, fading out softly beyond.
                let t = ((v - 0.01) / 0.07).clamp(0.0, 1.0);
                let bd = t * t * (3.0 - 2.0 * t) * strength;
                if bd < 0.004 {
                    continue;
                }
                let keep = 1.0 - p[3] as f32 / 255.0;
                // Dark backdrop (premultiplied, almost black).
                let add = bd * keep;
                for c in 0..3 {
                    p[c] = (p[c] as f32 + add * 12.0).min(255.0) as u8;
                }
                p[3] = (p[3] as f32 + add * 255.0).round().min(255.0) as u8;
            }
        }
    }
}

/// Glitch: now and then horizontal strips shift and the red and blue channels split.
fn glitch(amount: f32, rows: &mut [&mut [u8]], w: usize, time: f32, font_px: f32) {
    let h = rows.len();
    let bucket = (time * 14.0) as u64;
    // Color split: slight on every frame, strong now and then.
    let burst = (mix(bucket ^ 0xA5) % 100) as f32 / 100.0 < 0.25 * amount + 0.05;
    let d = ((font_px * 0.06 * amount * if burst { 2.5 } else { 1.0 }).round() as usize).clamp(1, 24);
    let mut tmp = vec![0u8; w * 4];
    // Rows above and below the text stay empty.
    for row in rows.iter_mut().filter(|r| r.iter().fold(0u8, |a, &b| a | b) != 0) {
        tmp.copy_from_slice(row);
        for x in 0..w {
            let r = if x >= d { tmp[(x - d) * 4 + 2] } else { 0 };
            let b = if x + d < w { tmp[(x + d) * 4] } else { 0 };
            let g = tmp[x * 4 + 1];
            let a = tmp[x * 4 + 3].max(r).max(b);
            let p = &mut row[x * 4..x * 4 + 4];
            p[0] = b;
            p[1] = g;
            p[2] = r;
            p[3] = a;
        }
    }
    // Strip shifts: only on "burst" frames.
    if !burst {
        return;
    }
    let band_h = ((font_px * 0.18) as usize).max(3);
    let max_shift = (font_px * 0.35 * amount).max(2.0);
    let mut y = 0;
    let mut band = 0u64;
    while y < h {
        let bh = band_h + (mix(bucket * 31 + band) % band_h as u64) as usize;
        let roll = mix(bucket.wrapping_mul(7919) ^ band.wrapping_mul(104_729));
        if roll % 100 < (35.0 * amount) as u64 + 8 {
            let shift = (((roll >> 8) % 1000) as f32 / 1000.0 - 0.5) * 2.0 * max_shift;
            let s = shift.round() as isize;
            for row in rows[y..(y + bh).min(h)].iter_mut() {
                tmp.copy_from_slice(row);
                for x in 0..w as isize {
                    let src = x - s;
                    let px = &mut row[x as usize * 4..x as usize * 4 + 4];
                    if src < 0 || src >= w as isize {
                        px.copy_from_slice(&[0, 0, 0, 0]);
                    } else {
                        px.copy_from_slice(&tmp[src as usize * 4..src as usize * 4 + 4]);
                    }
                }
            }
        }
        y += bh;
        band += 1;
    }
}


/// Pixel type that can be blurred.
trait Px: Copy + Default {
    fn add(&mut self, o: Self, s: f32);
    fn scaled(self, s: f32) -> Self;
}
impl Px for f32 {
    fn add(&mut self, o: Self, s: f32) {
        *self += o * s;
    }
    fn scaled(self, s: f32) -> Self {
        self * s
    }
}
impl Px for [f32; 3] {
    fn add(&mut self, o: Self, s: f32) {
        for i in 0..3 {
            self[i] += o[i] * s;
        }
    }
    fn scaled(self, s: f32) -> Self {
        [self[0] * s, self[1] * s, self[2] * s]
    }
}

/// Horizontal box blur (outside the edge = 0).
fn box_h<T: Px>(src: &[T], dst: &mut [T], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    for y in 0..h {
        let s = &src[y * w..(y + 1) * w];
        let d = &mut dst[y * w..(y + 1) * w];
        let mut acc = T::default();
        for v in s.iter().take(r.min(w)) {
            acc.add(*v, 1.0);
        }
        for x in 0..w {
            if x + r < w {
                acc.add(s[x + r], 1.0);
            }
            d[x] = acc.scaled(inv);
            if x >= r {
                acc.add(s[x - r], -1.0);
            }
        }
    }
}

/// Vertical box blur (outside the edge = 0).
fn box_v<T: Px>(src: &[T], dst: &mut [T], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let mut acc = vec![T::default(); w];
    for y in 0..r.min(h) {
        for x in 0..w {
            acc[x].add(src[y * w + x], 1.0);
        }
    }
    for y in 0..h {
        if y + r < h {
            for x in 0..w {
                acc[x].add(src[(y + r) * w + x], 1.0);
            }
        }
        for x in 0..w {
            dst[y * w + x] = acc[x].scaled(inv);
        }
        if y >= r {
            for x in 0..w {
                acc[x].add(src[(y - r) * w + x], -1.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(mode: Mode, n: usize) -> Look {
        Look { palette: vec![[1.0; 3]; n], mode, alpha: [1.0; 2], shadow: 0.0, glow: 0.0, glow_size: 0.5, layered: false, theme: None, panel: None, curve: 0.0, outline: 0.0, outline_color: [0.0; 3], glitch: 0.0, backdrop: 0.0 }
    }

    #[test]
    fn distributes_by_word_and_char() {
        let l = look(Mode::Distribute { words: true, random: false }, 3);
        let t = tmap(&l, "ab cd");
        assert_eq!(t.len(), 5);
        assert_eq!(t[0], t[1]);
        assert_ne!(t[0], t[3]);
        let l = look(Mode::Distribute { words: false, random: true }, 3);
        let t = tmap(&l, "abcdef");
        assert!(t.windows(2).all(|w| w[0] != w[1]), "neighboring letters must not share a color");
        assert!(tmap(&look(Mode::Solid, 1), "ab").is_empty());
    }

    #[test]
    fn blur_keeps_energy() {
        let (w, h) = (21, 21);
        let mut a = vec![0.0f32; w * h];
        a[10 * w + 10] = 1.0;
        let mut b = vec![0.0f32; w * h];
        box_h(&a, &mut b, w, h, 2);
        box_v(&b, &mut a, w, h, 2);
        let sum: f32 = a.iter().sum();
        assert!((sum - 1.0).abs() < 1e-4, "{sum}");
        assert!(a[10 * w + 12] > 0.0 && a[10 * w + 13] == 0.0);
    }
}

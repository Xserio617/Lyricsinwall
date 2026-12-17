//! Painting: turns the masks the renderer leaves into real color.
//!
//! The renderer leaves three channels in every pixel:
//! - green (G): text opacity
//! - blue (B): G × t; t is the palette position of that letter/word in "spread" mode
//! - red (R): shadow opacity (erased by itself where it falls under the text)
//!
//! This applies the color mode (solid, gradient, spread, rainbow) and, if wanted,
//! adds a neon glow from a blurred copy of the text.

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
}

impl Look {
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
            layered: o.scatter,
            outline: o.outline,
            outline_color: {
                let c = o.outline_color;
                [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0]
            },
            glitch: o.glitch,
            backdrop: o.backdrop,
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
        let f = if br >= 10 { 4 } else { 2 };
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
                for x in 0..w {
                    let p = &row[x * 4..x * 4 + 4];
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
            for x in 0..w {
                let p = &mut row[x * 4..x * 4 + 4];
                let mut ga = 0.0;
                let mut gx = (0usize, 0usize, 0.0f32);
                if row_glow {
                    gx = xtab[x];
                    if !hot[gx.0] && !hot[gx.1] && p[0] | p[1] | p[2] == 0 {
                        continue;
                    }
                    let a = rowa[gx.0] + (rowa[gx.1] - rowa[gx.0]) * gx.2;
                    ga = (a * k).min(1.0);
                }
                if p[0] | p[1] | p[2] == 0 && ga < 0.002 {
                    continue;
                }
                let at = p[1] as f32 / 255.0;
                let mut c = if at > 0.0 { color_at(if dist { tval(p) } else { 0.0 }, x, y) } else { [0.0; 3] };
                if glow_on {
                    // Neon tube: the inside of the text shifts toward white as it glows.
                    let wv = look.glow * 0.45;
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
                    ((c[i] * at + (1.0 - at) * (gc[i] * ga + (1.0 - ga) * sh * oc[i])) * 255.0).round().min(255.0) as u8
                };
                p[0] = out(2);
                p[1] = out(1);
                p[2] = out(0);
                p[3] = (a.min(1.0) * 255.0).round() as u8;
            }
        }
        if look.backdrop > 0.0 {
            self.backdrop(look, rows, w, font_px);
        }
        if look.glitch > 0.0 {
            glitch(look.glitch, rows, w, time, font_px);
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
        for (y, row) in rows.iter_mut().enumerate() {
            let fy = ((y as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (hh - 1) as f32);
            let (y0, wy) = (fy as usize, fy.fract());
            let y1 = (y0 + 1).min(hh - 1);
            for x in 0..w {
                let fx = ((x as f32 + 0.5) / f as f32 - 0.5).clamp(0.0, (hw - 1) as f32);
                let (x0, wx) = (fx as usize, fx.fract());
                let x1 = (x0 + 1).min(hw - 1);
                let g = |yy: usize| self.ga[yy * hw + x0] + (self.ga[yy * hw + x1] - self.ga[yy * hw + x0]) * wx;
                let v = g(y0) + (g(y1) - g(y0)) * wy;
                // Soft threshold: solid around the text, fading out softly beyond.
                let t = ((v - 0.01) / 0.07).clamp(0.0, 1.0);
                let bd = t * t * (3.0 - 2.0 * t) * strength;
                if bd < 0.004 {
                    continue;
                }
                let p = &mut row[x * 4..x * 4 + 4];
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
    for row in rows.iter_mut() {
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
        Look { palette: vec![[1.0; 3]; n], mode, alpha: [1.0; 2], shadow: 0.0, glow: 0.0, glow_size: 0.5, layered: false, outline: 0.0, outline_color: [0.0; 3], glitch: 0.0, backdrop: 0.0 }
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

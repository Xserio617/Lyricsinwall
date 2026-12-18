//! Styles: pure functions that turn song time into blocks to draw on screen.
//!
//! Every style has the form `fn(&Ctx, &mut dyn Measure) -> Output` and keeps no state.
//! Randomness is derived from the line number and the song, so the same moment always
//! gives the same picture. To add a style: write a function and add it to the
//! `STYLES` list (the list in the UI: src/ui/settings.html).

use crate::lyrics::Line;
use crate::settings::Settings;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Role {
    /// Size of the current line.
    Main,
    /// Small line (next line etc.), 60% of the main size.
    Next,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Split {
    /// Every non-space character is a unit.
    Chars,
    /// Every space-separated word is a unit.
    Words,
}

/// Transform applied to a block or unit. Shifts in pixels, rotation in degrees.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Fx {
    pub dx: f32,
    pub dy: f32,
    pub scale: f32,
    pub rot: f32,
    pub alpha: f32,
    /// Bends a block along a circle: 1 / radius (pixels). Positive: the circle's center is
    /// below the text (the ends go down, like text on top of a ring); negative: above.
    /// Used on blocks only (not on units).
    pub bend: f32,
}

impl Fx {
    pub const ID: Fx = Fx { dx: 0.0, dy: 0.0, scale: 1.0, rot: 0.0, alpha: 1.0, bend: 0.0 };
    pub fn alpha(a: f32) -> Fx {
        Fx { alpha: a, ..Fx::ID }
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    pub text: String,
    pub role: Role,
    /// Top-left corner of the text box (screen pixels).
    pub x: f32,
    pub y: f32,
    /// Width of the text box (the line wraps at this width).
    pub w: f32,
    pub align: Align,
    pub fx: Fx,
    /// Per-unit transforms; there must be as many as `split_units` returns.
    pub units: Option<(Split, Vec<Fx>)>,
}

pub trait Measure {
    /// (width, height) of `text` laid out at width `w`.
    fn size(&mut self, text: &str, role: Role, w: f32, align: Align) -> (f32, f32);
}

pub struct Ctx<'a> {
    pub lines: &'a [Line],
    /// Song time (ms), offset included.
    pub song_ms: i64,
    /// Continuously running clock (s): for motion independent of the song, like jitter and waves.
    pub wall: f32,
    /// Seed specific to the song.
    pub seed: u64,
    pub s: &'a Settings,
    /// Work area: x, y, width, height (pixels).
    pub area: (f32, f32, f32, f32),
    /// DPI scale (1.0 = 100%).
    pub scale: f32,
    /// Title card: (title, artist, seconds since the song changed).
    pub card: Option<(&'a str, &'a str, f32)>,
    /// Current sound (for sound reaction).
    pub audio: Audio,
    /// How far the song has got (0–1), if its length is known.
    pub progress: Option<f32>,
    /// Whether the playing song has an album cover (for the title card).
    pub has_cover: bool,
}

/// Current summary of the sound the computer plays (values around 0–1).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Audio {
    /// Bass energy.
    pub bass: f32,
    /// Treble energy.
    pub treble: f32,
    /// Overall level.
    pub level: f32,
    /// Pulse that decays with the time since the last beat (1 on the beat).
    pub beat: f32,
    /// Ratio of the sound to the average of the last few seconds (1 = usual, 2 = twice as loud).
    pub loud: f32,
}

/// How long the title card stays on screen (s).
pub const CARD_SECS: f32 = 4.0;

pub struct Output {
    pub blocks: Vec<Block>,
    /// true if the next frame may differ (draw often).
    pub animating: bool,
    /// Things that are not text: the progress line, the album cover.
    pub shapes: Vec<Shape>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShapeKind {
    /// Progress line; the value is how far the song has got (0–1).
    Bar(f32),
    /// The album cover.
    Cover,
}

/// A shape on screen (screen pixels).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub alpha: f32,
}

type StyleFn = fn(&Ctx, &mut dyn Measure) -> Output;

/// (id, function). Names and descriptions live in the UI.
pub const STYLES: &[(&str, StyleFn)] = &[
    ("sade", sade),
    ("titrek", titrek),
    ("daktilo", daktilo),
    ("pop", pop),
    ("dalga", dalga),
    ("akis", akis),
    ("yagmur", yagmur),
    ("ruzgar", ruzgar),
    ("patlama", patlama),
    // Random must always stay last (it picks among the others).
    ("rastgele", rastgele),
];

pub fn is_known(id: &str) -> bool {
    STYLES.iter().any(|(k, _)| *k == id)
}

pub fn frame(c: &Ctx, m: &mut dyn Measure) -> Output {
    let f = STYLES
        .iter()
        .find(|(k, _)| *k == c.s.style)
        .map(|(_, f)| *f)
        .unwrap_or(sade);
    let mut out = f(c, m);
    let scattered = c.s.scattered();
    if !scattered {
        prev_line(c, m, &mut out);
    }
    if c.s.karaoke {
        karaoke(c, m, &mut out);
    }
    neon_sign(c, &mut out);
    if c.s.layout == "scattered" {
        scatter(c, m, &mut out);
    } else if scattered {
        compose(c, m, &mut out);
    } else {
        progress_bar(c, m, &mut out);
    }
    if c.s.gap_dots {
        gap_dots(c, m, &mut out);
    }
    if let Some(card) = c.card {
        title_card(c, m, card, &mut out);
    }
    react(c, &mut out);
    out
}

/// Sound reaction: bass makes the text grow and shrink, treble makes letters tremble, the
/// text dims a little in silence; if on, all lyrics shake together on beats.
fn react(c: &Ctx, out: &mut Output) {
    let o = c.s.style_opts();
    let k = o.react;
    let au = c.audio;
    if k <= 0.0 || au == Audio::default() {
        return;
    }
    let pulse = 1.0 + 0.16 * k * (au.bass * au.bass).min(1.0) + 0.06 * k * au.beat;
    let jitter = c.px(2.5) * k * (au.treble - 0.35).max(0.0);
    let dim = 1.0 - 0.35 * k * (1.0 - au.level.min(1.0));
    // Shake: a new direction on each beat, fading with the pulse.
    let (sx, sy) = if o.shake && au.beat > 0.02 {
        let n = (c.wall * 1000.0) as u64 / 45;
        let amp = c.px(9.0) * k * au.beat;
        ((rnd(n, 1, 61) - 0.5) * 2.0 * amp, (rnd(n, 2, 62) - 0.5) * 2.0 * amp)
    } else {
        (0.0, 0.0)
    };
    let t = (c.wall * 60.0) as u64;
    for (j, b) in out.blocks.iter_mut().enumerate() {
        let main = b.role == Role::Main;
        if main {
            b.fx.scale *= pulse;
            b.fx.alpha *= dim;
        }
        b.fx.dx += sx;
        b.fx.dy += sy;
        if jitter > 0.05 {
            if let Some((_, units)) = &mut b.units {
                for (u, f) in units.iter_mut().enumerate() {
                    f.dx += (rnd(t, (j * 997 + u) as u64, 63) - 0.5) * jitter;
                    f.dy += (rnd(t, (j * 997 + u) as u64, 64) - 0.5) * jitter;
                }
            } else {
                b.fx.dx += (rnd(t, j as u64, 63) - 0.5) * jitter;
                b.fx.dy += (rnd(t, j as u64, 64) - 0.5) * jitter;
            }
        }
    }
    out.animating = true;
}

/// The previous line, small and dim, above the current one.
fn prev_line(c: &Ctx, m: &mut dyn Measure, out: &mut Output) {
    if !c.s.show_prev || c.s.style == "akis" {
        return;
    }
    let Some(i) = c.cur().filter(|&i| i > 0) else { return };
    let text = c.text(i);
    // The current line's block (in Typewriter only its start is typed so far).
    let Some(mb) = out
        .blocks
        .iter()
        .find(|b| b.role == Role::Main && b.text == text)
        .or_else(|| out.blocks.iter().find(|b| b.role == Role::Main && text.starts_with(b.text.trim_end_matches(['▍', '\u{2007}']))))
    else {
        return;
    };
    let (x, w, align, y) = (mb.x, mb.w, mb.align, mb.y);
    let pt = c.text(i - 1);
    let (_, ph) = m.size(&pt, Role::Next, w, align);
    let since = c.since(i);
    let a = 0.75 * ease_out(since / 350.0);
    let rise = (1.0 - ease_out(since / 350.0)) * c.px(8.0);
    out.blocks.insert(0, Block { text: pt, role: Role::Next, x, y: y - ph - c.px(6.0) + rise, w, align, fx: Fx::alpha(a), units: None });
    if since < 350.0 {
        out.animating = true;
    }
}

/// Thin line under the lyrics showing how far the song has got.
fn progress_bar(c: &Ctx, m: &mut dyn Measure, out: &mut Output) {
    let (true, Some(p)) = (c.s.progress_bar, c.progress) else { return };
    if c.lines.is_empty() {
        return;
    }
    let (x, w, cy) = c.anchor();
    let align = c.align();
    let (_, mh) = m.size("Ag", Role::Main, w, align);
    let below = if c.s.show_next { c.px(6.0) + m.size("Ag", Role::Next, w, align).1 } else { 0.0 };
    let bw = (w * 0.42).min(c.px(520.0));
    let bx = match align {
        Align::Left => x,
        Align::Right => x + w - bw,
        Align::Center => x + (w - bw) / 2.0,
    };
    let h = c.px(3.0).max(2.0);
    out.shapes.push(Shape { kind: ShapeKind::Bar(p.clamp(0.0, 1.0)), x: bx, y: cy + mh / 2.0 + below + c.px(14.0), w: bw, h, alpha: 1.0 });
}

/// Neon sign (with the glow): when a line arrives its letters flicker on one by one, like
/// tubes warming up, and every few seconds one letter buzzes off and on.
fn neon_sign(c: &Ctx, out: &mut Output) {
    let o = c.s.style_opts();
    if !o.neon_sign || o.glow <= 0.0 {
        return;
    }
    let cur = c.cur().map(|i| (c.text(i), c.since(i)));
    // The buzzing letter: a new one every 2.6 s, flickering for its first 0.4 s.
    let slot = (c.wall / 2.6) as u64;
    let in_slot = c.wall - slot as f32 * 2.6;
    let buzz_on = in_slot < 0.4;
    let mut busy = buzz_on;
    for (j, b) in out.blocks.iter_mut().enumerate() {
        if b.role != Role::Main {
            continue;
        }
        if b.units.is_none() {
            let n = split_units(&b.text, Split::Chars).len();
            b.units = Some((Split::Chars, vec![Fx::ID; n]));
        }
        let arriving = cur.as_ref().filter(|(t, _)| *t == b.text).map(|(_, since)| *since);
        let Some((_, fxs)) = &mut b.units else { continue };
        let n = fxs.len();
        if n == 0 {
            continue;
        }
        let buzz = (hash(slot, j as u64, 0xB22) % n as u64) as usize;
        for (k, f) in fxs.iter_mut().enumerate() {
            let mut a = 1.0;
            if let Some(since) = arriving {
                // Each letter lights at its own moment in the first ~0.45 s, flickering briefly.
                let start = 40.0 + rnd(c.seed ^ b.text.len() as u64, k as u64, 0x7E0) * 380.0;
                let e = since - start;
                if e < 0.0 {
                    a = 0.06;
                } else if e < 220.0 {
                    let step = (e / 45.0) as u64;
                    a = if hash(k as u64, step, 0xF1C) % 3 == 0 { 0.15 } else { 1.0 };
                }
                if since < 700.0 {
                    busy = true;
                }
            }
            if buzz_on && k == buzz {
                let step = (in_slot * 22.0) as u64;
                a *= if hash(slot, step, 0xB0B) % 2 == 0 { 0.2 } else { 1.0 };
            }
            f.alpha *= a;
        }
    }
    if busy {
        out.animating = true;
    }
}

/// Title card: when the song changes, the title and artist appear above the lyrics, then fade.
fn title_card(c: &Ctx, m: &mut dyn Measure, (title, artist, age): (&str, &str, f32), out: &mut Output) {
    if title.is_empty() || age >= CARD_SECS {
        return;
    }
    let (x, w, cy) = c.anchor();
    let align = c.align();
    let a = ease_out(age / 0.45) * (1.0 - ease_out((age - (CARD_SECS - 0.7)) / 0.7));
    let rise = (1.0 - ease_out(age / 0.6)) * c.px(10.0);
    let (_, mh) = m.size("Ag", Role::Main, w, align);
    let (_, th) = m.size(title, Role::Main, w, align);
    let (_, ah) = m.size(artist, Role::Next, w, align);
    // Above the lyrics, with a line of space in between.
    let bottom = cy - mh * 1.6;
    let y_artist = bottom - ah;
    let y_title = y_artist - th - c.px(2.0);
    out.blocks.push(Block { text: title.to_string(), role: Role::Main, x, y: y_title + rise, w, align, fx: Fx::alpha(a), units: None });
    if c.s.cover_card && c.has_cover {
        let size = (mh * 2.2).max(c.px(48.0));
        let cx = match align {
            Align::Left => x,
            Align::Right => x + w - size,
            Align::Center => x + (w - size) / 2.0,
        };
        out.shapes.push(Shape { kind: ShapeKind::Cover, x: cx, y: y_title + rise - size - c.px(10.0), w: size, h: size, alpha: a });
    }
    if !artist.is_empty() {
        out.blocks.push(Block { text: artist.to_string(), role: Role::Next, x, y: y_artist + rise, w, align, fx: Fx::alpha(a * 0.85), units: None });
    }
    out.animating = true;
}

/// Three dots counting down to the next line during long instrumental breaks (≥ 4 s).
fn gap_dots(c: &Ctx, m: &mut dyn Measure, out: &mut Output) {
    if c.lines.is_empty() {
        return;
    }
    let (start, next) = match c.cur() {
        Some(i) => (c.lines[i].time_ms as f32 + c.span(i), i + 1),
        None => (0.0, 0),
    };
    let Some(nl) = c.lines.get(next) else { return };
    let (now, end) = (c.song_ms as f32, nl.time_ms as f32);
    if end - start < 4000.0 || now < start || now >= end {
        return;
    }
    let p = (now - start) / (end - start);
    let (x, w, cy) = c.anchor();
    let align = c.align();
    let text = "• • •";
    let (_, mh) = m.size("Ag", Role::Main, w, align);
    let (_, dh) = m.size(text, Role::Main, w, align);
    // Fade in and out visibly; the dots fill in turn and breathe slightly.
    let a = ease_out((now - start) / 400.0) * clamp01((end - now) / 250.0);
    let units: Vec<Fx> = (0..3)
        .map(|k| {
            let fill = clamp01(p * 3.0 - k as f32);
            let breathe = 1.0 + 0.12 * (c.wall * 3.2 + k as f32 * 0.7).sin() * c.motion().max(0.3);
            Fx { scale: (0.75 + 0.25 * fill) * breathe, alpha: 0.25 + 0.75 * fill, ..Fx::ID }
        })
        .collect();
    let y = if c.cur().is_some() { cy - mh / 2.0 - dh - c.px(6.0) } else { cy - mh * 1.4 - dh / 2.0 };
    out.blocks.push(Block { text: text.into(), role: Role::Main, x, y, w, align, fx: Fx::alpha(a), units: Some((Split::Chars, units)) });
    out.animating = true;
}

/// Random: every line comes in a different style (neighboring lines never share one).
fn rastgele(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    (STYLES[random_pick(c, i)].1)(c, m)
}

/// Style the Random style picks for line `i` (STYLES order; never itself).
fn random_pick(c: &Ctx, i: usize) -> usize {
    let n = STYLES.len() - 1; // the last one is Random itself
    let pick = |k: usize| (hash(c.seed, k as u64, 0x5717) % n as u64) as usize;
    let p = pick(i);
    if i > 0 && p == pick(i - 1) { (p + 1) % n } else { p }
}

/// A tilted text box on screen: center, half width/height, angle (degrees).
#[derive(Clone, Copy, Debug)]
struct Obb {
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    deg: f32,
}

impl Obb {
    fn axes(&self) -> [(f32, f32); 2] {
        let (s, c) = self.deg.to_radians().sin_cos();
        [(c, s), (-s, c)]
    }
    /// Half length of the box's projection onto `axis`.
    fn reach(&self, (ax, ay): (f32, f32)) -> f32 {
        let [(ux, uy), (vx, vy)] = self.axes();
        self.hw * (ux * ax + uy * ay).abs() + self.hh * (vx * ax + vy * ay).abs()
    }
    /// Half width/height along the screen axes (to keep it on screen).
    fn extent(&self) -> (f32, f32) {
        (self.reach((1.0, 0.0)), self.reach((0.0, 1.0)))
    }
}

/// Separating axis test: do two tilted boxes intersect?
fn overlaps(a: &Obb, b: &Obb) -> bool {
    let (dx, dy) = (b.cx - a.cx, b.cy - a.cy);
    a.axes().into_iter().chain(b.axes()).all(|ax| (dx * ax.0 + dy * ax.1).abs() < a.reach(ax) + b.reach(ax))
}

fn text_key(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ x as u64).wrapping_mul(0x100_0000_01b3))
}

/// Calculations for the scattered layout. Each line's spot is derived only from the line
/// number and the texts: a line never moves while it is visible.
struct Scatter<'c, 'a> {
    c: &'c Ctx<'a>,
    /// Text box width for the overlap measure.
    w: f32,
    /// Gap left between texts.
    gap: f32,
}

impl Scatter<'_, '_> {
    /// The line's own tilt.
    fn line_deg(&self, key: u64) -> f32 {
        (rnd(self.c.seed, key, 3) - 0.5) * 2.0 * 9.0 * self.c.motion()
    }

    /// Candidate `n`: a random spot whose tilted box stays inside the work area.
    fn candidate(&self, m: &mut dyn Measure, text: &str, key: u64, n: u64, deg: f32) -> Obb {
        let (tw, th) = m.size(text, Role::Main, self.w, Align::Center);
        let g = self.gap / 2.0;
        let mut o = Obb { cx: 0.0, cy: 0.0, hw: tw.min(self.w) / 2.0 + g, hh: th / 2.0 + g, deg };
        let (ex, ey) = o.extent();
        let (ax, ay, aw, ah) = self.c.area;
        let margin = self.c.px(40.0) - g;
        o.cx = ax + margin + ex + rnd(self.c.seed, key, 1 + n * 7) * (aw - 2.0 * (margin + ex)).max(0.0);
        o.cy = ay + margin + ey + rnd(self.c.seed, key, 2 + n * 7) * (ah - 2.0 * (margin + ey)).max(0.0);
        o
    }

    /// Looks for free space: the first candidate that does not overlap `taken` (index, box).
    fn free_spot(&self, m: &mut dyn Measure, text: &str, key: u64, from: u64, deg: f32, taken: &[Obb]) -> Option<(u64, Obb)> {
        (from..from + 64)
            .map(|n| (n, self.candidate(m, text, key, n, deg)))
            .find(|(_, o)| !taken.iter().any(|t| overlaps(o, t)))
    }

    /// Even lines stay at their first candidate; odd lines avoid both neighbors.
    /// So two consecutive lines never overlap.
    fn line_box(&self, m: &mut dyn Measure, k: usize) -> Obb {
        let text = self.c.text(k);
        let key = text_key(&text);
        let deg = self.line_deg(key);
        let first = self.candidate(m, &text, key, 0, deg);
        if k % 2 == 0 {
            return first;
        }
        let mut taken = Vec::new();
        for n in [k.wrapping_sub(1), k + 1] {
            if n < self.c.lines.len() {
                let t = self.c.text(n);
                let tk = text_key(&t);
                taken.push(self.candidate(m, &t, tk, 0, self.line_deg(tk)));
            }
        }
        self.free_spot(m, &text, key, 0, deg, &taken).map_or(first, |(_, o)| o)
    }
}

/// Scattered layout (style option): each line sits at a random spot of its own on the
/// screen, slightly tilted. If set, copies of the current line also scatter to random
/// spots on the screen, each at a different angle; no text ever lands on top of
/// another.
fn scatter(c: &Ctx, m: &mut dyn Measure, out: &mut Output) {
    let sc = Scatter { c, w: c.anchor().1, gap: c.px(28.0) };
    let cur = c.cur();
    // The style's blocks before placement (copies are made from these).
    let raw = out.blocks.clone();
    for b in &mut out.blocks {
        let o = match line_of(c, cur, &b.text) {
            Some(k) => sc.line_box(m, k),
            None => {
                let key = text_key(&b.text);
                sc.candidate(m, &b.text, key, 0, sc.line_deg(key))
            }
        };
        place(c, m, cur, b, &o);
    }

    // Trail: earlier lines stay at their spots, fading; one that would touch a newer line
    // is left out.
    let mut trail_boxes = Vec::new();
    let trail = c.s.trail_len();
    if let (Some(i), true) = (cur, trail > 0) {
        out.blocks.retain(|b| b.role != Role::Main || line_of(c, cur, &b.text).is_none_or(|k| k >= i));
        let t = c.since(i);
        let mut taken = vec![sc.line_box(m, i)];
        if c.s.show_next && i + 1 < c.lines.len() {
            taken.push(sc.line_box(m, i + 1));
        }
        for age in 1..=trail + 1 {
            let Some(k) = i.checked_sub(age) else { break };
            let a = trail_alpha(c, age, trail, t);
            let o = sc.line_box(m, k);
            if a <= 0.003 || taken.iter().any(|x| overlaps(&o, x)) {
                continue;
            }
            taken.push(o);
            trail_boxes.push(o);
            let mut b = Block { text: c.text(k), role: Role::Main, x: 0.0, y: 0.0, w: sc.w, align: Align::Center, fx: Fx::alpha(a), units: None };
            place(c, m, cur, &mut b, &o);
            out.blocks.push(b);
        }
        out.animating |= t < 420.0;
    }

    // Copies: from the main blocks of the current line. Each at its own angle and a
    // random spot, without touching the neighboring lines or each other.
    let copies = c.s.copies();
    let Some(i) = cur else { return };
    if copies == 0 {
        return;
    }
    let text = c.text(i);
    let key = text_key(&text);
    let main = sc.line_box(m, i);
    let mut taken = vec![main];
    taken.extend(trail_boxes);
    for k in [i.wrapping_sub(1), i + 1] {
        if k < c.lines.len() {
            taken.push(sc.line_box(m, k));
        }
    }
    // Main blocks of this line (including the part being typed in Typewriter).
    let of_line = |b: &Block| b.role == Role::Main && line_of(c, cur, &b.text) == Some(i);
    let originals: Vec<Block> = raw.into_iter().filter(|b| of_line(b)).collect();
    let copy_styles = copy_styles(c, i, key);
    // Angles: the range ±(12° + 18°·motion) is cut into equal slices; the main line takes
    // the slice closest to its own angle, the copies take the rest in shuffled order,
    // wobbling a bit within the slice. So every copy is tilted clearly differently.
    let range = 12.0 + 18.0 * c.motion();
    let slots = copies + 1;
    let width = 2.0 * range / slots as f32;
    let slot_deg = |k: usize| -range + width * (k as f32 + 0.5);
    let main_slot = (0..slots).min_by(|&a, &b| (slot_deg(a) - main.deg).abs().total_cmp(&(slot_deg(b) - main.deg).abs())).unwrap_or(0);
    let mut order: Vec<usize> = (0..slots).filter(|&k| k != main_slot).collect();
    order.sort_by_key(|&k| hash(c.seed, key, 700 + k as u64));
    let mut from = 100;
    for (n, &slot) in order.iter().enumerate() {
        let deg = slot_deg(slot) + (rnd(c.seed, key, 800 + n as u64) - 0.5) * 0.4 * width;
        let Some((at, o)) = sc.free_spot(m, &text, key, from, deg, &taken) else { continue };
        from = at + 1; // the next copy continues the search where this one stopped
        taken.push(o);
        // Same style: the main line's blocks; mixed styles: the copy's own style for the current line.
        let own: Vec<Block> = if copy_styles.is_empty() {
            originals.clone()
        } else {
            let styled = copy_styles[n % copy_styles.len()](c, m);
            out.animating |= styled.animating;
            styled.blocks.into_iter().filter(|b| of_line(b)).collect()
        };
        for mut b in own {
            place(c, m, cur, &mut b, &o);
            out.blocks.push(b);
        }
    }
}

/// Karaoke (setting, on top of any style): the current line lights up letter by letter as it
/// is sung; the letter being sung grows and lifts a little.
fn karaoke(c: &Ctx, m: &mut dyn Measure, out: &mut Output) {
    let Some(i) = c.cur() else { return };
    let full = c.text(i);
    let t = c.since(i);
    let span = c.span(i);
    // Start and length (ms) of every letter of the line: word times spread over the letters.
    let words = split_units(&full, Split::Words);
    let starts = c.word_starts(i);
    let mut times: Vec<(f32, f32)> = Vec::new();
    for (k, w) in words.iter().enumerate() {
        let n = w.2.chars().filter(|ch| !ch.is_whitespace()).count().max(1);
        let ws = starts.get(k).copied().unwrap_or(0.0);
        let next = starts.get(k + 1).copied().unwrap_or(span);
        // A long pause after a word is not part of the word.
        let we = next.min(ws + 140.0 + 95.0 * n as f32).max(ws + 40.0);
        let d = (we - ws) / n as f32;
        times.extend((0..n).map(|q| (ws + d * q as f32, d)));
    }
    let pop_k = c.s.karaoke_pop;
    let lift = m.size("A", Role::Main, 1e5, Align::Center).1 * 0.16;
    let letter = |k: usize| -> Fx {
        let Some(&(tk, d)) = times.get(k) else { return Fx::ID };
        let sung = ease_out(clamp01((t - tk + 30.0) / (d + 60.0)));
        let x = (t - tk - d * 0.5) / (d * 0.9 + 80.0);
        let pop = (-x * x).exp() * pop_k;
        Fx { dy: -pop * lift, scale: 1.0 + 0.32 * pop, alpha: 0.36 + 0.64 * sung, ..Fx::ID }
    };
    for b in &mut out.blocks {
        if b.role != Role::Main || !full.starts_with(b.text.trim_end_matches(['▍', '\u{2007}'])) || line_of(c, Some(i), &b.text) != Some(i) {
            continue;
        }
        let chars = split_units(&b.text, Split::Chars);
        let own: Vec<Fx> = match &b.units {
            Some((Split::Chars, u)) => u.clone(),
            Some((Split::Words, u)) => {
                let ws = split_units(&b.text, Split::Words);
                chars
                    .iter()
                    .map(|ch| ws.iter().position(|w| ch.0 >= w.0 && ch.0 < w.0 + w.1).and_then(|k| u.get(k).copied()).unwrap_or(Fx::ID))
                    .collect()
            }
            None => vec![Fx::ID; chars.len()],
        };
        let fx = own
            .iter()
            .enumerate()
            .map(|(k, o)| {
                let l = letter(k);
                Fx { dy: o.dy + l.dy, scale: o.scale * l.scale, alpha: o.alpha * l.alpha, ..*o }
            })
            .collect();
        b.units = Some((Split::Chars, fx));
    }
    out.animating |= t < span + 600.0;
}

/// Composition layouts (setting `layout`), in the position editor's order.
pub const LAYOUTS: [&str; 5] = ["normal", "scattered", "rings", "cascade", "circle"];

/// A spot of a composition: center, angle (degrees), bend (1 / radius, see `Fx::bend`) and
/// the longest text it takes (longer text is made smaller or wrapped).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub cx: f32,
    pub cy: f32,
    pub deg: f32,
    pub bend: f32,
    pub maxw: f32,
}

/// The spots of a composition centered at (cx, cy) and `w` wide, for lines `lh` high, on a
/// work area `ah` high (which limits the circle). Empty for "normal".
pub fn layout_slots(layout: &str, (cx, cy): (f32, f32), w: f32, lh: f32, ah: f32) -> Vec<Slot> {
    match layout {
        // Nested arcs: rings around a center below, the outer one first; each arc is a
        // little off the middle, the other way from the one before.
        "rings" => {
            let n = 5;
            let gap = lh * 1.25;
            let r_out = (w * 0.55).max(n as f32 * gap * 1.3);
            let r_in = r_out - (n - 1) as f32 * gap;
            let c = (cx, cy + (r_out + r_in) / 2.0);
            let off = [-7.0f32, 5.0, -3.0, 8.0, -5.0];
            (0..n)
                .map(|j| {
                    let r = r_out - j as f32 * gap;
                    let th = (-90.0 + off[j]).to_radians();
                    Slot { cx: c.0 + r * th.cos(), cy: c.1 + r * th.sin(), deg: off[j], bend: 1.0 / r, maxw: r * 1.45 }
                })
                .collect()
        }
        // Cascade: a stair of lines rising to the right on the left, a stair of lines falling
        // to the right on the right, and a smile at the bottom in the middle.
        "cascade" => {
            let h = (w * 0.36).max(lh * 6.0);
            let (l, t) = (cx - w / 2.0, cy - h / 2.0);
            // (x, y as fractions of the box, angle); in reading order: left and right in turn.
            let spots = [(0.15, 0.17, -18.0), (0.80, 0.05, 5.0), (0.21, 0.44, -20.0), (0.82, 0.29, 3.0), (0.25, 0.71, -9.0), (0.79, 0.62, 15.0)];
            let mut v: Vec<Slot> = spots.iter().map(|&(x, y, d)| Slot { cx: l + w * x, cy: t + h * y, deg: d, bend: 0.0, maxw: w * 0.3 }).collect();
            v.push(Slot { cx: l + w * 0.5, cy: t + h * 0.97, deg: 0.0, bend: -1.0 / (w * 0.54), maxw: w * 0.42 });
            v
        }
        // Circle: six arcs around a ring; the lower ones are turned to stay readable.
        "circle" => {
            let r = (w * 0.5).min((ah - 3.0 * lh) * 0.5).max(lh * 2.5);
            (0..6)
                .map(|j| {
                    let th = (-90.0 + 60.0 * j as f32).to_radians();
                    let mut deg = th.to_degrees() + 90.0;
                    if deg > 180.0 {
                        deg -= 360.0;
                    }
                    let mut bend = 1.0 / r;
                    if deg > 90.5 {
                        deg -= 180.0;
                        bend = -bend;
                    } else if deg < -90.5 {
                        deg += 180.0;
                        bend = -bend;
                    }
                    Slot { cx: cx + r * th.cos(), cy: cy + r * th.sin(), deg, bend, maxw: std::f32::consts::TAU * r / 6.0 * 0.86 }
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// How far a composition reaches from its center: (left, top, right, bottom) offsets
/// (left and top negative). Texts are taken at about two thirds of their longest.
pub fn layout_extent(slots: &[Slot], (cx, cy): (f32, f32), lh: f32) -> (f32, f32, f32, f32) {
    let mut e = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for s in slots {
        let half = s.maxw * 0.36;
        let (sn, cs) = s.deg.to_radians().sin_cos();
        let sag = if s.bend != 0.0 { (1.0 - (half * s.bend.abs()).min(std::f32::consts::PI).cos()) / s.bend.abs() } else { 0.0 };
        for (u, v) in [(-half, -lh / 2.0), (half, -lh / 2.0), (-half, lh / 2.0 + sag), (half, lh / 2.0 + sag), (-half, lh / 2.0 - sag), (half, -lh / 2.0 - sag)] {
            let (x, y) = (s.cx - cx + u * cs - v * sn, s.cy - cy + u * sn + v * cs);
            e = (e.0.min(x), e.1.min(y), e.2.max(x), e.3.max(y));
        }
    }
    e
}

/// Spot (index) of line `k` in a composition of `n` spots.
fn slot_of(c: &Ctx, k: usize, n: usize) -> usize {
    if c.s.layout_order != "shuffle" || n < 3 {
        return k % n;
    }
    // Shuffled: every round of n lines uses every spot once, in its own order; a round
    // never starts where the one before ended.
    let perm = |round: usize| {
        let mut v: Vec<usize> = (0..n).collect();
        v.sort_by_key(|&j| hash(c.seed, round as u64, 0x5107 + j as u64));
        v
    };
    let (round, pos) = (k / n, k % n);
    let mut p = perm(round);
    if round > 0 && p[0] == perm(round - 1)[n - 1] {
        p.swap(0, 1);
    }
    p[pos]
}

/// Opacity of a line `age` lines old while the trail is on: the current line is 1, the
/// oldest kept line is faintest, one older is gone. Eases over the first 400 ms of a line.
fn trail_alpha(c: &Ctx, age: usize, trail: usize, t: f32) -> f32 {
    let f = |a: usize| if a == 0 { 1.0 } else if a > trail { 0.0 } else { 0.55 * (1.0 - (a - 1) as f32 / trail as f32 * 0.7) };
    let p = ease_out(clamp01(t / 400.0));
    let _ = c;
    f(age.saturating_sub(1)) + (f(age) - f(age.saturating_sub(1))) * p
}

/// Composition layout: every line takes a spot of the composition (`layout_slots`) in the
/// text area; earlier lines can stay in theirs as a trail, or copies of the current line
/// fill the free spots.
fn compose(c: &Ctx, m: &mut dyn Measure, out: &mut Output) {
    let lh = m.size("Ag", Role::Main, 1e5, Align::Center).1;
    let (x, w, cy) = c.anchor();
    let (_, ay, _, ah) = c.area;
    let mut center = (x + w / 2.0, cy);
    let probe = layout_slots(&c.s.layout, center, w, lh, ah);
    let n = probe.len();
    if n == 0 {
        return;
    }
    // Keep the whole composition on screen.
    let e = layout_extent(&probe, center, lh);
    let margin = c.px(16.0);
    center.1 = center.1.max(ay + margin - e.1).min(ay + ah - margin - e.3);
    let slots = layout_slots(&c.s.layout, center, w, lh, ah);
    let cur = c.cur();
    let trail = c.s.trail_len().min(n - 2);
    // Copies, with the spot each takes: made below, placed after the lines.
    let mut copies: Vec<(Block, Slot)> = Vec::new();
    if let (Some(i), true) = (cur, c.s.copies() > 0) {
        let mut used = vec![slot_of(c, i, n)];
        if c.s.show_next && i + 1 < c.lines.len() {
            used.push(slot_of(c, i + 1, n));
        }
        let key = text_key(&c.text(i));
        let styles = copy_styles(c, i, key);
        let originals: Vec<Block> = out.blocks.iter().filter(|b| b.role == Role::Main && line_of(c, cur, &b.text) == Some(i)).cloned().collect();
        // The free spots, going on around the shape from the current line's spot.
        let free = (1..n).map(|d| (used[0] + d) % n).filter(|j| !used.contains(j)).take(c.s.copies());
        for (k, j) in free.enumerate() {
            let own: Vec<Block> = if styles.is_empty() {
                originals.clone()
            } else {
                let styled = styles[k % styles.len()](c, m);
                out.animating |= styled.animating;
                styled.blocks.into_iter().filter(|b| b.role == Role::Main && line_of(c, cur, &b.text) == Some(i)).collect()
            };
            copies.extend(own.into_iter().map(|b| (b, slots[j])));
        }
    }
    if let (Some(i), true) = (cur, trail > 0) {
        // The trail takes over the earlier lines: the style's own fade-outs go.
        out.blocks.retain(|b| b.role != Role::Main || line_of(c, cur, &b.text).is_none_or(|k| k >= i));
        let t = c.since(i);
        let main_a = out.blocks.iter().find(|b| b.role == Role::Main && line_of(c, cur, &b.text) == Some(i)).map_or(1.0, |b| b.fx.alpha);
        let mut used: Vec<usize> = vec![slot_of(c, i, n)];
        if c.s.show_next && i + 1 < c.lines.len() {
            used.push(slot_of(c, i + 1, n));
        }
        for age in 1..=trail + 1 {
            let Some(k) = i.checked_sub(age) else { break };
            let a = trail_alpha(c, age, trail, t);
            let slot = slot_of(c, k, n);
            if a <= 0.003 || used.contains(&slot) {
                continue;
            }
            used.push(slot);
            let text = c.text(k);
            out.blocks.push(Block { text, role: Role::Main, x: 0.0, y: 0.0, w, align: Align::Center, fx: Fx::alpha(a * main_a.max(0.6)), units: None });
        }
        out.animating |= t < 420.0;
    }
    for b in &mut out.blocks {
        let k = line_of(c, cur, &b.text).unwrap_or(0);
        let s = slots[slot_of(c, k, n)];
        fit(c, m, cur, b, &s);
    }
    for (mut b, s) in copies {
        fit(c, m, cur, &mut b, &s);
        out.blocks.push(b);
    }
}

/// Puts a block into a composition spot: smaller (and if need be wrapped) when the line is
/// longer than the spot takes, bent and turned with it.
fn fit(c: &Ctx, m: &mut dyn Measure, cur: Option<usize>, b: &mut Block, s: &Slot) {
    let full = line_of(c, cur, &b.text).map(|k| c.text(k)).unwrap_or_else(|| b.text.clone());
    let maxw = if b.role == Role::Main { s.maxw } else { s.maxw * 1.4 };
    b.w = maxw / 0.62;
    b.align = Align::Center;
    let (tw, th) = m.size(&full, b.role, b.w, Align::Center);
    let k = (maxw / tw.max(1.0)).min(1.0);
    b.fx.scale *= k;
    b.fx.bend = s.bend * k;
    let o = Obb { cx: s.cx, cy: s.cy, hw: tw * k / 2.0, hh: th * k / 2.0, deg: s.deg };
    place(c, m, cur, b, &o);
}

/// Mixed styles for the copies of line `i`: the styles other than the main line's and
/// Random, in shuffled order (empty when the copies keep the main line's style).
fn copy_styles(c: &Ctx, i: usize, key: u64) -> Vec<StyleFn> {
    if !c.s.copy_styles {
        return Vec::new();
    }
    let own = STYLES.iter().position(|(id, _)| *id == c.s.style).unwrap_or(0);
    let own = if STYLES[own].0 == "rastgele" { random_pick(c, i) } else { own };
    let mut v: Vec<usize> = (0..STYLES.len() - 1).filter(|&k| k != own).collect();
    v.sort_by_key(|&k| hash(c.seed, key, 900 + k as u64));
    v.into_iter().map(|k| STYLES[k].1).collect()
}

/// Line a block belongs to: the one near the current line whose text matches. In styles that
/// type a line letter by letter, like Typewriter, the block is the start of the line (maybe with a cursor).
fn line_of(c: &Ctx, cur: Option<usize>, text: &str) -> Option<usize> {
    let i = cur.unwrap_or(0);
    let range = || (i.saturating_sub(5)..(i + 3).min(c.lines.len())).rev();
    range().find(|&k| c.text(k) == text).or_else(|| {
        let typed = text.trim_end_matches(['▍', '\u{2007}']);
        (!typed.is_empty()).then(|| range().find(|&k| c.text(k).starts_with(typed))).flatten()
    })
}

/// Puts a block into its box in the scattered layout (center + angle).
/// If only the start of the line is typed (Typewriter), the text begins at the left of where
/// the full line will sit and rotates around the full line's center: it never moves as letters are added.
fn place(c: &Ctx, m: &mut dyn Measure, cur: Option<usize>, b: &mut Block, o: &Obb) {
    let (tw, th) = m.size(&b.text, b.role, b.w, b.align);
    let tw = tw.min(b.w);
    let full = line_of(c, cur, &b.text).map(|k| c.text(k)).filter(|f| *f != b.text);
    if let Some(full) = full {
        let fw = m.size(&full, b.role, b.w, Align::Left).0.min(b.w);
        b.align = Align::Left;
        b.x = o.cx - fw / 2.0;
        // Rotation happens around the center of the typed part; correct it to the full line's center.
        let d = (fw - tw) / 2.0;
        let (sn, cs) = o.deg.to_radians().sin_cos();
        b.fx.dx += d - d * cs;
        b.fx.dy -= d * sn;
    } else {
        let now_cx = match b.align {
            Align::Left => b.x + tw / 2.0,
            Align::Center => b.x + b.w / 2.0,
            Align::Right => b.x + b.w - tw / 2.0,
        };
        b.x += o.cx - now_cx;
    }
    b.y += o.cy - (b.y + th / 2.0);
    b.fx.rot += o.deg;
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Units: (utf16 start, utf16 length, text). The renderer uses this too.
pub fn split_units(text: &str, split: Split) -> Vec<(u32, u32, String)> {
    let mut out = Vec::new();
    let mut pos = 0u32;
    let mut cur: Option<(u32, String)> = None;
    for ch in text.chars() {
        let len = ch.len_utf16() as u32;
        if ch.is_whitespace() {
            if let Some((start, s)) = cur.take() {
                out.push((start, pos - start, s));
            }
        } else {
            match split {
                Split::Chars => out.push((pos, len, ch.to_string())),
                Split::Words => match &mut cur {
                    Some((_, s)) => s.push(ch),
                    None => cur = Some((pos, ch.to_string())),
                },
            }
        }
        pos += len;
    }
    if let Some((start, s)) = cur {
        out.push((start, pos - start, s));
    }
    out
}

fn hash(a: u64, b: u64, c: u64) -> u64 {
    // splitmix64
    let mut z = a ^ b.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ c.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Deterministic random number in 0..1.
fn rnd(a: u64, b: u64, c: u64) -> f32 {
    (hash(a, b, c) >> 40) as f32 / (1u64 << 24) as f32
}

fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}
fn ease_out(t: f32) -> f32 {
    let t = clamp01(t);
    1.0 - (1.0 - t).powi(3)
}
fn ease_bounce(t: f32) -> f32 {
    let t = clamp01(t);
    let (n, d) = (7.5625, 2.75);
    if t < 1.0 / d {
        n * t * t
    } else if t < 2.0 / d {
        let t = t - 1.5 / d;
        n * t * t + 0.75
    } else if t < 2.5 / d {
        let t = t - 2.25 / d;
        n * t * t + 0.9375
    } else {
        let t = t - 2.625 / d;
        n * t * t + 0.984375
    }
}
fn ease_back(t: f32) -> f32 {
    let t = clamp01(t);
    let c1 = 1.70158;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

impl Ctx<'_> {
    /// Index of the current line.
    fn cur(&self) -> Option<usize> {
        let idx = self.lines.partition_point(|l| l.time_ms <= self.song_ms);
        idx.checked_sub(1)
    }
    fn text(&self, i: usize) -> String {
        let t = self.lines[i].text.trim();
        if t.is_empty() { "♪".into() } else { t.to_string() }
    }
    /// Time since the line started (ms).
    fn since(&self, i: usize) -> f32 {
        (self.song_ms - self.lines[i].time_ms) as f32
    }
    /// How long the line is "sung": until the next line, but shortened over long gaps.
    fn span(&self, i: usize) -> f32 {
        let l = &self.lines[i];
        let next = self.lines.get(i + 1).map(|l| l.time_ms).unwrap_or(l.time_ms + 5000);
        let gap = (next - l.time_ms).max(300) as f32;
        // With word times: start of the last word + its estimated length.
        if let (Some(&last), Some(w)) = (l.words.last(), l.text.split_whitespace().last()) {
            let end = (last - l.time_ms) as f32 + 200.0 + 75.0 * w.chars().count() as f32;
            return end.min(gap).max(300.0);
        }
        let chars = l.text.chars().count() as f32;
        gap.min(400.0 + 75.0 * chars).max(300.0)
    }
    /// Estimated word starts (ms from the line start): proportional to character count.
    fn word_starts(&self, i: usize) -> Vec<f32> {
        let words = split_units(&self.text(i), Split::Words);
        // Use real word times (enhanced LRC) when there are any.
        let l = &self.lines[i];
        if !l.words.is_empty() && l.words.len() == words.len() {
            return l.words.iter().map(|w| (w - l.time_ms).max(0) as f32).collect();
        }
        let total: usize = words.iter().map(|w| w.2.chars().count()).sum::<usize>().max(1);
        let span = self.span(i);
        let mut acc = 0usize;
        words
            .iter()
            .map(|w| {
                let t = span * acc as f32 / total as f32;
                acc += w.2.chars().count();
                t
            })
            .collect()
    }
    fn align(&self) -> Align {
        match self.s.align.as_str() {
            "left" => Align::Left,
            "right" => Align::Right,
            _ => Align::Center,
        }
    }
    /// Text box from the position in the settings: (x, width, vertical center).
    fn anchor(&self) -> (f32, f32, f32) {
        let (ax, ay, aw, ah) = self.area;
        let w = aw * self.s.width;
        let x = (ax + aw * self.s.anchor_x - w / 2.0).clamp(ax, ax + aw - w);
        (x, w, ay + ah * self.s.anchor_y)
    }
    fn px(&self, v: f32) -> f32 {
        v * self.scale
    }
    fn motion(&self) -> f32 {
        self.s.motion
    }
}

/// Main line + (optionally) the next line below; both centered vertically together.
/// Returns the main line's (y, height).
fn main_and_next(
    c: &Ctx,
    m: &mut dyn Measure,
    i: usize,
    main_fx: Fx,
    units: Option<(Split, Vec<Fx>)>,
    out: &mut Vec<Block>,
) -> (f32, f32) {
    let (x, w, cy) = c.anchor();
    let align = c.align();
    let text = c.text(i);
    let (_, mh) = m.size(&text, Role::Main, w, align);
    let next = if c.s.show_next { c.lines.get(i + 1).map(|_| c.text(i + 1)) } else { None };
    let gap = c.px(6.0);
    let nh = next.as_ref().map(|t| m.size(t, Role::Next, w, align).1).unwrap_or(0.0);
    let y = cy - mh / 2.0;
    out.push(Block { text, role: Role::Main, x, y, w, align, fx: main_fx, units });
    if let Some(t) = next {
        if nh > 0.0 {
            let a = ease_out(c.since(i) / 260.0);
            out.push(Block {
                text: t,
                role: Role::Next,
                x,
                y: y + mh + gap,
                w,
                align,
                fx: Fx::alpha(a),
                units: None,
            });
        }
    }
    (y, mh)
}

/// Before the first line: show only the first line, small.
fn intro(c: &Ctx, m: &mut dyn Measure) -> Output {
    let mut blocks = Vec::new();
    if c.s.show_next && !c.lines.is_empty() {
        let (x, w, cy) = c.anchor();
        let align = c.align();
        let t = c.text(0);
        let (_, h) = m.size(&t, Role::Next, w, align);
        blocks.push(Block { text: t, role: Role::Next, x, y: cy - h / 2.0, w, align, fx: Fx::ID, units: None });
    }
    Output { blocks, animating: false, shapes: Vec::new() }
}

/// Fades the previous line out in place (during transitions).
fn fade_prev(c: &Ctx, m: &mut dyn Measure, i: usize, dur: f32, drift: f32, out: &mut Vec<Block>) -> bool {
    if i == 0 {
        return false;
    }
    let t = c.since(i);
    if t >= dur {
        return false;
    }
    let (x, w, cy) = c.anchor();
    let align = c.align();
    let text = c.text(i - 1);
    let (_, h) = m.size(&text, Role::Main, w, align);
    let p = t / dur;
    out.push(Block {
        text,
        role: Role::Main,
        x,
        y: cy - h / 2.0,
        w,
        align,
        fx: Fx { dy: drift * ease_out(p), alpha: 1.0 - p, ..Fx::ID },
        units: None,
    });
    true
}

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

/// Simple: the line fades in softly, with the next line below.
fn sade(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    // The old line fades out first, then the new one fades in.
    let fading = fade_prev(c, m, i, 140.0, -c.px(4.0), &mut blocks);
    let p = ease_out((t - 120.0) / 240.0);
    main_and_next(c, m, i, Fx { dy: (1.0 - p) * c.px(6.0), alpha: p, ..Fx::ID }, None, &mut blocks);
    Output { blocks, animating: fading || t < 400.0, shapes: Vec::new() }
}

/// Jitter: letters tremble all the time; the jolt is strong when the line arrives, then settles.
fn titrek(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    let text = c.text(i);
    let n = split_units(&text, Split::Chars).len();
    let decay = clamp01(1.0 - t / 450.0);
    let amp = c.px(0.6 + 1.6 * c.motion() + 7.0 * decay * c.motion());
    let frame = (c.wall * 24.0) as u64; // 24 fps: rough, a "glitchy" feel
    let units: Vec<Fx> = (0..n as u64)
        .map(|k| Fx {
            // Little horizontally: letter spacing should look like vibration, not breakage.
            dx: (rnd(frame, k, 11) - 0.5) * 2.0 * amp * (0.35 + 0.65 * decay),
            dy: (rnd(frame, k, 12) - 0.5) * 2.0 * amp,
            rot: (rnd(frame, k, 13) - 0.5) * 2.0 * 4.0 * decay * c.motion(),
            ..Fx::ID
        })
        .collect();
    let a = ease_out(t / 90.0);
    main_and_next(c, m, i, Fx::alpha(a), Some((Split::Chars, units)), &mut blocks);
    Output { blocks, animating: c.motion() > 0.0 || t < 500.0, shapes: Vec::new() }
}

/// Typewriter: letters are typed one by one, with a blinking cursor at the end.
fn daktilo(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    let full = c.text(i);
    let chars: Vec<char> = full.chars().collect();
    let dur = (c.span(i) * 0.75).min(chars.len() as f32 * 45.0).max(1.0);
    let typed = ((t / dur).clamp(0.0, 1.0) * chars.len() as f32).ceil() as usize;
    let typing = typed < chars.len();
    let caret_on = typing || (c.wall * 2.0).fract() < 0.55;
    let mut shown: String = chars[..typed.min(chars.len())].iter().collect();
    // The cursor takes up space so the text never jumps: an invisible space while it is off.
    shown.push(if caret_on { '▍' } else { '\u{2007}' });

    let (x, w, cy) = c.anchor();
    let align = c.align();
    // Take the box height from the full line, so the line does not move while typing.
    let (_, mh) = m.size(&full, Role::Main, w, align);
    let y = cy - mh / 2.0;
    blocks.push(Block { text: shown, role: Role::Main, x, y, w, align, fx: Fx::ID, units: None });
    if c.s.show_next {
        if let Some(_) = c.lines.get(i + 1) {
            blocks.push(Block {
                text: c.text(i + 1),
                role: Role::Next,
                x,
                y: y + mh + c.px(6.0),
                w,
                align,
                fx: Fx::ID,
                units: None,
            });
        }
    }
    Output { blocks, animating: true, shapes: Vec::new() }
}

/// Word by word: each word pops in, growing, as it is sung; the old line escapes upward.
fn pop(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    // The old line slides up and fades fast (so it does not overlap the new words).
    let fall = 170.0;
    if i > 0 && t < fall {
        let (x, w, cy) = c.anchor();
        let align = c.align();
        let text = c.text(i - 1);
        let (_, h) = m.size(&text, Role::Main, w, align);
        let p = t / fall;
        blocks.push(Block {
            text,
            role: Role::Main,
            x,
            y: cy - h / 2.0,
            w,
            align,
            fx: Fx { dy: -ease_out(p) * c.px(18.0), alpha: (1.0 - p) * (1.0 - p), ..Fx::ID },
            units: None,
        });
    }
    let starts = c.word_starts(i);
    let strength = 0.3 + 0.7 * c.motion();
    let units: Vec<Fx> = starts
        .iter()
        .map(|&s| {
            let local = t - s;
            if local < 0.0 {
                return Fx::alpha(0.0);
            }
            let p = local / 280.0;
            Fx {
                dy: (1.0 - ease_out(p)) * c.px(12.0) * strength,
                scale: 1.0 - (1.0 - ease_back(p)) * 0.6 * strength,
                alpha: clamp01(local / 110.0),
                ..Fx::ID
            }
        })
        .collect();
    main_and_next(c, m, i, Fx::ID, Some((Split::Words, units)), &mut blocks);
    Output { blocks, animating: t < c.span(i) + 400.0, shapes: Vec::new() }
}

/// Wave: letters rise and fall in a continuous, soft wave.
fn dalga(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    let n = split_units(&c.text(i), Split::Chars).len();
    let amp = c.px(1.0 + 5.0 * c.motion());
    let units: Vec<Fx> = (0..n)
        .map(|k| {
            // 30 fps is smooth enough; half the cost.
            let wall = (c.wall * 30.0).floor() / 30.0;
            let ph = wall * 3.0 - k as f32 * 0.42;
            Fx { dy: ph.sin() * amp, ..Fx::ID }
        })
        .collect();
    let fading = fade_prev(c, m, i, 160.0, 0.0, &mut blocks);
    let a = ease_out((t - 100.0) / 260.0);
    main_and_next(c, m, i, Fx::alpha(a), Some((Split::Chars, units)), &mut blocks);
    Output { blocks, animating: fading || c.motion() > 0.0 || t < 400.0, shapes: Vec::new() }
}

/// Flow: recent lines stack up; the new line enters from below, older ones slide up and fade.
fn akis(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    let p = ease_out(t / 320.0);
    let (x, w, cy) = c.anchor();
    let align = c.align();
    let gap = c.px(4.0);
    let fades = [1.0, 0.5, 0.26, 0.12, 0.0];
    // Newest line at the vertical center; older ones above.
    let newest = c.text(i);
    let (_, nh) = m.size(&newest, Role::Main, w, align);
    // At the start of the transition everything was a line lower: shift = (1-p) * new line height.
    let shift = (1.0 - p) * (nh + gap);
    let mut y = cy + nh / 2.0;
    for age in 0..fades.len() {
        let Some(k) = i.checked_sub(age) else { break };
        let text = c.text(k);
        let (_, h) = m.size(&text, Role::Main, w, align);
        y -= h;
        // Opacity by age, moving toward the next level during the transition.
        let a_now = fades[age];
        let a_prev = if age == 0 { 0.0 } else { fades[age - 1] };
        let alpha = a_prev + (a_now - a_prev) * p;
        let alpha = if age == 0 { alpha.max(ease_out(t / 200.0)) * a_now } else { alpha };
        if alpha > 0.003 {
            blocks.push(Block {
                text,
                role: Role::Main,
                x,
                y: y + shift,
                w,
                align,
                fx: Fx::alpha(alpha),
                units: None,
            });
        }
        y -= gap;
    }
    Output { blocks, animating: t < 360.0, shapes: Vec::new() }
}

/// Fades the previous line by scattering it letter by letter; `f(letter, letter count, progress)` is each letter's motion.
fn letters_out(c: &Ctx, m: &mut dyn Measure, i: usize, dur: f32, f: impl Fn(u64, usize, f32) -> Fx, out: &mut Vec<Block>) -> bool {
    if i == 0 || c.since(i) >= dur {
        return false;
    }
    let (x, w, cy) = c.anchor();
    let align = c.align();
    let text = c.text(i - 1);
    let (_, h) = m.size(&text, Role::Main, w, align);
    let n = split_units(&text, Split::Chars).len();
    let p = c.since(i) / dur;
    let units = (0..n).map(|k| f(k as u64, n, p)).collect();
    out.push(Block { text, role: Role::Main, x, y: cy - h / 2.0, w, align, fx: Fx::ID, units: Some((Split::Chars, units)) });
    true
}

/// Rain: letters fall from above in random order and bounce into place; the old line pours down.
fn yagmur(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    let n = split_units(&c.text(i), Split::Chars).len();
    let fall = c.px(40.0 + 70.0 * c.motion());
    let seed = c.seed ^ i as u64;
    let spread = 520.0f32.min(45.0 * n as f32);
    let fading = letters_out(c, m, i, 650.0, |k, _, p| {
        let q = clamp01((p * 650.0 - rnd(seed, k, 31) * 200.0) / 450.0);
        Fx { dy: fall * 1.6 * q * q, rot: (rnd(seed, k, 32) - 0.5) * 30.0 * q * c.motion(), alpha: 1.0 - q, ..Fx::ID }
    }, &mut blocks);
    let units: Vec<Fx> = (0..n as u64)
        .map(|k| {
            let tk = t - rnd(seed, k, 21) * spread;
            let p = clamp01(tk / 420.0);
            Fx {
                dy: -fall * (1.0 - ease_bounce(p)),
                rot: (rnd(seed, k, 22) - 0.5) * 24.0 * (1.0 - p) * c.motion(),
                alpha: clamp01(tk / 120.0),
                ..Fx::ID
            }
        })
        .collect();
    main_and_next(c, m, i, Fx::ID, Some((Split::Chars, units)), &mut blocks);
    Output { blocks, animating: fading || t < spread + 450.0, shapes: Vec::new() }
}

/// Wind: letters blow in from the left and sway in a light breeze; the old line flies off to the right.
fn ruzgar(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    let n = split_units(&c.text(i), Split::Chars).len();
    let stagger = (500.0 / n.max(1) as f32).min(26.0);
    let push = c.px(90.0 + 90.0 * c.motion());
    let seed = c.seed ^ i as u64;
    let fading = letters_out(c, m, i, 600.0, |k, n, p| {
        let q = clamp01((p * 600.0 - (n as u64 - k) as f32 * 8.0) / 480.0);
        Fx {
            dx: push * 1.5 * q * q,
            dy: -c.px(30.0) * q * (1.0 + rnd(seed, k, 41)),
            rot: 35.0 * q * c.motion(),
            alpha: 1.0 - q,
            ..Fx::ID
        }
    }, &mut blocks);
    let breeze = c.px(1.6) * c.motion();
    let units: Vec<Fx> = (0..n)
        .map(|k| {
            let p = clamp01((t - k as f32 * stagger) / 520.0);
            let e = ease_out(p);
            let sway = (c.wall * 2.2 + k as f32 * 0.45).sin() * breeze;
            Fx {
                dx: -push * (1.0 - e),
                dy: (k as f32 * 0.9 + t * 0.012).sin() * c.px(10.0) * (1.0 - e) + sway,
                rot: -28.0 * (1.0 - e) * c.motion(),
                alpha: ease_out(p * 1.6),
                ..Fx::ID
            }
        })
        .collect();
    main_and_next(c, m, i, Fx::ID, Some((Split::Chars, units)), &mut blocks);
    Output { blocks, animating: fading || t < n as f32 * stagger + 560.0 || c.motion() > 0.0, shapes: Vec::new() }
}

/// Burst: the new line shoots out letter by letter from the middle; the old line shatters in every direction.
fn patlama(c: &Ctx, m: &mut dyn Measure) -> Output {
    let Some(i) = c.cur() else { return intro(c, m) };
    let mut blocks = Vec::new();
    let t = c.since(i);
    let n = split_units(&c.text(i), Split::Chars).len();
    let seed = c.seed ^ i as u64;
    let power = 0.5 + c.motion();
    let fading = letters_out(c, m, i, 620.0, |k, n, p| {
        let q = ease_out(p);
        let side = (k as f32 - n as f32 / 2.0) / n.max(1) as f32 * 2.0;
        let vx = side + (rnd(seed, k, 51) - 0.5) * 1.2;
        let vy = rnd(seed, k, 52) - 0.75;
        Fx {
            dx: vx * c.px(170.0) * power * q,
            dy: vy * c.px(140.0) * power * q + c.px(160.0) * p * p,
            rot: (rnd(seed, k, 53) - 0.5) * 540.0 * p * c.motion(),
            scale: 1.0 + 0.4 * q,
            alpha: 1.0 - p.powf(1.5),
            bend: 0.0,
        }
    }, &mut blocks);
    let stagger = (260.0 / n.max(1) as f32).min(18.0);
    let units: Vec<Fx> = (0..n)
        .map(|k| {
            let from_mid = (k as f32 - (n as f32 - 1.0) / 2.0).abs();
            let p = clamp01((t - 90.0 - from_mid * stagger) / 300.0);
            Fx { scale: ease_back(p).max(0.0), alpha: clamp01(p * 2.5), ..Fx::ID }
        })
        .collect();
    main_and_next(c, m, i, Fx::ID, Some((Split::Chars, units)), &mut blocks);
    Output { blocks, animating: fading || t < 90.0 + n as f32 / 2.0 * stagger + 320.0, shapes: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;
    impl Measure for Fake {
        fn size(&mut self, text: &str, role: Role, _w: f32, _a: Align) -> (f32, f32) {
            let s = if role == Role::Main { 30.0 } else { 18.0 };
            (text.chars().count() as f32 * s * 0.5, s * 1.3)
        }
    }

    fn lines() -> Vec<Line> {
        vec![
            Line { time_ms: 1000, text: "Merhaba dünya".into(), ..Default::default() },
            Line { time_ms: 3000, text: "".into(), ..Default::default() },
            Line { time_ms: 5000, text: "Üçüncü satır burada".into(), ..Default::default() },
        ]
    }

    #[test]
    fn splits_units() {
        let u = split_units("ab  çd", Split::Words);
        assert_eq!(u, vec![(0, 2, "ab".into()), (4, 2, "çd".into())]);
        assert_eq!(split_units("a b", Split::Chars).len(), 2);
        // UTF-16 lengths (emoji = 2 units)
        assert_eq!(split_units("x😀y", Split::Chars)[2].0, 3);
    }

    #[test]
    fn every_style_is_consistent() {
        let l = lines();
        let mut s = Settings::default();
        for (id, _) in STYLES {
            s.style = id.to_string();
            for ms in [0, 1000, 1100, 2500, 3050, 5200, 9000] {
                let c = Ctx { lines: &l, song_ms: ms, wall: 1.3, seed: 7, s: &s, area: (0.0, 0.0, 1920.0, 1040.0), scale: 1.0, card: None, audio: Audio::default(), progress: None, has_cover: false };
                let out = frame(&c, &mut Fake);
                for b in &out.blocks {
                    assert!(b.fx.alpha.is_finite() && b.x.is_finite() && b.y.is_finite(), "{id}");
                    if let Some((split, fx)) = &b.units {
                        assert_eq!(fx.len(), split_units(&b.text, *split).len(), "{id} @ {ms}");
                    }
                }
                if ms >= 1100 {
                    assert!(!out.blocks.is_empty(), "{id} @ {ms} empty");
                }
            }
        }
    }

    #[test]
    fn layouts_trail_and_karaoke_are_consistent() {
        // Lines with different first letters (a typed start must match one line only).
        let names = ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India", "Juliet", "Kilo", "Lima", "Mike", "November"];
        let l: Vec<Line> = names.iter().enumerate().map(|(k, n)| Line { time_ms: 1000 + 2500 * k as i64, text: format!("{n} goes the line"), ..Default::default() }).collect();
        for layout in LAYOUTS {
            for order in ["sequence", "shuffle"] {
                for (id, _) in STYLES {
                    for extra in ["trail", "copies"] {
                    let s = Settings { style: id.to_string(), layout: layout.into(), layout_order: order.into(), extra: extra.into(), extra_count: 3, karaoke: true, ..Settings::default() };
                    for ms in [500, 1000, 1200, 9000, 21_300, 33_000, 40_000] {
                        let c = Ctx { lines: &l, song_ms: ms, wall: 0.5, seed: 9, s: &s, area: (0.0, 0.0, 1920.0, 1040.0), scale: 1.0, card: None, audio: Audio::default(), progress: None, has_cover: false };
                        let out = frame(&c, &mut Fake);
                        for b in &out.blocks {
                            assert!(b.fx.alpha.is_finite() && b.x.is_finite() && b.y.is_finite() && b.fx.bend.is_finite(), "{layout} {id}");
                            if let Some((split, fx)) = &b.units {
                                assert_eq!(fx.len(), split_units(&b.text, *split).len(), "{layout} {id} @ {ms}");
                            }
                        }
                        // Visible lines never share a spot of the composition.
                        let n = layout_slots(layout, (0.0, 0.0), 1000.0, 40.0, 1040.0).len();
                        if n > 0 && extra == "trail" && ms >= 21_300 {
                            // (A style may draw one line in several blocks.)
                            let mut ks: Vec<usize> = out.blocks.iter().filter(|b| b.role == Role::Main && b.fx.alpha > 0.01).filter_map(|b| line_of(&c, c.cur(), &b.text)).collect();
                            ks.sort();
                            ks.dedup();
                            let mut spots: Vec<usize> = ks.iter().map(|&k| slot_of(&c, k, n)).collect();
                            let all = spots.len();
                            spots.sort();
                            spots.dedup();
                            assert_eq!(spots.len(), all, "{layout} {order} {id} @ {ms}");
                        }
                        // Copies fill free spots of the composition.
                        if n > 0 && extra == "copies" && ms >= 9000 {
                            let i = c.cur().unwrap();
                            let copies = out.blocks.iter().filter(|b| b.role == Role::Main && b.fx.alpha > 0.01 && line_of(&c, c.cur(), &b.text) == Some(i)).count();
                            assert!(copies >= 2, "{layout} {id} @ {ms}: {copies}");
                        }
                    }
                    }
                }
            }
        }
    }

    #[test]
    fn scatter_is_deterministic_and_on_screen() {
        let l = lines();
        let s = Settings { style: "sade".into(), layout: "scattered".into(), ..Settings::default() };
        let mk = |ms| {
            let c = Ctx { lines: &l, song_ms: ms, wall: 0.0, seed: 42, s: &s, area: (0.0, 0.0, 1920.0, 1040.0), scale: 1.0, card: None, audio: Audio::default(), progress: None, has_cover: false };
            frame(&c, &mut Fake).blocks.last().map(|b| (b.x, b.y)).unwrap()
        };
        assert_eq!(mk(5500), mk(5600));
        let (x, y) = mk(5500);
        assert!(x > -1920.0 && y >= 0.0 && y < 1040.0);
    }

    #[test]
    fn scatter_copies_never_overlap() {
        let l: Vec<Line> = (0..10).map(|k| Line { time_ms: 1000 + k * 2000, text: format!("this is a test line {k}"), ..Default::default() }).collect();
        let mut s = Settings { style: "sade".into(), show_next: true, layout: "scattered".into(), extra: "copies".into(), extra_count: 6, ..Settings::default() };
        for (ms, mixed) in [1500, 3100, 3500, 9000, 15000].into_iter().flat_map(|ms| [(ms, false), (ms, true)]) {
            s.copy_styles = mixed;
            let c = Ctx { lines: &l, song_ms: ms, wall: 0.0, seed: 3, s: &s, area: (0.0, 0.0, 1920.0, 1040.0), scale: 1.0, card: None, audio: Audio::default(), progress: None, has_cover: false };
            let out = frame(&c, &mut Fake);
            let i = c.cur().unwrap();
            let main: Vec<&Block> = out.blocks.iter().filter(|b| b.role == Role::Main && b.text == c.text(i)).collect();
            assert!(main.len() >= 4, "@{ms}: {} copies", main.len());
            // All blocks: tilted boxes must not intersect; copies must have different angles.
            let boxes: Vec<Obb> = out
                .blocks
                .iter()
                .filter(|b| b.fx.alpha > 0.05)
                .map(|b| {
                    let (tw, th) = Fake.size(&b.text, b.role, b.w, b.align);
                    Obb { cx: b.x + b.w / 2.0, cy: b.y + th / 2.0, hw: tw / 2.0, hh: th / 2.0, deg: b.fx.rot }
                })
                .collect();
            for a in 0..boxes.len() {
                for b in a + 1..boxes.len() {
                    assert!(!overlaps(&boxes[a], &boxes[b]), "@{ms}: {a} and {b} overlap");
                }
            }
            if mixed {
                // Copies in other styles: there must be at least two kinds of unit split.
                let kinds: std::collections::HashSet<String> = main.iter().map(|b| format!("{:?}", b.units.as_ref().map(|u| u.0))).collect();
                assert!(kinds.len() >= 2, "@{ms}: {kinds:?}");
                continue;
            }
            let mut degs: Vec<f32> = main.iter().map(|b| b.fx.rot).collect();
            degs.sort_by(f32::total_cmp);
            assert!(degs.windows(2).all(|w| w[1] - w[0] > 1.0), "@{ms}: angles {degs:?}");
            assert!(degs.last().unwrap() - degs[0] > 15.0, "@{ms}: angles too narrow {degs:?}");
        }
        // A line stays in place while it is visible.
        let at = |ms| {
            let c = Ctx { lines: &l, song_ms: ms, wall: 0.0, seed: 3, s: &s, area: (0.0, 0.0, 1920.0, 1040.0), scale: 1.0, card: None, audio: Audio::default(), progress: None, has_cover: false };
            let out = frame(&c, &mut Fake);
            out.blocks.iter().filter(|b| b.text == c.text(c.cur().unwrap())).map(|b| (b.x as i32, b.y as i32)).collect::<Vec<_>>()
        };
        assert_eq!(at(3100)[..1], at(4500)[..1]);
    }

    #[test]
    fn typewriter_does_not_jump_when_scattered() {
        let l = lines();
        let s = Settings { style: "daktilo".into(), layout: "scattered".into(), extra: "copies".into(), extra_count: 3, ..Settings::default() };
        let at = |ms| {
            let c = Ctx { lines: &l, song_ms: ms, wall: 0.0, seed: 5, s: &s, area: (0.0, 0.0, 1920.0, 1040.0), scale: 1.0, card: None, audio: Audio::default(), progress: None, has_cover: false };
            let out = frame(&c, &mut Fake);
            // Left edge of the typed part (for each copy).
            out.blocks.iter().filter(|b| b.role == Role::Main).map(|b| (b.x as i32, b.y as i32, b.text.chars().count())).collect::<Vec<_>>()
        };
        let (a, b) = (at(5100), at(5500));
        assert_eq!(a.len(), 4, "{a:?}");
        assert!(a[0].2 < b[0].2, "typing must advance");
        for (p, q) in a.iter().zip(&b) {
            assert_eq!((p.0, p.1), (q.0, q.1), "position must not change as letters are added");
        }
    }

    #[test]
    fn random_style_varies_between_lines() {
        let l: Vec<Line> = (0..12).map(|k| Line { time_ms: 1000 + k * 2000, text: format!("line {k}"), ..Default::default() }).collect();
        let s = Settings { style: "rastgele".into(), ..Settings::default() };
        let mut fake = Fake;
        let sig = |ms: i64, f: &mut Fake| {
            let c = Ctx { lines: &l, song_ms: ms, wall: 0.4, seed: 9, s: &s, area: (0.0, 0.0, 1920.0, 1040.0), scale: 1.0, card: None, audio: Audio::default(), progress: None, has_cover: false };
            let o = frame(&c, f);
            format!("{:?}", o.blocks.iter().map(|b| (b.units.as_ref().map(|u| u.0), b.role)).collect::<Vec<_>>())
        };
        let kinds: std::collections::HashSet<String> = (0..12).map(|k| sig(1000 + k * 2000 + 150, &mut fake)).collect();
        assert!(kinds.len() >= 3, "{kinds:?}");
    }
}

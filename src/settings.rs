//! Persistent settings: %APPDATA%\Lyricsinwall\settings.json

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Style id (see styles::STYLES).
    pub style: String,
    /// Amount of motion (0 = still, 1 = liveliest).
    pub motion: f32,
    /// Font family (in "tek" = single mode).
    pub font_family: String,
    /// "tek" (single) | "secili" (random among the picked ones) | "rastgele" (random, all fonts)
    pub font_mode: String,
    /// Fonts of the "secili" mode (at most 8).
    pub fonts: Vec<String>,
    /// Unit for the random font: "satir" (line) | "kelime" (word)
    pub font_unit: String,
    /// 100–900 (300 light, 400 regular, 600 bold).
    pub font_weight: u16,
    /// Size of the current line (pixels at 96 DPI). The next line is 60% of it.
    pub size: f32,
    /// "left" | "center" | "right"
    pub align: String,
    /// Color palette, "#rrggbb" (1–6 colors). Solid mode uses only the first.
    pub colors: Vec<String>,
    /// Single color of old versions; read, moved into `colors`, never written.
    #[serde(skip_serializing)]
    pub color: Option<String>,
    /// "duz" (solid) | "gecis" (gradient) | "dagilim" (spread) | "gokkusagi" (rainbow)
    pub color_mode: String,
    /// Gradient direction: "yatay" (horizontal) | "dikey" (vertical) | "capraz" (diagonal)
    pub grad_dir: String,
    /// Spread unit: "kelime" (word) | "harf" (letter)
    pub dist_unit: String,
    /// Spread order: "sirali" (in order) | "rastgele" (random)
    pub dist_order: String,
    /// Rainbow flow speed (0 = still).
    pub rainbow_speed: f32,
    /// Where the colors come from: "palette" (your own) | "cover" (the album cover, when there
    /// is one) | "auto" (picked to stand out from the wallpaper behind the text).
    pub color_source: String,
    /// Panel behind the text: "none" | "glass" (clear liquid glass) | "frost" (frosted glass)
    /// | "smoke" (dark smoked glass).
    pub theme: String,
    /// How much the glass blurs what is behind it (0–1).
    pub theme_blur: f32,
    /// Glass panel behind the text: none, glass, frost, smoke. Fixed to the text area.
    pub panel: String,
    /// Bend the current line along an arc: −1 (ends up) … 0 (straight) … 1 (ends down).
    pub curve: f32,
    /// Show the previous line above the current one.
    pub show_prev: bool,
    /// Where the lines go: "normal" (the style's own layout) | "scattered" (each line at a
    /// random spot of its own) | "rings" (nested arcs) | "cascade" (two stairs of tilted lines
    /// over a smile) | "circle" (arcs around a circle). The compositions are placed in the
    /// text area (the position editor's frame).
    pub layout: String,
    /// Which spot of a composition each line takes: "sequence" (in order) | "shuffle".
    pub layout_order: String,
    /// More text than the current line (not in the normal layout): "none" | "trail" (earlier
    /// lines stay, fading) | "copies" (the current line again at other spots).
    pub extra: String,
    /// How many earlier lines or copies (1–6).
    pub extra_count: u8,
    /// Each copy comes in a different style.
    pub copy_styles: bool,
    /// Old versions: trail length (now `extra`); read only.
    #[serde(skip_serializing)]
    pub trail: u8,
    /// Karaoke: the line lights up letter by letter as it is sung, on top of any style.
    pub karaoke: bool,
    /// How much the letter being sung stands out (0–1).
    pub karaoke_pop: f32,
    /// Thin line under the lyrics showing how far the song has got.
    pub progress_bar: bool,
    /// Album cover on the title card.
    pub cover_card: bool,
    /// Opacity of the current line (0–1).
    pub main_alpha: f32,
    /// Show the next line.
    pub show_next: bool,
    /// Opacity of the next line (0–1).
    pub next_alpha: f32,
    /// Shadow opacity (0 = off).
    pub shadow: f32,
    /// Horizontal center of the text block, as a fraction of the work area (0–1).
    pub anchor_x: f32,
    /// Vertical position of the text block, as a fraction of the work area (0–1).
    pub anchor_y: f32,
    /// Width of the text area, as a fraction of the work area (0.2–1).
    pub width: f32,
    /// Show lyrics this many ms early (negative = late).
    pub offset_ms: i64,
    /// Sources: Spotify, Apple Music, the YouTube Music app, the browser (YouTube / YouTube Music).
    pub src_spotify: bool,
    pub src_apple: bool,
    pub src_ytmusic: bool,
    pub src_browser: bool,
    /// Per-song offset (ms), `song_key` → ms. Added to the general offset.
    pub song_offsets: BTreeMap<String, i64>,
    /// When paused: "kalsin" (stay) | "solsun" (fade) | "gizlensin" (hide)
    pub paused: String,
    /// Hide the lyrics while a fullscreen app (game, film) is in front.
    pub hide_fullscreen: bool,
    /// Game mode: show the lyrics above a game (see `game`).
    pub game_mode: bool,
    /// Screen the lyrics show on: 0 = primary, 1.. = the others in order.
    pub monitor: u8,
    /// Title and artist for a few seconds when the song changes.
    pub title_card: bool,
    /// Dots counting down to the next line during long instrumental breaks.
    pub gap_dots: bool,
    /// Per-style options (style id → options).
    pub style_opts: BTreeMap<String, StyleOpts>,
    /// Saved presets: the whole look (style, text, colors, style options…), restored in one
    /// click. The same style can be saved several times with different options.
    pub presets: Vec<Preset>,
    /// While an artist's preset is on: the user's own look, to go back to afterwards.
    pub base_look: Option<serde_json::Value>,
    /// Music shortcuts, and their keys ("Ctrl+Alt+Right"; empty = none).
    pub hotkeys: bool,
    pub hk_play: String,
    pub hk_next: String,
    pub hk_prev: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    /// Artists this preset comes on for by itself; `EVERYONE` = all others.
    pub artists: Vec<String>,
    /// Part of the settings (a JSON object); applied on top of the current settings.
    pub data: serde_json::Value,
}

/// In `Preset::artists`: every artist without a preset of their own.
pub const EVERYONE: &str = "*";

/// Settings presets leave out: unrelated to the look, or tied to the computer or the song.
pub const PRESET_SKIP: [&str; 15] =
    ["base_look", "hotkeys", "hk_play", "hk_next", "hk_prev", "presets", "song_offsets", "src_spotify", "src_apple", "src_ytmusic", "src_browser", "monitor", "hide_fullscreen", "game_mode", "offset_ms"];

/// Options that apply to one style only. Each style keeps its own copy.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StyleOpts {
    /// Neon glow strength (0 = off).
    pub glow: f32,
    /// Glow spread (0–1, relative to the text size).
    pub glow_size: f32,
    /// Old versions: scattered layout for this style (now `Settings::layout`); read only.
    #[serde(skip_serializing)]
    pub scatter: bool,
    /// Old versions: copies (now `Settings::extra`); read only.
    #[serde(skip_serializing)]
    pub copies: u8,
    #[serde(skip_serializing)]
    pub copy_styles: bool,
    /// Outline thickness (0 = off).
    pub outline: f32,
    /// Outline color (0xRRGGBB).
    pub outline_color: u32,
    /// Glitch: distortion and color split (0 = off).
    pub glitch: f32,
    /// Soft dark backdrop behind the text for readability (0 = off).
    pub backdrop: f32,
    /// Neon sign: letters flicker on one by one, and now and then one buzzes (needs glow).
    pub neon_sign: bool,
    /// Strength of the reaction to sound (0 = off).
    pub react: f32,
    /// All lyrics shake on beats.
    pub shake: bool,
    /// The wallpaper zooms in on loud beats (it used to shake, hence the name).
    pub shake_wall: bool,
    /// Wallpaper zoom threshold: 0 = often, 1 = only at the loudest moments.
    pub desk_thresh: f32,
    /// Wallpaper zoom strength.
    pub desk_power: f32,
}

impl Default for StyleOpts {
    fn default() -> Self {
        Self { glow: 0.0, glow_size: 0.5, scatter: false, copies: 0, copy_styles: false, outline: 0.0, outline_color: 0, neon_sign: false, glitch: 0.0, backdrop: 0.0, react: 0.0, shake: false, shake_wall: false, desk_thresh: 0.5, desk_power: 0.5 }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            style: "sade".into(),
            motion: 0.6,
            font_family: "Segoe UI".into(),
            font_mode: "tek".into(),
            fonts: Vec::new(),
            font_unit: "satir".into(),
            font_weight: 600,
            size: 34.0,
            align: "center".into(),
            colors: vec!["#ffffff".into()],
            color: None,
            color_mode: "duz".into(),
            grad_dir: "yatay".into(),
            dist_unit: "kelime".into(),
            dist_order: "sirali".into(),
            rainbow_speed: 0.3,
            color_source: "palette".into(),
            theme: "none".into(),
            theme_blur: 0.5,
            panel: "none".into(),
            curve: 0.0,
            show_prev: false,
            layout: "normal".into(),
            layout_order: "sequence".into(),
            extra: "none".into(),
            extra_count: 3,
            copy_styles: false,
            trail: 0,
            karaoke: false,
            karaoke_pop: 0.5,
            progress_bar: false,
            cover_card: true,
            main_alpha: 0.9,
            show_next: true,
            next_alpha: 0.42,
            shadow: 0.35,
            anchor_x: 0.5,
            anchor_y: 0.8,
            width: 0.7,
            offset_ms: 250,
            src_spotify: true,
            src_apple: true,
            src_ytmusic: true,
            src_browser: true,
            song_offsets: BTreeMap::new(),
            paused: "solsun".into(),
            hide_fullscreen: true,
            game_mode: false,
            monitor: 0,
            title_card: true,
            gap_dots: true,
            presets: Vec::new(),
            base_look: None,
            hotkeys: true,
            hk_play: "Ctrl+Alt+Space".into(),
            hk_next: "Ctrl+Alt+Right".into(),
            hk_prev: "Ctrl+Alt+Left".into(),
            style_opts: BTreeMap::new(),
        }
    }
}

/// %APPDATA%\Lyricsinwall. Moves the folder of the old name (spotify-lyrics-overlay) over
/// the first time, so settings and your own lyrics files carry on.
pub fn app_data_dir() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("APPDATA")?);
    let dir = base.join("Lyricsinwall");
    let old = base.join("spotify-lyrics-overlay");
    if !dir.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &dir);
    }
    Some(dir)
}

impl Settings {
    fn path() -> Option<PathBuf> {
        Some(app_data_dir()?.join("settings.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Settings>(&s).ok())
            .map(|s| s.sanitized())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(p) = Self::path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(p, s);
        }
    }

    /// Pulls broken or hand-edited values into a safe range.
    pub fn sanitized(mut self) -> Self {
        // The old "Dağınık" (scattered) style is now an option every style can turn on.
        if self.style == "daginik" {
            self.style = "sade".into();
            self.style_opts.entry("sade".into()).or_default().scatter = true;
        }
        // Karaoke used to be a style; now it is a setting on top of any style.
        if self.style == "karaoke" {
            self.style = "sade".into();
            self.karaoke = true;
            if let Some(o) = self.style_opts.remove("karaoke") {
                self.style_opts.entry("sade".into()).or_insert(o);
            }
        }
        if !crate::styles::is_known(&self.style) {
            self.style = "sade".into();
        }
        // Old versions: scattered layout and copies were style options, the trail a number of
        // its own. Now one layout and one kind of extra text (copies win over the trail).
        let o = self.style_opts();
        if o.scatter && self.layout == "normal" {
            self.layout = "scattered".into();
        }
        if self.extra == "none" {
            if o.scatter && o.copies > 0 {
                self.extra = "copies".into();
                self.extra_count = o.copies;
                self.copy_styles = o.copy_styles;
            } else if self.trail > 0 {
                self.extra = "trail".into();
                self.extra_count = self.trail;
            }
        }
        self.trail = 0;
        for o in self.style_opts.values_mut() {
            (o.scatter, o.copies, o.copy_styles) = (false, 0, false);
        }
        self.motion = self.motion.clamp(0.0, 1.0);
        self.font_weight = self.font_weight.clamp(100, 900);
        self.size = self.size.clamp(10.0, 160.0);
        if !matches!(self.align.as_str(), "left" | "center" | "right") {
            self.align = "center".into();
        }
        if let Some(old) = self.color.take() {
            if self.colors.is_empty() || self.colors == ["#ffffff"] {
                self.colors = vec![old];
            }
        }
        self.colors.retain(|c| parse_hex(c).is_some());
        self.colors.truncate(6);
        if self.colors.is_empty() {
            self.colors.push("#ffffff".into());
        }
        for c in &mut self.colors {
            *c = c.to_ascii_lowercase();
        }
        let pick = |v: &mut String, ok: &[&str]| {
            if !ok.contains(&v.as_str()) {
                *v = ok[0].into();
            }
        };
        pick(&mut self.color_mode, &["duz", "gecis", "dagilim", "gokkusagi"]);
        pick(&mut self.color_source, &["palette", "cover", "auto"]);
        pick(&mut self.theme, &["none", "glass", "frost", "smoke"]);
        pick(&mut self.panel, &["none", "glass", "frost", "smoke"]);
        self.theme_blur = self.theme_blur.clamp(0.0, 1.0);
        self.curve = self.curve.clamp(-1.0, 1.0);
        pick(&mut self.layout, &crate::styles::LAYOUTS);
        pick(&mut self.layout_order, &["sequence", "shuffle"]);
        pick(&mut self.extra, &["none", "trail", "copies"]);
        self.extra_count = self.extra_count.clamp(1, 6);
        self.karaoke_pop = self.karaoke_pop.clamp(0.0, 1.0);
        pick(&mut self.paused, &["kalsin", "solsun", "gizlensin"]);
        pick(&mut self.font_mode, &["tek", "secili", "rastgele"]);
        pick(&mut self.font_unit, &["satir", "kelime"]);
        self.fonts.retain(|f| !f.trim().is_empty());
        self.fonts.dedup();
        self.fonts.truncate(8);
        pick(&mut self.grad_dir, &["yatay", "dikey", "capraz"]);
        pick(&mut self.dist_unit, &["kelime", "harf"]);
        pick(&mut self.dist_order, &["sirali", "rastgele"]);
        self.rainbow_speed = self.rainbow_speed.clamp(0.0, 1.0);
        self.style_opts.retain(|k, _| crate::styles::is_known(k));
        for o in self.style_opts.values_mut() {
            o.glow = o.glow.clamp(0.0, 1.0);
            o.glow_size = o.glow_size.clamp(0.0, 1.0);
            for v in [&mut o.outline, &mut o.glitch, &mut o.backdrop, &mut o.react, &mut o.desk_thresh, &mut o.desk_power] {
                *v = v.clamp(0.0, 1.0);
            }
            o.outline_color &= 0xFF_FFFF;
        }
        for v in [&mut self.main_alpha, &mut self.next_alpha, &mut self.shadow, &mut self.anchor_x, &mut self.anchor_y] {
            *v = v.clamp(0.0, 1.0);
        }
        self.width = self.width.clamp(0.2, 1.0);
        self.offset_ms = self.offset_ms.clamp(-5000, 5000);
        for v in self.song_offsets.values_mut() {
            *v = (*v).clamp(-5000, 5000);
        }
        self.song_offsets.retain(|k, v| *v != 0 && !k.is_empty());
        while self.song_offsets.len() > 2000 {
            let k = self.song_offsets.keys().next().cloned().unwrap();
            self.song_offsets.remove(&k);
        }
        self.monitor = self.monitor.min(8);
        // Presets: non-empty, unique names, at most 40.
        let mut seen = std::collections::HashSet::new();
        let mut taken = std::collections::HashSet::new();
        for k in [&mut self.hk_play, &mut self.hk_next, &mut self.hk_prev] {
            if crate::hotkeys::parse(k).is_none() {
                k.clear();
            }
        }
        if !self.base_look.as_ref().is_none_or(|b| b.is_object()) {
            self.base_look = None;
        }
        self.presets.retain_mut(|p| {
            p.name = p.name.trim().chars().take(40).collect();
            if let Some(o) = p.data.as_object_mut() {
                for k in PRESET_SKIP {
                    o.remove(k);
                }
            }
            // One preset per artist: the first one listed keeps them.
            p.artists.retain_mut(|a| {
                *a = a.trim().chars().take(80).collect();
                !a.is_empty() && taken.insert(artist_key(a))
            });
            p.artists.truncate(50);
            !p.name.is_empty() && p.data.is_object() && seen.insert(p.name.to_lowercase())
        });
        self.presets.truncate(40);
        if self.font_family.trim().is_empty() {
            self.font_family = "Segoe UI".into();
        }
        self
    }

    /// Palette, (r, g, b) in 0–1.
    pub fn palette(&self) -> Vec<[f32; 3]> {
        let v: Vec<_> = self.colors.iter().filter_map(|c| parse_hex(c)).collect();
        if v.is_empty() { vec![[1.0; 3]] } else { v }
    }

    /// The current look as a preset.
    #[cfg(test)]
    pub fn to_preset(&self, name: &str) -> Preset {
        Preset { name: name.into(), data: self.look(), ..Default::default() }
    }

    /// These settings with the preset applied (anything not in the preset stays as is).
    pub fn with_preset(&self, p: &Preset) -> Settings {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if let (Some(o), Some(d)) = (v.as_object_mut(), p.data.as_object()) {
            for (k, x) in d {
                if !PRESET_SKIP.contains(&k.as_str()) {
                    o.insert(k.clone(), x.clone());
                }
            }
        }
        serde_json::from_value::<Settings>(v).map(Settings::sanitized).unwrap_or_else(|_| self.clone())
    }

    /// The look alone, as presets store it.
    pub fn look(&self) -> serde_json::Value {
        let mut data = serde_json::to_value(self).unwrap_or_default();
        if let Some(o) = data.as_object_mut() {
            for k in PRESET_SKIP {
                o.remove(k);
            }
        }
        data
    }

    /// The preset linked to the artist, or the one for everyone else (then the bool is true).
    /// Several artists ("A, B feat. C"): the full name first, then one by one in that order.
    pub fn preset_for(&self, artist: &str) -> Option<(&Preset, bool)> {
        let with = |key: String| self.presets.iter().find(|p| p.artists.iter().any(|a| artist_key(a) == key));
        std::iter::once(artist.to_string())
            .chain(split_artists(artist))
            .filter(|a| !a.trim().is_empty() && a.trim() != EVERYONE)
            .find_map(|a| with(artist_key(&a)))
            .map(|p| (p, false))
            .or_else(|| with(EVERYONE.into()).map(|p| (p, true)))
    }

    /// Which preset is applied right now (if nothing was changed since).
    pub fn active_preset(&self) -> Option<usize> {
        self.presets.iter().position(|p| self.with_preset(p) == *self)
    }

    /// Key for the per-song offset: simplified artist and title.
    pub fn song_key(artist: &str, title: &str) -> String {
        let n = |s: &str| s.chars().flat_map(char::to_lowercase).filter(|c| c.is_alphanumeric()).collect::<String>();
        format!("{}|{}", n(artist), n(title))
    }

    /// Total offset for this song (general + per-song).
    pub fn offset_for(&self, key: &str) -> i64 {
        self.offset_ms + self.song_offsets.get(key).copied().unwrap_or(0)
    }

    /// Allowed sources, in media::Source order.
    pub fn sources(&self) -> [bool; 4] {
        [self.src_spotify, self.src_apple, self.src_ytmusic, self.src_browser]
    }

    pub fn style_opts(&self) -> StyleOpts {
        self.style_opts.get(&self.style).copied().unwrap_or_default()
    }

    /// Whether the lines are laid out over the screen (scattered or in a composition),
    /// each in its own small window.
    pub fn scattered(&self) -> bool {
        self.layout != "normal"
    }

    /// How many earlier lines stay on screen (0 = no trail).
    pub fn trail_len(&self) -> usize {
        if self.extra == "trail" && self.scattered() { self.extra_count as usize } else { 0 }
    }

    /// How many copies of the current line (0 = none).
    pub fn copies(&self) -> usize {
        if self.extra == "copies" && self.scattered() { self.extra_count as usize } else { 0 }
    }

}

fn parse_hex(s: &str) -> Option<[f32; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([
        ((v >> 16) & 0xff) as f32 / 255.0,
        ((v >> 8) & 0xff) as f32 / 255.0,
        (v & 0xff) as f32 / 255.0,
    ])
}

/// Simplified artist name, so spelling details do not matter.
fn artist_key(name: &str) -> String {
    let key: String = name.chars().flat_map(char::to_lowercase).map(|c| if c == 'ı' { 'i' } else { c }).filter(|c| c.is_alphanumeric()).collect();
    // Names made of signs only (and `EVERYONE`).
    if key.is_empty() { name.trim().to_lowercase() } else { key }
}

/// "A, B & C feat. D" → A, B, C, D.
fn split_artists(names: &str) -> Vec<String> {
    let mut t = names.to_string();
    for sep in [" featuring ", " feat. ", " Feat. ", " feat ", " ft. ", " Ft. ", " ft ", " x ", " X ", " & ", " / ", " ve ", " and ", ";"] {
        t = t.replace(sep, ",");
    }
    t.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_and_parses() {
        let s: Settings = serde_json::from_str(r##"{"size": 999, "colors": ["kırmızı"], "align": "x", "color_mode": "?"}"##).unwrap();
        let s = s.sanitized();
        assert_eq!(s.size, 160.0);
        assert_eq!(s.colors, ["#ffffff"]);
        assert_eq!(s.color_mode, "duz");
        // The old scattered style becomes Simple + scattered layout.
        let old: Settings = serde_json::from_str(r##"{"style": "daginik"}"##).unwrap();
        let old = old.sanitized();
        assert_eq!(old.style, "sade");
        assert_eq!(old.layout, "scattered");
        // Old scattered copies and trail move into the layout and `extra`.
        let old: Settings = serde_json::from_str(r##"{"style": "dalga", "trail": 2, "style_opts": {"dalga": {"scatter": true, "copies": 4}}}"##).unwrap();
        let old = old.sanitized();
        assert_eq!((old.layout.as_str(), old.extra.as_str(), old.extra_count), ("scattered", "copies", 4));
        let old: Settings = serde_json::from_str(r##"{"layout": "rings", "trail": 2}"##).unwrap();
        let old = old.sanitized();
        assert_eq!((old.extra.as_str(), old.extra_count, old.trail_len()), ("trail", 2, 2));
        assert!(!serde_json::to_string(&old).unwrap().contains("\"scatter\""));
        // The old single color setting moves into the palette.
        let old: Settings = serde_json::from_str(r##"{"color": "#F2E6CF"}"##).unwrap();
        assert_eq!(old.sanitized().colors, ["#f2e6cf"]);
        assert_eq!(s.align, "center");
        assert_eq!(parse_hex("#ff8000"), Some([1.0, 128.0 / 255.0, 0.0]));
    }

    #[test]
    fn presets_restore_the_look() {
        let mut a = Settings::default();
        a.style = "dalga".into();
        a.colors = vec!["#ff0000".into(), "#00ff00".into()];
        a.color_mode = "gecis".into();
        a.style_opts.insert("dalga".into(), StyleOpts { glow: 0.7, ..Default::default() });
        let neon = a.to_preset("Neon dalga");
        // The same style a second time, with other options.
        let mut b = a.clone();
        (b.layout, b.extra, b.extra_count) = ("scattered".into(), "copies".into(), 3);
        let scattered = b.to_preset("Scattered wave");

        let mut now = Settings { offset_ms: 900, src_browser: false, ..Settings::default() };
        now.presets = vec![neon.clone(), scattered.clone()];
        let now = now.sanitized();
        assert_eq!(now.active_preset(), None);
        let x = now.with_preset(&now.presets[0]);
        assert_eq!(x.style, "dalga");
        assert_eq!(x.style_opts().glow, 0.7);
        assert_eq!(x.layout, "normal");
        // Computer-specific settings and the preset list are kept.
        assert_eq!(x.offset_ms, 900);
        assert!(!x.src_browser);
        assert_eq!(x.presets.len(), 2);
        assert_eq!(x.active_preset(), Some(0));
        let y = x.with_preset(&x.presets[1]);
        assert_eq!((y.layout.as_str(), y.copies()), ("scattered", 3));
        assert_eq!(y.active_preset(), Some(1));
    }

    #[test]
    fn artist_presets() {
        let link = |name: &str, artists: &[&str]| Preset { artists: artists.iter().map(|a| a.to_string()).collect(), ..Settings::default().to_preset(name) };
        let mut s = Settings { presets: vec![link("duo", &["Simon & Garfunkel"]), link("tr", &["Işın Karaca", "Sezen Aksu"]), link("b", &["sezen aksu", "Beyoncé"])], ..Default::default() }.sanitized();
        let of = |s: &Settings, a: &str| s.preset_for(a).map(|(p, others)| (p.name.clone(), others));
        let own = |n: &str| Some((n.to_string(), false));
        assert_eq!(s.presets[2].artists, ["Beyoncé"], "an artist belongs to one preset");
        assert_eq!(of(&s, "SEZEN AKSU"), own("tr"));
        assert_eq!(of(&s, "IŞIN KARACA"), own("tr"));
        assert_eq!(of(&s, "Tarkan, Sezen Aksu"), own("tr"));
        assert_eq!(of(&s, "JAY-Z feat. Beyoncé"), own("b"));
        assert_eq!(of(&s, "Simon & Garfunkel"), own("duo"));
        assert_eq!(of(&s, "Paul Simon"), None);
        assert_eq!(of(&s, ""), None);
        s.presets.push(link("rest", &["*"]));
        assert_eq!(of(&s, "Paul Simon"), Some(("rest".into(), true)));
        assert_eq!(of(&s, "Beyoncé"), own("b"));
        // Old settings files still load, and the links never travel inside a look.
        let old: Settings = serde_json::from_str(r#"{"presets":[{"name":"x","data":{"size":50}}],"style_opts":{"sade":{"shake_icons":true}}}"#).unwrap();
        assert!(old.presets[0].artists.is_empty() && old.hotkeys);
        assert!(s.look().get("base_look").is_none() && s.look().get("hk_next").is_none());
    }
}

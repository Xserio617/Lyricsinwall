//! Reads the playing song from the Windows media session (GSMTC): the Spotify, Apple Music
//! and YouTube Music apps, and YouTube / YouTube Music in the browser.
//! No API, login or key of any service is needed.

use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::core::Interface;

use crate::lyrics::{self, Lyrics};

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub artist: String,
    pub title: String,
    /// Display name of the source ("Spotify", "Apple Music"...).
    pub source: &'static str,
}

/// Supported sources, in order of priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Spotify,
    AppleMusic,
    YtMusic,
    /// YouTube, YouTube Music or another site in a browser.
    Browser,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Spotify => "Spotify",
            Source::AppleMusic => "Apple Music",
            Source::YtMusic => "YouTube Music",
            Source::Browser => "Browser",
        }
    }

    /// Source from the session's app id (AUMID).
    pub fn of(app_id: &str) -> Option<Source> {
        let id = app_id.to_lowercase();
        let has = |w: &[&str]| w.iter().any(|x| id.contains(x));
        if has(&["spotify"]) {
            Some(Source::Spotify)
        } else if has(&["applemusic", "itunes"]) || (id.contains("apple") && id.contains("music")) {
            Some(Source::AppleMusic)
        } else if has(&["youtube-music", "youtubemusic", "youtube music", "ytmusic", "ytmdesktop", "th-ch"]) {
            Some(Source::YtMusic)
        } else if has(&["chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc.exe", "thebrowser"]) {
            Some(Source::Browser)
        } else {
            None
        }
    }
}

/// What the shortcuts and the control buttons can ask the player to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    PlayPause,
    Next,
    Previous,
}

impl Cmd {
    pub fn from_name(name: &str) -> Option<Cmd> {
        match name {
            "play" => Some(Cmd::PlayPause),
            "next" => Some(Cmd::Next),
            "prev" => Some(Cmd::Previous),
            _ => None,
        }
    }
}

/// Asks the player itself through Windows, so it works whatever is in front.
fn run_command(s: &Session, cmd: Cmd) -> windows::core::Result<bool> {
    match cmd {
        Cmd::PlayPause => s.TryTogglePlayPauseAsync()?.join(),
        Cmd::Next => s.TrySkipNextAsync()?.join(),
        Cmd::Previous => s.TrySkipPreviousAsync()?.join(),
    }
}

/// State shared between the UI and the background thread.
pub struct Shared {
    pub track: Option<Track>,
    /// When the song changed (for the title card).
    pub track_since: Instant,
    /// Allowed sources (from the settings): Spotify, Apple Music, YouTube Music, browser.
    pub allowed: [bool; 4],
    pub lyrics: Lyrics,
    pub playing: bool,
    /// Song position at `sampled_at` (ms).
    pub position_ms: i64,
    pub sampled_at: Instant,
    /// Album cover of the song, if the player gives one.
    pub cover: Option<Arc<Cover>>,
    /// Length of the song (ms), if known.
    pub duration_ms: Option<i64>,
}

/// Album cover: a small square image and the colors taken from it.
pub struct Cover {
    /// Side of the square image (pixels).
    pub size: u32,
    /// Premultiplied BGRA, `size * size` pixels.
    pub px: Vec<u8>,
    /// Up to 4 colors (r, g, b in 0–1), the most prominent first; lifted so they read as text.
    pub palette: Vec<[f32; 3]>,
    pub hash: u64,
}

/// Side of the stored cover image.
const COVER_SIZE: u32 = 160;

impl Shared {
    pub fn new() -> Self {
        Self {
            track: None,
            track_since: Instant::now(),
            allowed: [true; 4],
            lyrics: Lyrics::NotFound,
            playing: false,
            position_ms: 0,
            sampled_at: Instant::now(),
            cover: None,
            duration_ms: None,
        }
    }

    /// How far the song has got (0–1), if its length is known.
    pub fn progress(&self) -> Option<f32> {
        let d = self.duration_ms.filter(|&d| d > 0)?;
        Some((self.now_ms() as f32 / d as f32).clamp(0.0, 1.0))
    }

    /// Current estimated position (ms).
    pub fn now_ms(&self) -> i64 {
        if self.playing {
            self.position_ms + self.sampled_at.elapsed().as_millis() as i64
        } else {
            self.position_ms
        }
    }
}

/// Starts following the player; commands for it go into the returned channel.
pub fn spawn(shared: Arc<Mutex<Shared>>) -> mpsc::Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let mut manager: Option<Manager> = None;
        let mut current: Option<Track> = None;
        let mut current_app = String::new();
        // Polls since the song changed, and the hash of the previous song's cover: right after a
        // change some players still give the old cover for a moment.
        let mut polls = 0u32;
        let mut prev_cover = 0u64;

        loop {
            if manager.is_none() {
                manager = Manager::RequestAsync().and_then(|op| op.join()).ok();
            }
            let allowed = shared.lock().unwrap().allowed;
            let session = manager.as_ref().and_then(|m| pick_session(m, allowed, &current_app));

            match session.as_ref().and_then(|(s, src)| read(s, *src).ok()) {
                Some(info) => {
                    let changed = current.as_ref() != Some(&info.track);
                    {
                        let mut st = shared.lock().unwrap();
                        st.playing = info.playing;
                        st.position_ms = info.position_ms;
                        st.sampled_at = Instant::now();
                        st.duration_ms = info.duration_ms;
                        if changed {
                            st.track = Some(info.track.clone());
                            st.track_since = Instant::now();
                            st.lyrics = Lyrics::Loading;
                        }
                    }
                    if let Some((s, _)) = &session {
                        current_app = s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
                        if changed {
                            polls = 0;
                            prev_cover = shared.lock().unwrap().cover.as_ref().map_or(0, |c| c.hash);
                            shared.lock().unwrap().cover = None;
                        }
                        // Look a few times in the first seconds; the player may update it late.
                        if matches!(polls, 0 | 3 | 8 | 20) {
                            if let Some(c) = read_cover(s) {
                                let mut st = shared.lock().unwrap();
                                let fresh = c.hash != prev_cover || polls >= 8;
                                if fresh && st.cover.as_ref().is_none_or(|o| o.hash != c.hash) {
                                    st.cover = Some(Arc::new(c));
                                }
                            }
                        }
                        polls = polls.saturating_add(1);
                    }
                    if changed {
                        current = Some(info.track.clone());
                        // On a thread of its own: the player must stay in sight (and obey) meanwhile.
                        let shared = shared.clone();
                        thread::spawn(move || {
                            let is_current = |st: &Shared| st.track.as_ref() == Some(&info.track);
                            // Your own .lrc files first, otherwise LRCLIB.
                            let l = match lyrics::local(&info.track.artist, &info.track.title) {
                                Some(l) => l,
                                None => {
                                    // Skipping through songs: only look up the one it stops at.
                                    thread::sleep(Duration::from_millis(350));
                                    if !is_current(&shared.lock().unwrap()) {
                                        return;
                                    }
                                    lyrics::fetch_in_child(&info.track.artist, &info.track.title, &info.album, info.duration_ms)
                                }
                            };
                            // Store it if the song has not changed meanwhile.
                            let mut st = shared.lock().unwrap();
                            if is_current(&st) {
                                st.lyrics = l;
                            }
                        });
                    }
                }
                None => {
                    if current.take().is_some() {
                        let mut st = shared.lock().unwrap();
                        st.track = None;
                        st.cover = None;
                        st.lyrics = Lyrics::NotFound;
                        st.playing = false;
                    }
                }
            }
            match rx.recv_timeout(Duration::from_millis(400)) {
                Ok(cmd) => {
                    let allowed = shared.lock().unwrap().allowed;
                    if let Some((s, _)) = manager.as_ref().and_then(|m| pick_session(m, allowed, &current_app)) {
                        let _ = run_command(&s, cmd);
                    }
                    // Look again soon: the player needs a moment to react.
                    thread::sleep(Duration::from_millis(80));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                // Only while the program is closing.
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    tx
}

/// Which session's lyrics to show: playing ones first (by priority);
/// if none is playing, the last one shown (paused), and failing that, by priority.
fn pick_session(m: &Manager, allowed: [bool; 4], current_app: &str) -> Option<(Session, Source)> {
    let sessions = m.GetSessions().ok()?;
    let mut all: Vec<(Session, Source, bool, bool)> = (0..sessions.Size().ok()?)
        .filter_map(|i| sessions.GetAt(i).ok())
        .filter_map(|s| {
            let id = s.SourceAppUserModelId().ok()?.to_string_lossy();
            let src = Source::of(&id)?;
            if !allowed[src as usize] {
                return None;
            }
            let playing = s
                .GetPlaybackInfo()
                .and_then(|p| p.PlaybackStatus())
                .is_ok_and(|st| st == Status::Playing);
            Some((s, src, playing, id == current_app))
        })
        .collect();
    // Playing > current > priority.
    all.sort_by_key(|(_, src, playing, cur)| (!playing, !cur, *src));
    all.into_iter().next().map(|(s, src, ..)| (s, src))
}

/// Reads the session's cover image: cropped to a square, scaled down, with its colors.
fn read_cover(s: &Session) -> Option<Cover> {
    use windows::Graphics::Imaging::*;
    use windows::Storage::Streams::IRandomAccessStream;
    let props = s.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
    let stream: IRandomAccessStream = stream.cast().ok()?;
    let dec = BitmapDecoder::CreateAsync(&stream).ok()?.join().ok()?;
    let (w, h) = (dec.PixelWidth().ok()?, dec.PixelHeight().ok()?);
    if w == 0 || h == 0 {
        return None;
    }
    // Scale so the short side fits, then cut the middle square (video thumbnails are wide).
    let n = COVER_SIZE;
    let k = n as f32 / w.min(h) as f32;
    let (sw, sh) = (((w as f32 * k).round() as u32).max(n), ((h as f32 * k).round() as u32).max(n));
    let t = BitmapTransform::new().ok()?;
    t.SetScaledWidth(sw).ok()?;
    t.SetScaledHeight(sh).ok()?;
    t.SetInterpolationMode(BitmapInterpolationMode::Fant).ok()?;
    t.SetBounds(BitmapBounds { X: (sw - n) / 2, Y: (sh - n) / 2, Width: n, Height: n }).ok()?;
    let data = dec
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &t,
            ExifOrientationMode::RespectExifOrientation,
            ColorManagementMode::DoNotColorManage,
        )
        .ok()?
        .join()
        .ok()?;
    let px = data.DetachPixelData().ok()?.to_vec();
    if px.len() != (n * n * 4) as usize {
        return None;
    }
    let hash = px.iter().step_by(7).fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    let palette = cover_palette(&px);
    Some(Cover { size: n, px, palette, hash })
}

/// The cover's prominent colors: a color histogram weighted toward vivid colors, the
/// strongest ones that differ clearly from each other, then lifted so they read as text.
pub fn cover_palette(px: &[u8]) -> Vec<[f32; 3]> {
    // 4 bits per channel: 4096 bins of (count, sum r, sum g, sum b).
    let mut bins = vec![(0u32, 0u32, 0u32, 0u32); 4096];
    for p in px.chunks_exact(4).step_by(2) {
        if p[3] < 128 {
            continue;
        }
        let (b, g, r) = (p[0] as u32, p[1] as u32, p[2] as u32);
        let e = &mut bins[((r >> 4) << 8 | (g >> 4) << 4 | (b >> 4)) as usize];
        e.0 += 1;
        e.1 += r;
        e.2 += g;
        e.3 += b;
    }
    let mut cands: Vec<([f32; 3], f32)> = bins
        .iter()
        .filter(|e| e.0 > 0)
        .map(|e| {
            let c = [e.1 as f32 / e.0 as f32 / 255.0, e.2 as f32 / e.0 as f32 / 255.0, e.3 as f32 / e.0 as f32 / 255.0];
            let (_, s, v) = to_hsv(c);
            // Vivid colors count more; near-black counts little.
            let score = e.0 as f32 * (0.3 + 1.7 * s * s) * (0.25 + v.min(0.6));
            (c, score)
        })
        .collect();
    cands.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut out: Vec<[f32; 3]> = Vec::new();
    for (c, _) in cands {
        let far = out.iter().all(|o| {
            let d: f32 = (0..3).map(|i| (o[i] - c[i]).powi(2)).sum();
            d.sqrt() > 0.28
        });
        if far {
            out.push(c);
            if out.len() == 4 {
                break;
            }
        }
    }
    if out.is_empty() {
        out.push([1.0; 3]);
    }
    // Lift for readability: bright enough, not garish.
    for c in &mut out {
        let (h, s, v) = to_hsv(*c);
        *c = from_hsv(h, s.min(0.8), v.max(0.72));
    }
    out
}

fn to_hsv([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let h = if d <= 1e-6 {
        0.0
    } else if mx == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if mx == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, if mx > 0.0 { d / mx } else { 0.0 }, mx)
}

fn from_hsv(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0) * 6.0;
    let f = h - h.floor();
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    match h.floor() as i32 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Cleans up YouTube titles from the browser:
/// "Artist - Song (Official Video)" + channel "ArtistVEVO" → ("Artist", "Song").
/// If the album is known (YouTube Music) the metadata is already clean; only decorations go.
pub fn clean_browser(artist: &str, title: &str, album: &str) -> (String, String) {
    let mut artist = artist.trim().to_string();
    for suffix in [" - Topic", "VEVO", " - Konu"] {
        if let Some(a) = artist.strip_suffix(suffix) {
            artist = a.trim().to_string();
        }
    }
    let mut title = strip_decorations(title);
    if album.trim().is_empty() {
        // The trailing "| Channel" part goes first, then "Artist - Song" is split.
        if let Some((t, _)) = title.split_once(" | ") {
            title = t.trim().to_string();
        }
        for sep in [" - ", " – ", " — "] {
            if let Some((a, t)) = title.split_once(sep) {
                let (a, t) = (a.trim(), t.trim());
                if !a.is_empty() && !t.is_empty() {
                    artist = a.to_string();
                    title = t.to_string();
                    break;
                }
            }
        }
    }
    // Trailing parts such as "Song | Channel name".
    if let Some((t, _)) = title.split_once(" | ") {
        title = t.trim().to_string();
    }
    (artist, title.trim_matches(['"', '\'', '“', '”', '‘', '’', ' ']).to_string())
}

/// Removes video decorations in brackets: (Official Video), [Lyrics], (Klip)...
fn strip_decorations(title: &str) -> String {
    const WORDS: &[&str] = &[
        "official", "video", "audio", "lyric", "lyrics", "visualizer", "visualiser", "hd", "4k", "hq", "mv", "m/v",
        "clip", "klip", "sözleri", "sozleri", "şarkı sözleri", "live", "canlı", "music video", "remaster", "feat", "ft.",
    ];
    let mut out = String::new();
    let mut rest = title;
    while let Some(i) = rest.find(['(', '[']) {
        let close = if rest[i..].starts_with('(') { ')' } else { ']' };
        let Some(j) = rest[i..].find(close) else { break };
        let inner = rest[i + 1..i + j].to_lowercase();
        out.push_str(&rest[..i]);
        if !WORDS.iter().any(|w| inner.contains(w)) {
            out.push_str(&rest[i..=i + j]);
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Info {
    track: Track,
    album: String,
    playing: bool,
    position_ms: i64,
    duration_ms: Option<i64>,
}

fn read(s: &Session, src: Source) -> windows::core::Result<Info> {
    let props = s.TryGetMediaPropertiesAsync()?.join()?;
    let mut title = props.Title()?.to_string_lossy();
    let mut artist = props.Artist()?.to_string_lossy();
    let album = props.AlbumTitle()?.to_string_lossy();
    if matches!(src, Source::Browser | Source::YtMusic) {
        (artist, title) = clean_browser(&artist, &title, &album);
    }
    // Apple Music may give the artist as "Artist — Album".
    if src == Source::AppleMusic {
        if let Some((a, _)) = artist.split_once(" — ") {
            artist = a.trim().to_string();
        }
    }
    if title.is_empty() {
        return Err(windows::core::Error::empty());
    }
    let playing = s.GetPlaybackInfo()?.PlaybackStatus()? == Status::Playing;

    let tl = s.GetTimelineProperties()?;
    let pos_ms = tl.Position()?.duration / 10_000;
    let end_ms = tl.EndTime()?.duration / 10_000;
    let start_ms = tl.StartTime()?.duration / 10_000;
    let duration_ms = (end_ms > start_ms).then_some(end_ms - start_ms);

    // Spotify does not update the position constantly: add the time since the last update.
    let mut position_ms = pos_ms;
    if playing {
        let updated = tl.LastUpdatedTime()?.universal_time; // 100ns units since 1601
        let now = filetime_now();
        if updated > 0 && now > updated {
            position_ms += (now - updated) / 10_000;
        }
    }
    if let Some(d) = duration_ms {
        position_ms = position_ms.clamp(0, d);
    }

    Ok(Info {
        track: Track { artist, title, source: src.name() },
        album,
        playing,
        position_ms,
        duration_ms,
    })
}

fn filetime_now() -> i64 {
    const EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;
    let d = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    EPOCH_DIFF_100NS + (d.as_nanos() / 100) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_colors() {
        // Half red, a quarter blue, a quarter almost black: red first, then blue, both readable.
        let mut px = Vec::new();
        for i in 0..400 {
            let c: [u8; 4] = if i < 200 { [20, 20, 220, 255] } else if i < 300 { [200, 60, 10, 255] } else { [5, 5, 5, 255] };
            px.extend_from_slice(&c);
        }
        let p = cover_palette(&px);
        assert!(p[0][0] > 0.7 && p[0][2] < 0.3, "{p:?}");
        assert!(p[1][2] > 0.7, "{p:?}");
        assert!(p.iter().all(|c| c.iter().cloned().fold(0.0, f32::max) >= 0.7), "{p:?}");
    }

    #[test]
    fn classifies_sources() {
        assert_eq!(Source::of("Spotify.exe"), Some(Source::Spotify));
        assert_eq!(Source::of("AppleInc.AppleMusicWin_nzyj5cx40ttqa!App"), Some(Source::AppleMusic));
        assert_eq!(Source::of("com.github.th-ch.youtube-music"), Some(Source::YtMusic));
        assert_eq!(Source::of("Chrome"), Some(Source::Browser));
        assert_eq!(Source::of("MSEdge"), Some(Source::Browser));
        assert_eq!(Source::of("vlc.exe"), None);
    }

    #[test]
    fn cleans_youtube_titles() {
        let c = |a, t, al| clean_browser(a, t, al);
        assert_eq!(c("AdeleVEVO", "Adele - Hello (Official Music Video)", ""), ("Adele".into(), "Hello".into()));
        assert_eq!(c("Kanal", "Sezen Aksu - Gülümse [Klip]", ""), ("Sezen Aksu".into(), "Gülümse".into()));
        assert_eq!(c("Radiohead - Topic", "Let Down", ""), ("Radiohead".into(), "Let Down".into()));
        // YouTube Music: there is an album, the title is not split.
        assert_eq!(c("Daft Punk", "Get Lucky - Radio Edit", "Random Access Memories"), ("Daft Punk".into(), "Get Lucky - Radio Edit".into()));
        assert_eq!(c("X", "Song (Lyrics) | Best Hits", ""), ("X".into(), "Song".into()));
    }

    /// Run by hand: `cargo test -- --ignored --nocapture probe`
    #[test]
    #[ignore]
    fn probe() {
        unsafe {
            let _ = super::RoInitialize(super::RO_INIT_MULTITHREADED);
        }
        let m = super::Manager::RequestAsync().unwrap().join().unwrap();
        let (s, src) = super::pick_session(&m, [true; 4], "").expect("no media session");
        let info = super::read(&s, src).unwrap();
        println!(
            "{:?} playing={} pos={}ms dur={:?}",
            info.track, info.playing, info.position_ms, info.duration_ms
        );
        let c = crate::lyrics::Client::new().unwrap();
        match c.fetch(&info.track.artist, &info.track.title, &info.album, info.duration_ms) {
            crate::lyrics::Lyrics::Synced(l) => {
                println!("{} synced lines", l.len());
                for x in l.iter().take(3) {
                    println!("  {} {}", x.time_ms, x.text);
                }
            }
            other => println!("{other:?}"),
        }
    }
}

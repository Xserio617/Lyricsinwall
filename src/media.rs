//! Reads the playing song from the Windows media session (GSMTC): the Spotify, Apple Music
//! and YouTube Music apps, and YouTube / YouTube Music in the browser.
//! No API, login or key of any service is needed.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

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
}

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
        }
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

pub fn spawn(shared: Arc<Mutex<Shared>>) {
    thread::spawn(move || {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let mut manager: Option<Manager> = None;
        let mut current: Option<Track> = None;
        let mut current_app = String::new();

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
                        if changed {
                            st.track = Some(info.track.clone());
                            st.track_since = Instant::now();
                            st.lyrics = Lyrics::Loading;
                        }
                    }
                    if let Some((s, _)) = &session {
                        current_app = s.SourceAppUserModelId().map(|h| h.to_string_lossy()).unwrap_or_default();
                    }
                    if changed {
                        current = Some(info.track.clone());
                        // Your own .lrc files first, otherwise LRCLIB.
                        let l = lyrics::local(&info.track.artist, &info.track.title).unwrap_or_else(|| {
                            lyrics::fetch_in_child(&info.track.artist, &info.track.title, &info.album, info.duration_ms)
                        });
                        let mut st = shared.lock().unwrap();
                        // Store it if the song has not changed meanwhile.
                        if st.track.as_ref() == Some(&info.track) {
                            st.lyrics = l;
                        }
                    }
                }
                None => {
                    if current.take().is_some() {
                        let mut st = shared.lock().unwrap();
                        st.track = None;
                        st.lyrics = Lyrics::NotFound;
                        st.playing = false;
                    }
                }
            }
            thread::sleep(Duration::from_millis(400));
        }
    });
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

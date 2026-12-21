//! Fetching synced lyrics from LRCLIB (https://lrclib.net) and parsing LRC.

use std::sync::Arc;

use serde::Deserialize;
use windows::core::HSTRING;
use windows::Foundation::Uri;
use windows::Web::Http::HttpClient;

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub time_ms: i64,
    pub text: String,
    /// Word-by-word timing (enhanced LRC `<mm:ss.xx>` tags): when each word starts (ms).
    /// Empty means word times are estimated.
    pub words: Vec<i64>,
}

#[derive(Clone, Debug)]
pub enum Lyrics {
    Loading,
    Synced(Arc<Vec<Line>>),
    Instrumental,
    NotFound,
}

#[derive(Deserialize)]
struct LrcLibTrack {
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
    instrumental: Option<bool>,
    duration: Option<f64>,
}

pub struct Client {
    http: HttpClient,
}

impl Client {
    pub fn new() -> windows::core::Result<Self> {
        let http = HttpClient::new()?;
        let ua = concat!(
            "Lyricsinwall/",
            env!("CARGO_PKG_VERSION"),
            " (open source desktop lyrics overlay)"
        );
        let _ = http.DefaultRequestHeaders()?.UserAgent()?.TryParseAdd(&HSTRING::from(ua));
        Ok(Self { http })
    }

    fn get(&self, url: &str) -> Option<String> {
        let uri = Uri::CreateUri(&HSTRING::from(url)).ok()?;
        let body = self.http.GetStringAsync(&uri).ok()?.join().ok()?;
        Some(body.to_string_lossy())
    }

    pub fn fetch(&self, artist: &str, title: &str, album: &str, duration_ms: Option<i64>) -> Lyrics {
        let artist_main = artist.split([',', '&']).next().unwrap_or(artist).trim();
        let clean_title = clean_title(title);

        // 1) Exact match: /api/get
        if let Some(d) = duration_ms {
            let url = format!(
                "https://lrclib.net/api/get?artist_name={}&track_name={}&album_name={}&duration={}",
                esc(artist),
                esc(title),
                esc(album),
                (d + 500) / 1000
            );
            if let Some(track) = self.get(&url).and_then(|b| serde_json::from_str::<LrcLibTrack>(&b).ok()) {
                if let Some(l) = to_lyrics(&track) {
                    return l;
                }
            }
        }

        // 2) Search: the full title first, then the cleaned-up title
        let mut queries = vec![title.to_string()];
        if clean_title != title {
            queries.push(clean_title.clone());
        }
        for q in queries {
            let url = format!(
                "https://lrclib.net/api/search?artist_name={}&track_name={}",
                esc(artist_main),
                esc(&q)
            );
            let Some(results) = self
                .get(&url)
                .and_then(|b| serde_json::from_str::<Vec<LrcLibTrack>>(&b).ok())
            else {
                continue;
            };
            // Pick the synced result with the closest duration.
            let best = results
                .iter()
                .filter(|t| t.synced_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty()))
                .min_by_key(|t| match (duration_ms, t.duration) {
                    (Some(d), Some(td)) => ((d as f64 / 1000.0) - td).abs() as i64,
                    _ => 0,
                });
            if let Some(l) = best.and_then(to_lyrics) {
                return l;
            }
            if results.iter().any(|t| t.instrumental == Some(true)) {
                return Lyrics::Instrumental;
            }
        }
        Lyrics::NotFound
    }
}

/// Fetches lyrics in a short-lived child process (`exe --fetch ...`).
///
/// Once the HTTP + TLS stack (WinRT HttpClient, schannel, crypt32...) is loaded it leaves
/// ~3 MB of memory behind for good; lyrics are fetched once per song, so that load goes to
/// a child process that exits when done instead of the main process.
pub fn fetch_in_child(artist: &str, title: &str, album: &str, duration_ms: Option<i64>) -> Lyrics {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Never in the way of a game or anything else in front.
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    let Ok(exe) = std::env::current_exe() else { return Lyrics::NotFound };
    let out = std::process::Command::new(exe)
        .arg("--fetch")
        .args([artist, title, album, &duration_ms.unwrap_or(-1).to_string()])
        .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match out {
        Ok(o) => decode(&String::from_utf8_lossy(&o.stdout)),
        Err(_) => Lyrics::NotFound,
    }
}

/// Child process entry: `--fetch <artist> <title> <album> <duration_ms>`.
pub fn child_main(args: &[String]) {
    use std::io::Write;
    let get = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    let dur = get(3).parse::<i64>().ok().filter(|d| *d > 0);
    unsafe {
        let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
    }
    let l = match Client::new() {
        Ok(c) => c.fetch(get(0), get(1), get(2), dur),
        Err(_) => Lyrics::NotFound,
    };
    let _ = std::io::stdout().write_all(encode(&l).as_bytes());
}

/// Plain text format returned by the child: first line S/I/N, then `ms<TAB>text` lines.
fn encode(l: &Lyrics) -> String {
    match l {
        Lyrics::Synced(lines) => {
            let mut s = String::from("S\n");
            for x in lines.iter() {
                let words: Vec<String> = x.words.iter().map(|w| w.to_string()).collect();
                s.push_str(&format!("{}\t{}\t{}\n", x.time_ms, x.text.replace(['\t', '\n', '\r'], " "), words.join(",")));
            }
            s
        }
        Lyrics::Instrumental => "I\n".into(),
        _ => "N\n".into(),
    }
}

fn decode(s: &str) -> Lyrics {
    let mut it = s.lines();
    match it.next() {
        Some("S") => {
            let lines: Vec<Line> = it
                .filter_map(|l| {
                    let mut f = l.split('\t');
                    let time_ms = f.next()?.parse().ok()?;
                    let text = f.next()?.to_string();
                    let words = f.next().unwrap_or("").split(',').filter_map(|w| w.parse().ok()).collect();
                    Some(Line { time_ms, text, words })
                })
                .collect();
            if lines.is_empty() { Lyrics::NotFound } else { Lyrics::Synced(Arc::new(lines)) }
        }
        Some("I") => Lyrics::Instrumental,
        _ => Lyrics::NotFound,
    }
}

fn to_lyrics(t: &LrcLibTrack) -> Option<Lyrics> {
    if t.instrumental == Some(true) {
        return Some(Lyrics::Instrumental);
    }
    let lines = parse_lrc(t.synced_lyrics.as_deref()?);
    (!lines.is_empty()).then(|| Lyrics::Synced(Arc::new(lines)))
}

fn esc(s: &str) -> String {
    Uri::EscapeComponent(&HSTRING::from(s))
        .map(|h| h.to_string_lossy())
        .unwrap_or_default()
}

/// "Song - Remastered 2011" / "Song (feat. X)" → "Song"
fn clean_title(title: &str) -> String {
    let mut t = title;
    if let Some(i) = t.find(" - ") {
        t = &t[..i];
    }
    for pat in [" (feat", " (with", " [feat", " (ft."] {
        // to_ascii_lowercase keeps the byte length, so slicing stays safe.
        if let Some(i) = t.to_ascii_lowercase().find(pat) {
            t = &t[..i];
        }
    }
    t.trim().to_string()
}

/// Parses `[mm:ss.xx] text` lines. A line may carry several time tags.
pub fn parse_lrc(src: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for raw in src.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else { break };
            match parse_ts(&rest[1..end]) {
                Some(ms) => times.push(ms),
                None => break, // meta tags such as [ar:...]
            }
            rest = rest[end + 1..].trim_start();
        }
        let (text, words) = strip_word_tags(rest.trim());
        for ms in times {
            out.push(Line { time_ms: ms, text: text.clone(), words: words.clone() });
        }
    }
    out.sort_by_key(|l| l.time_ms);
    out
}

/// Enhanced LRC: `<00:12.30>Word <00:12.80>next` → ("Word next", [12300, 12800]).
/// A word without a tag takes the previous one's time; with no tags at all the list is empty.
fn strip_word_tags(src: &str) -> (String, Vec<i64>) {
    if !src.contains('<') {
        return (src.to_string(), Vec::new());
    }
    let mut text = String::new();
    let mut times: Vec<Option<i64>> = Vec::new();
    let mut pending: Option<i64> = None;
    let mut rest = src;
    while !rest.is_empty() {
        if rest.starts_with('<') {
            if let Some(end) = rest.find('>') {
                if let Some(ms) = parse_ts(&rest[1..end]) {
                    pending = Some(ms);
                    rest = &rest[end + 1..];
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        let word_start = !ch.is_whitespace() && text.chars().last().is_none_or(|c| c.is_whitespace());
        if word_start {
            times.push(pending.take());
        }
        text.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    // Collapse extra spaces (left between tags).
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if times.iter().all(Option::is_none) {
        return (text, Vec::new());
    }
    let mut last = times.iter().flatten().next().copied().unwrap_or(0);
    let words = times
        .into_iter()
        .map(|t| {
            if let Some(t) = t {
                last = t;
            }
            last
        })
        .collect();
    (text, words)
}

/// Folder for your own lyrics files: %APPDATA%\Lyricsinwall\lyrics
pub fn local_dir() -> Option<std::path::PathBuf> {
    Some(crate::settings::app_data_dir()?.join("lyrics"))
}

/// Normalized for matching: lowercase, letters and digits only.
fn norm(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).filter(|c| c.is_alphanumeric()).collect()
}

/// Finds this song's file among the `.lrc` files in the folder. The file name can be
/// "Artist - Title.lrc" or "Title.lrc"; if no name matches, the [ar:] / [ti:] tags are checked.
pub fn local(artist: &str, title: &str) -> Option<Lyrics> {
    let dir = local_dir()?;
    let artist_main = artist.split([',', '&']).next().unwrap_or(artist).trim();
    let titles = [norm(title), norm(&clean_title(title))];
    let full: Vec<String> = titles.iter().map(|t| norm(artist_main) + t).collect();
    let mut by_tags = None;
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let path = e.path();
        if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("lrc")) {
            continue;
        }
        let stem = norm(&path.file_stem()?.to_string_lossy());
        let by_name = full.contains(&stem) || titles.contains(&stem);
        if !by_name && by_tags.is_some() {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&path) else { continue };
        let tag = |k: &str| {
            src.lines().find_map(|l| {
                let l = l.trim();
                l.strip_prefix(&format!("[{k}:")).and_then(|r| r.strip_suffix(']')).map(norm)
            })
        };
        let tagged = tag("ti").is_some_and(|t| titles.contains(&t))
            && tag("ar").is_none_or(|a| a == norm(artist_main) || norm(artist).contains(&a));
        if by_name || tagged {
            let lines = parse_lrc(&src);
            if lines.is_empty() {
                continue;
            }
            let l = Lyrics::Synced(Arc::new(lines));
            if by_name {
                return Some(l);
            }
            by_tags = Some(l);
        }
    }
    by_tags
}

fn parse_ts(tag: &str) -> Option<i64> {
    let (m, s) = tag.split_once(':')?;
    let m: i64 = m.trim().parse().ok()?;
    let s: f64 = s.trim().parse().ok()?;
    Some(m * 60_000 + (s * 1000.0).round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lrc() {
        let l = parse_lrc("[ar:X]\n[00:01.50]Merhaba\n[00:03.00][00:10.00]Tekrar\n[00:05.00]");
        let t: Vec<_> = l.iter().map(|l| (l.time_ms, l.text.as_str())).collect();
        assert_eq!(t, vec![(1500, "Merhaba"), (3000, "Tekrar"), (5000, ""), (10000, "Tekrar")]);
    }

    #[test]
    fn parses_word_timing() {
        let l = parse_lrc("[00:12.00]<00:12.00>Gözlerin <00:12.60>bir  <00:13.10>deniz <00:14.00>");
        assert_eq!(l[0].text, "Gözlerin bir deniz");
        assert_eq!(l[0].words, vec![12000, 12600, 13100]);
        // An untagged word takes the previous time; an untagged line has an empty list.
        let l = parse_lrc("[00:01.00]<00:01.00>a b <00:02.00>c\n[00:03.00]düz satır");
        assert_eq!(l[0].words, vec![1000, 1000, 2000]);
        assert!(l[1].words.is_empty());
    }

    #[test]
    fn cleans_title() {
        assert_eq!(clean_title("Song - Remastered 2011"), "Song");
        assert_eq!(clean_title("Song (feat. Someone)"), "Song");
        assert_eq!(clean_title("Song"), "Song");
    }

    #[test]
    fn child_format_roundtrips() {
        let l = Lyrics::Synced(Arc::new(vec![
            Line { time_ms: 1200, text: "Gözlerin\tdeniz".into(), words: vec![1200, 1900] },
            Line { time_ms: 3400, text: "".into(), ..Default::default() },
        ]));
        match decode(&encode(&l)) {
            Lyrics::Synced(v) => {
                assert_eq!(v.len(), 2);
                assert_eq!(v[0].time_ms, 1200);
                assert_eq!(v[0].text, "Gözlerin deniz");
                assert_eq!(v[0].words, vec![1200, 1900]);
                assert_eq!(v[1].text, "");
            }
            _ => panic!(),
        }
        assert!(matches!(decode(&encode(&Lyrics::Instrumental)), Lyrics::Instrumental));
        assert!(matches!(decode(""), Lyrics::NotFound));
    }
}

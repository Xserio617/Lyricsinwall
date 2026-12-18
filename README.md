# Lyricsinwall

A small Windows tool written in Rust that writes the **synced lyrics** of the song playing in Spotify, Apple Music, YouTube Music or the browser (YouTube) **right onto your desktop**.

- No window, no frame, no taskbar button: just text on top of the wallpaper.
- It sits at desktop level, **behind** open windows, so it never gets in the way.
- Mouse clicks pass straight through the text.
- Lines fade out and in smoothly as they change.
- It is controlled only from the **hidden icons** (system tray): right click → Settings / Edit position / Presets / Hide / Start with Windows / Quit. Double click opens the settings.
- No Spotify account, API key or login needed.
- A title card for a few seconds when the song changes; dots counting down during long instrumental breaks.
- When paused the text fades (or stays / hides); it hides while a fullscreen game or video is in front.
- With several monitors you choose which one shows the lyrics.
- A single ~850 KB exe, a few MB of private memory, ~0 CPU when idle with still styles.

## How it works

1. **Playing song:** title, artist, duration and position are read from the Windows media session (Global System Media Transport Controls). The Spotify, Apple Music and YouTube Music apps and browsers (YouTube, YouTube Music) are supported; each can be turned off in the settings. With several sessions, the one playing (and the one shown before) wins. Browser title decorations such as "(Official Video)" or "| Channel" are stripped and "Artist - Song" is split.
2. **Your own lyrics:** put `Artist - Song.lrc` (or `Song.lrc`, or any .lrc with `[ar:]`/`[ti:]` tags) into `%APPDATA%\Lyricsinwall\lyrics` and it is used before anything is looked up online. With inline `<mm:ss.xx>` stamps (word-by-word timing) the Karaoke and Word by word styles light each word up at exactly that moment.
3. **Lyrics:** time-stamped (LRC) lyrics come from the open [LRCLIB](https://lrclib.net) API. This runs in a child process (`--fetch`) that starts once per song and exits, so the HTTP/TLS libraries never hold memory in the main process.
4. **Drawing:** text is drawn with DirectWrite only (no Direct2D/Direct3D is loaded) into a transparent bitmap and pushed to the desktop with per-pixel alpha through `UpdateLayeredWindow`. On every frame the window is only as big as the text; frames whose image does not change are not drawn at all.

## Styles

| Style | Behavior |
|---|---|
| Simple | The line fades in softly, with the next line below |
| Karaoke | Words light up as they are sung; the sung word lifts slightly |
| Jitter | Letters tremble; a strong jolt when the line arrives, then it settles |
| Typewriter | Typed letter by letter, with a blinking cursor at the end |
| Word by word | Each word pops in the moment it is sung |
| Wave | Letters ripple continuously |
| Flow | Recent lines stack up; the new one enters from below, older ones fade |
| Rain | Letters fall from above in random order and bounce into place; the old line pours down |
| Wind | Letters blow in from the left and sway in a light breeze; the old line flies off to the right |
| Burst | The new line bursts out letter by letter from the middle; the old one shatters in every direction |
| Random | Every line comes in a different style; two lines in a row never share one |

The "Motion" setting sets how strong jitter, waves, tilt and similar motion are.

### Colors

| Mode | Behavior |
|---|---|
| Solid | One color |
| Gradient | Horizontal, vertical or diagonal blend between the palette colors |
| Spread | A palette color for each word or letter, in order or at random |
| Rainbow | A rainbow across the text; it can flow continuously |

The palette holds up to 6 colors; each is edited with the color picker in the settings window (color field, hue bar, hex code). **Color themes** set a ready two-color palette in one click.

**Colors from:**

- **My colors:** the palette above.
- **Album cover:** up to four bright, distinct colors are picked from the playing song's cover (with no cover, your own palette is used). The color modes still apply.
- **Auto:** colors are picked from the wallpaper right behind the text, light text on dark backgrounds and dark text on light ones, tinted with the wallpaper's hue.

### Glass

**Text texture** turns the letters themselves into glass: inside each letter the wallpaper behind shows through, bent toward the edges like a lens, with light caught on the edges facing up-left and a softer reflection on the others. The text's shadow and glow stay.

**Panel behind** puts a glass panel behind the text. It is fixed to the text area (the box the position editor shows), so it keeps its size from line to line and only fades in and out with the lyrics.

| Look | Behavior |
|---|---|
| Liquid glass | Clear glass: the wallpaper a little more saturated, bent near the edges, with a bright rim |
| Frost | Milky, frosted glass |
| Smoke | Dark tinted glass |

The **Blur** slider sets how soft the wallpaper behind the glass gets. Glass needs a copy of the wallpaper; it is taken only while glass or Auto colors are on (every few seconds for live wallpapers, rarely for still ones) and dropped when they are off.

### Layout

- **Arc:** the line bends into a smile or a frown, each letter turned along the curve.
- **Previous line:** the line just sung stays above the current one, small and dim.
- **Song progress:** a thin line under the lyrics showing how far the song has got.
- **Cover on title card:** the album cover above the song title when the song changes.
- **Place it on the desktop:** from the tray menu (Edit position…) or the settings page. The screen dims and a frame shows the text box: drag it to move, drag its side handles to change the width; it snaps to the screen's center. Enter or a double click saves, Esc puts it back. Sample text shows when nothing is playing.

### Style options

Options that apply to the selected style only; each style remembers its own values.

- **Neon glow:** a soft glow in the text's own colors (gradient, spread and rainbow included); the stronger it gets, the more the inside of the text shifts toward white.
- **Spread:** how far the glow reaches.
- **Neon sign flicker:** with the glow on, letters flicker on one by one when a line arrives, like neon tubes warming up, and now and then a letter buzzes.
- **Scattered layout:** lines sit at a random spot on the screen, slightly tilted. The spot comes from the line's text, so a line never moves while it is visible.
  - **Copies:** the current line also appears elsewhere on the screen (up to 6). Each copy sits at a random spot at a clearly different angle. Copies are placed with gaps between them, taking their tilted boxes into account, so they never touch each other or the previous/next line; if there is no room, fewer copies appear. Copies are not drawn from scratch: they are stamped, rotated, from the painted main line.
    - **Mixed styles:** each copy comes in a style different from the main one and from the others (one trembles, one waves, one is typed…). Copies are then drawn one by one, so this costs more.
  - In the scattered layout each text has its own small window; no screen-sized canvas is kept.
- **Outline:** a black or white line around the text.
- **Glitch:** red/blue channel split; now and then horizontal strips slip out of place.
- **Backdrop:** a soft dark patch behind the text for readability on light wallpapers.
- **Sound reaction:** listens to whatever the computer plays (WASAPI loopback, from any app): bass makes the text grow and shrink, treble makes the letters tremble, and the text dims a little in silence. It only listens while this option is on and a song is playing.
  - **Shake on beats:** all lyrics shake together on beats.
  - **Desktop shake (wallpaper / icons, separately):** on beats where the sound rises clearly above the average of the last few seconds, the desktop shakes for ~0.3 s. **Threshold** sets how loud it has to get, **strength** how hard it shakes.
    - *Icons:* the icon window is moved a few pixels and put back; icon order and positions never change.
    - *Wallpaper:* the windows of Explorer or of a live wallpaper app are never touched. Like live wallpaper apps do, Lyricsinwall puts a hidden window of its own inside the wallpaper layer (WorkerW), behind the icons. When a shake starts, an image of the wallpaper is taken once on a separate thread, enlarged by ~1% so no gap shows at the edges, and shifted in this window for the length of the shake; afterwards the window is hidden and the image freed.
      - With a static picture, the image file Windows reports is drawn with the same fit (fill, fit, stretch, center, tile, span).
      - With a live wallpaper (Wallpaper Engine, Lively…) the current frame is captured from the layer. That capture contains the icons too, so the real icons are hidden during the shake and the ones in the image shake with the wallpaper.
      - If Explorer restarts the layer is set up again; on exit the window is detached from Explorer and destroyed.

### Font modes

- **Single:** the one font you pick.
- **My picks:** random among the fonts you added (up to 8).
- **Random:** random among all installed fonts. Symbol and icon fonts, and fonts without extended Latin letters (ğ, ş, İ, ı), are skipped.

In the last two modes the font can change per line or per word. The same line always comes in the same font.

Colors and glow are applied in `src/paint.rs`: the renderer draws text as coverage masks instead of colors, the paint step turns the masks into the selected color mode, and the glow comes from a shrunk, blurred copy of the text.

Each style is a single pure function in `src/styles.rs`: from the song time it produces the blocks to draw at that moment (text, position, per letter/word offset, scale, rotation, opacity). To add a style, write a function and add it to `STYLES` and to the list in `src/ui/settings.html`.

To look at frames while designing a style, without Spotify:

```powershell
.\target\release\lyricsinwall.exe --snapshot frames
```

This writes five moments of every style with sample lyrics into `frames\` as BMP files, and the drawing time per frame into `bench.txt`.

## Building

Needs Windows 10/11 and [Rust](https://rustup.rs).

```powershell
cargo build --release
.\target\release\lyricsinwall.exe
```

## Presets

At the top of the settings window, **+ Save** stores the current look (style, text, colors, style options…) under a name; click the name to go back to it in one click, × deletes it. The same style can be saved several times with different options (e.g. "Neon wave" and "Scattered wave"). Presets can also be picked from the tray icon menu (right click → Presets); the applied one is checked. Settings unrelated to the look, such as sources, monitor and sync offset, are not part of a preset.

## Settings

Double click the tray icon (or right click → Settings…, or run the exe again). Font, weight, size, alignment, colors, opacity, shadow, position, sync offset (global and **for the playing song only**), pause behavior, monitor and sources can be changed; every change shows on the desktop right away and is saved to `%APPDATA%\Lyricsinwall\settings.json`.

The settings window is a separate process of the same exe started with `--settings-ui` (WebView2). The overlay itself never loads WebView2; when the window closes, that process ends too. The two processes talk over `WM_COPYDATA`.

Coming from the old name (Spotify Lyrics Overlay)? Settings, your own lyrics files and the "start with Windows" entry carry over on first start.

## Known limits

- If LRCLIB has no lyrics for a song, nothing is shown.
- Spotify's position can drift by a few hundred ms now and then; fix it with the offset in the settings (for one song only if needed).
- In the browser (YouTube) the title is not always "Artist - Song", so lyrics may not be found for some videos.

## Tests

```powershell
cargo test
# Tries the playing song and the lyrics lookup live (something must be playing):
cargo test -- --ignored --nocapture probe
```

## License

MIT. Lyrics come from LRCLIB and belong to their owners.

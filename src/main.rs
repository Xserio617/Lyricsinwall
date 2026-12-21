//! Lyricsinwall: shows the synced lyrics of the playing song right on the desktop.
//! No window, no taskbar button: just text on the desktop and a tray icon
//! among the hidden icons (right click → Quit).

#![windows_subsystem = "windows"]

mod audio;
mod desktop;
mod editor;
mod game;
mod hotkeys;
mod lyrics;
mod media;
mod overlay;
mod paint;
mod settings;
mod settings_window;
mod snapshot;
mod styles;
mod wallzoom;
mod watch;

use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::hash::{Hash, Hasher};
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use lyrics::{Line, Lyrics};
use media::{Cmd, Shared};
use overlay::Overlay;
use settings::Settings;
use settings_window::{find, read_copydata, send_copydata, COPY_STATUS, COPY_UPDATE};

/// Class of the overlay window (the settings process finds it by this).
pub const OVERLAY_CLASS: PCWSTR = w!("LyricsinwallClass");

const WM_TRAY: u32 = WM_APP + 1;
/// Sent to the running instance when started a second time: open the settings.
const WM_OPEN_SETTINGS: u32 = WM_APP + 2;
const ID_SETTINGS: usize = 4;
const ID_EDIT: usize = 5;
const ID_TOGGLE: usize = 1;
const ID_AUTOSTART: usize = 2;
const ID_QUIT: usize = 3;
const ID_GAME: usize = 6;
const ID_PLAY: usize = 7;
const ID_NEXT: usize = 8;
const ID_PREV: usize = 9;
/// Presets menu: ID_PRESET + index.
const ID_PRESET: usize = 100;
const TIMER_ID: usize = 1;
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("Lyricsinwall");
/// Autostart entry of the old name; replaced by the new one on first start.
const OLD_RUN_VALUE: PCWSTR = w!("SpotifyLyricsOverlay");

struct App {
    shared: Arc<Mutex<Shared>>,
    /// Commands for the music player.
    player: std::sync::mpsc::Sender<Cmd>,
    hotkeys: hotkeys::Hotkeys,
    /// The linked preset that was last switched to by itself (inner None: no preset linked).
    linked: Option<Option<String>>,
    /// Sound reaction meter (listens only while on).
    meter: Arc<audio::Meter>,
    /// The wallpaper zoom on beats.
    zoom: wallzoom::WallZoom,
    /// Copy of the wallpaper for glass panels and automatic colors (only while needed).
    wall: desktop::WallSampler,
    /// When the last zoom started, and the previous beat value.
    kick: Option<Instant>,
    last_beat: f32,
    /// How long a frame takes lately (ms).
    cost: f32,
    overlay: Option<Overlay>,
    /// Animation clock (for continuous motion).
    started: Instant,
    /// Current timer interval (ms): 16 while animating, 100 when still.
    interval: u32,
    visible: bool,
    taskbar_created: u32,
    hwnd: HWND,
    settings: Settings,
    /// When the last change was made, if there are unsaved changes.
    dirty_since: Option<Instant>,
    /// Last status sent to the settings window (and to which window).
    last_status: String,
    status_target: Option<HWND>,
    last_status_at: Instant,
    /// Fade for pause / fullscreen: 1 = fully visible, 0 = hidden.
    fade: f32,
    /// When the song was paused, if it is paused.
    paused_at: Option<Instant>,
    /// Whether a fullscreen app is in front on the lyrics screen (last check).
    fullscreen: bool,
    fullscreen_checked: Instant,
    /// Last look at the window in front and at the process list, for game mode.
    game_checked: Option<Instant>,
    game_scanned: Option<Instant>,
    /// The settings window must be told that the settings changed: what blocks game mode, or "".
    game_note: Option<&'static str>,
    last_tick: Instant,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn main() -> windows::core::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    // Child process: fetching lyrics (checked first, since the arguments contain song names).
    if args.get(1).map(String::as_str) == Some("--fetch") {
        lyrics::child_main(&args[2..]);
        return Ok(());
    }
    if args.iter().any(|a| a == "--settings-ui") {
        return settings_window::run();
    }
    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        return snapshot::run(args.get(i + 1).map(String::as_str).unwrap_or("snapshots"));
    }
    if let Some(i) = args.iter().position(|a| a == "--snapshot-editor") {
        return snapshot::run_editor(args.get(i + 1).map(String::as_str).unwrap_or("snapshots"));
    }
    if let Some(i) = args.iter().position(|a| a == "--bench") {
        return snapshot::bench(args.get(i + 1).map(String::as_str), args.get(i + 2).map(String::as_str));
    }
    if let Some(i) = args.iter().position(|a| a == "--snapshot-wall") {
        return snapshot::run_on_wallpaper(args.get(i + 1).map(String::as_str).unwrap_or("snapshots"), args.iter().any(|a| a == "--still"));
    }
    unsafe {
        // Single instance.
        let _mutex = CreateMutexW(None, true, w!("Local\\Lyricsinwall"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Already running: open its settings window.
            if let Some(h) = find(OVERLAY_CLASS) {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(Some(h), WM_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        migrate_autostart();

        let shared = Arc::new(Mutex::new(Shared::new()));
        let player = media::spawn(shared.clone());
        watch::spawn();
        let meter = audio::Meter::new();
        audio::spawn(meter.clone());

        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = OVERLAY_CLASS;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            // Layered + click-through + not on the taskbar + never takes focus.
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Lyricsinwall"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinst),
            None,
        )?;

        desktop::restore_icons();
        let settings = Settings::load();
        shared.lock().unwrap().allowed = settings.sources();
        APP.with(|a| {
            *a.borrow_mut() = Some(App {
                shared,
                player,
                hotkeys: Default::default(),
                linked: None,
                meter,
                zoom: wallzoom::WallZoom::default(),
                wall: desktop::WallSampler::default(),
                kick: None,
                last_beat: 0.0,
                cost: 0.0,
                overlay: Overlay::new(hwnd, &settings).ok(),
                hwnd,
                settings,
                dirty_since: None,
                last_status: String::new(),
                status_target: None,
                last_status_at: Instant::now(),
                started: Instant::now(),
                interval: 100,
                fade: 1.0,
                paused_at: None,
                fullscreen: false,
                fullscreen_checked: Instant::now(),
                game_checked: None,
                game_scanned: None,
                game_note: None,
                last_tick: Instant::now(),
                visible: true,
                taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            })
        });

        add_tray_icon(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        SetTimer(Some(hwnd), TIMER_ID, 100, None);
        if std::env::args().any(|a| a == "--settings") {
            open_settings();
        }
        if std::env::args().any(|a| a == "--edit-position") {
            open_editor();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        remove_tray_icon(hwnd);
        save_if_dirty(true);
        if let Some(h) = find(settings_window::CLASS) {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_TIMER => {
                let out = APP.with(|a| {
                    let mut g = a.try_borrow_mut().ok()?;
                    tick(g.as_mut()?)
                });
                // Outside the borrow, so messages arriving during dispatch can reach APP.
                send_game_note(hwnd);
                if let Some((to, json)) = out {
                    send_copydata(to, hwnd, COPY_STATUS, &json);
                }
                save_if_dirty(false);
                LRESULT(0)
            }
            // Stay at desktop level: never rise above any window (except in game mode).
            WM_WINDOWPOSCHANGING if !editor::is_open() && !game::raised() => {
                let pos = &mut *(lp.0 as *mut WINDOWPOS);
                pos.hwndInsertAfter = HWND_BOTTOM;
                pos.flags &= !SWP_NOZORDER;
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
                APP.with(|a| {
                    if let Some(app) = a.borrow_mut().as_mut() {
                        // The wallpaper may have changed too.
                        app.wall.invalidate();
                        app.zoom.invalidate();
                        rebuild_overlay(app);
                    }
                });
                LRESULT(0)
            }
            WM_TRAY => {
                let ev = (lp.0 & 0xFFFF) as u32;
                if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                    show_menu(hwnd);
                } else if ev == WM_LBUTTONDBLCLK {
                    open_settings();
                }
                LRESULT(0)
            }
            WM_COPYDATA => {
                let (kind, text) = read_copydata(lp);
                if kind == COPY_UPDATE {
                    on_settings_message(&text);
                }
                LRESULT(1)
            }
            WM_HOTKEY => {
                // Checked again here: the last look may be a few seconds old.
                if let Some(cmd) = hotkeys::command(wp.0).filter(|_| game::blocked_by().is_none()) {
                    send_command(cmd);
                }
                LRESULT(0)
            }
            WM_OPEN_SETTINGS => {
                open_settings();
                LRESULT(0)
            }
            WM_DESTROY => {
                // Leave the desktop as it was.
                APP.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(app) = g.as_mut() {
                            app.zoom.close();
                            app.hotkeys.release(hwnd);
                        }
                    }
                });
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => {
                let tc = APP.with(|a| a.try_borrow().ok().and_then(|g| g.as_ref().map(|a| a.taskbar_created)).unwrap_or(0));
                if tc != 0 && msg == tc {
                    // Explorer restarted: put the tray icon back and rebuild the wallpaper layer.
                    add_tray_icon(hwnd);
                    APP.with(|a| {
                        if let Ok(mut g) = a.try_borrow_mut() {
                            if let Some(app) = g.as_mut() {
                                app.zoom.invalidate();
                            }
                        }
                    });
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
    }
}

fn target_lines(st: &Shared, s: &Settings) -> (String, String) {
    if st.track.is_none() {
        return (String::new(), String::new());
    }
    match &st.lyrics {
        Lyrics::Instrumental => ("♪".into(), String::new()),
        Lyrics::Synced(lines) => {
            let key = st.track.as_ref().map(|t| Settings::song_key(&t.artist, &t.title)).unwrap_or_default();
            let now = st.now_ms() + s.offset_for(&key);
            let idx = lines.partition_point(|l| l.time_ms <= now);
            let next = lines.get(idx).map(|l| l.text.clone()).unwrap_or_default();
            if idx == 0 {
                return (String::new(), next);
            }
            let cur = &lines[idx - 1].text;
            let cur = if cur.is_empty() { "♪".to_string() } else { cur.clone() };
            (cur, next)
        }
        Lyrics::Loading | Lyrics::NotFound => (String::new(), String::new()),
    }
}

/// Game mode: raises the lyrics while a game or fullscreen app is in front, and turns itself off when
/// a blocked program is running. The process list is always read right before raising.
fn game_tick(app: &mut App) {
    if !app.settings.game_mode {
        if game::raised() {
            lower(app);
        }
        return;
    }
    if app.game_checked.is_some_and(|t| t.elapsed().as_millis() < 400) {
        return;
    }
    app.game_checked = Some(Instant::now());
    let front = app.visible && app.overlay.as_ref().is_some_and(|ov| game::in_front(ov.monitor));
    // With nothing to raise, now and then is enough (reading the list takes a few ms).
    if !front && !game::raised() && app.game_scanned.is_some_and(|t| t.elapsed().as_secs() < 3) {
        return;
    }
    app.game_scanned = app.game_checked;
    if let Some(by) = game::blocked_by() {
        app.settings.game_mode = false;
        app.dirty_since = Some(Instant::now());
        app.game_note = Some(by);
        lower(app);
        return;
    }
    if editor::is_open() {
        return;
    }
    if front {
        // Again on every check: the game may have come up above them.
        game::set_raised(true);
        if let Some(ov) = &app.overlay {
            ov.place();
        }
    } else if game::raised() {
        lower(app);
    }
}

/// Back to desktop level.
fn lower(app: &App) {
    game::set_raised(false);
    match &app.overlay {
        Some(ov) => ov.place(),
        None => game::place(app.hwnd),
    }
}

/// Tells the settings window (if open) that the settings changed outside of it.
fn send_game_note(hwnd: HWND) {
    let json = APP.with(|a| {
        let mut g = a.try_borrow_mut().ok()?;
        let app = g.as_mut()?;
        let by = app.game_note.take()?;
        Some(serde_json::json!({ "apply_settings": app.settings, "game_blocked": by }).to_string())
    });
    if let (Some(json), Some(win)) = (json, find(settings_window::CLASS)) {
        send_copydata(win, hwnd, COPY_STATUS, &json);
    }
}

fn send_command(cmd: Cmd) {
    APP.with(|a| {
        if let Ok(g) = a.try_borrow() {
            if let Some(app) = g.as_ref() {
                let _ = app.player.send(cmd);
            }
        }
    });
}

/// Switches to the preset linked to the playing artist, and back to the user's own look after.
/// Acts only when the linked preset changes, so a look picked by hand stays until then.
fn artist_tick(app: &mut App) {
    if editor::is_open() {
        return;
    }
    let artist = match &app.shared.lock().unwrap().track {
        Some(t) => t.artist.clone(),
        None => return,
    };
    let found = app.settings.preset_for(&artist).map(|(p, others)| (p.clone(), others));
    let name = found.as_ref().map(|(p, _)| p.name.clone());
    if app.linked.as_ref() == Some(&name) {
        return;
    }
    let first = app.linked.replace(name).is_none();
    let s = &app.settings;
    let new = match (found, s.base_look.clone()) {
        // Just started, with the look the user left it with.
        (Some((_, true)), None) if first => return,
        (Some((p, true)), _) => Settings { base_look: None, ..s.with_preset(&p) },
        (Some((p, false)), base) => Settings { base_look: base.or_else(|| Some(s.look())), ..s.with_preset(&p) },
        (None, Some(b)) => {
            let own = settings::Preset { data: b, ..Default::default() };
            Settings { base_look: None, ..s.with_preset(&own) }
        }
        (None, None) => return,
    };
    app.game_note = Some("");
    apply_settings(app, new);
}

/// Advances one frame. Returns the status for the settings window, if any.
fn tick(app: &mut App) -> Option<(HWND, String)> {
    let begun = Instant::now();
    game_tick(app);
    artist_tick(app);
    let seen = watch::seen();
    app.hotkeys.update(app.hwnd, &app.settings, seen.blocked.is_none());
    let mut outgoing = None;
    let (lines, song_ms, seed, card, playing, cover, progress) = {
        let st = app.shared.lock().unwrap();
        if app.last_status_at.elapsed().as_millis() >= 250 {
            app.last_status_at = Instant::now();
            let win = find(settings_window::CLASS);
            if win != app.status_target {
                app.status_target = win;
                app.last_status.clear();
                // Closed while waiting for a key press.
                app.hotkeys.paused = false;
            }
            if let Some(win) = win {
                let json = status_json(&st, &app.settings, &app.hotkeys, seen);
                if json != app.last_status {
                    app.last_status = json.clone();
                    outgoing = Some((win, json));
                }
            }
        }
        let lines: Arc<Vec<Line>> = match (&st.track, &st.lyrics) {
            (Some(_), Lyrics::Synced(l)) => l.clone(),
            (Some(_), Lyrics::Instrumental) => Arc::new(vec![Line { time_ms: 0, text: "♪".into(), ..Default::default() }]),
            _ => Arc::new(Vec::new()),
        };
        // While the position is being edited, show sample lines when nothing is playing.
        let editing = editor::is_open();
        let sample = editing && lines.is_empty();
        let lines = if sample { sample_lines() } else { lines };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(t) = &st.track {
            t.title.hash(&mut h);
            t.artist.hash(&mut h);
        }
        let key = st.track.as_ref().map(|t| Settings::song_key(&t.artist, &t.title)).unwrap_or_default();
        // Title card: the first few seconds after the song changes.
        let age = st.track_since.elapsed().as_secs_f32();
        let card = match &st.track {
            _ if editing => None,
            Some(t) if app.settings.title_card && age < styles::CARD_SECS => Some((t.title.clone(), t.artist.clone(), age)),
            _ => None,
        };
        let song_ms = if sample { 1_000 + 3_000 * 5 + 1_500 } else { st.now_ms() + app.settings.offset_for(&key) };
        (lines, song_ms, h.finish(), card, st.playing || editing, st.cover.clone(), st.progress())
    };
    let editing = editor::is_open();
    if !app.visible {
        return outgoing;
    }
    let s = &app.settings;
    let Some(ov) = app.overlay.as_mut() else { return outgoing };
    let wall = app.started.elapsed().as_secs_f32();

    // Fade on pause and hide in fullscreen: ease toward the target visibility.
    let now = Instant::now();
    let dt = now.duration_since(app.last_tick).as_secs_f32().min(0.25);
    app.last_tick = now;
    if playing {
        app.paused_at = None;
    } else if app.paused_at.is_none() {
        app.paused_at = Some(now);
    }
    if !s.hide_fullscreen {
        app.fullscreen = false;
    } else if app.fullscreen_checked.elapsed().as_millis() >= 400 {
        app.fullscreen_checked = now;
        app.fullscreen = overlay::fullscreen_on(ov.monitor);
    }
    let paused_for = app.paused_at.map_or(0.0, |t| t.elapsed().as_secs_f32());
    let target = if editing {
        1.0
    } else if app.fullscreen && !game::raised() {
        0.0
    } else if paused_for > 2.0 {
        match s.paused.as_str() {
            "kalsin" => 1.0,
            "solsun" => 0.3,
            _ => 0.0,
        }
    } else {
        1.0
    };
    app.fade += (target - app.fade) * (1.0 - (-dt * 5.0).exp());
    if (app.fade - target).abs() < 0.01 {
        app.fade = target;
    }
    let fading = app.fade != target;

    let has_cover = cover.is_some();
    ov.set_cover(cover);
    let want_wall = ov.wants_wall() && app.fade > 0.0;
    ov.set_wall(app.wall.poll(want_wall, !(game::raised() && app.wall.has_copy())));
    app.meter.enabled.store(s.style_opts().react > 0.0 && playing && app.fade > 0.0, std::sync::atomic::Ordering::Relaxed);
    let ctx = styles::Ctx {
        lines: &lines,
        song_ms,
        wall,
        seed,
        s,
        area: ov.area,
        scale: ov.scale,
        card: card.as_ref().map(|(t, a, age)| (t.as_str(), a.as_str(), *age)),
        audio: app.meter.read(),
        progress,
        has_cover,
    };
    let au = ctx.audio;
    let mut out = styles::frame(&ctx, ov);

    // Wallpaper zoom: on beats where the sound rises clearly above the last seconds' average.
    let o = s.style_opts();
    let zoom_on = o.react > 0.0 && o.shake_wall && playing && app.fade > 0.5 && !app.fullscreen && !game::raised();
    app.zoom.update(zoom_on);
    let onset = au.beat > app.last_beat + 0.05;
    app.last_beat = au.beat;
    if zoom_on && onset && au.loud > 1.15 + o.desk_thresh * 0.9 && app.kick.is_none_or(|t| t.elapsed().as_millis() > 220) {
        app.kick = Some(now);
        app.zoom.kick((0.02 + 0.08 * o.desk_power) * o.react.max(0.5));
    }
    if app.fade < 0.01 {
        out.blocks.clear();
        out.shapes.clear();
        out.animating = false;
    } else if app.fade < 1.0 {
        for b in &mut out.blocks {
            b.fx.alpha *= app.fade;
        }
        for sh in &mut out.shapes {
            sh.alpha *= app.fade;
        }
    }
    let _ = ov.draw(&out.blocks, &out.shapes, wall);

    // ~60 fps while animating, ~30 if only colors flow, otherwise an occasional check.
    let want = if out.animating || fading {
        16
    } else if ov.animates() && !out.blocks.is_empty() {
        33
    } else {
        100
    };
    // Above a game, half the frames are enough: the game needs the time more.
    let want = if game::raised() { want.max(33) } else { want };
    // A very heavy look gets fewer frames instead of a whole processor core.
    app.cost += (begun.elapsed().as_secs_f32() * 1000.0 - app.cost) * 0.1;
    let want = want.max(((app.cost * 1.4 / 8.0).ceil() * 8.0) as u32);
    if want != app.interval {
        app.interval = want;
        unsafe {
            SetTimer(Some(app.hwnd), TIMER_ID, want, None);
        }
    }
    outgoing
}

// ---------------------------------------------------------------------------
// Tray icon
// ---------------------------------------------------------------------------

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    unsafe {
        nid.hIcon = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
    }
    let tip: Vec<u16> = "Lyricsinwall".encode_utf16().collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &tray_data(hwnd));
    }
}

fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &tray_data(hwnd));
    }
}

fn toggle(hwnd: HWND) {
    APP.with(|a| {
        if let Some(app) = a.borrow_mut().as_mut() {
            app.visible = !app.visible;
            unsafe {
                let _ = ShowWindow(hwnd, if app.visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            // Nothing is drawn while hidden: the wallpaper copy goes too.
            app.zoom.close();
        }
    });
}

fn toggle_game_mode() {
    APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else { return };
        let Some(app) = g.as_mut() else { return };
        let mut new = app.settings.clone();
        new.game_mode = !new.game_mode;
        app.game_note = Some("");
        apply_settings(app, new);
    });
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let visible = APP.with(|a| a.borrow().as_ref().map(|a| a.visible).unwrap_or(true));
        let Ok(menu) = CreatePopupMenu() else { return };
        let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, w!("Settings…"));
        let _ = AppendMenuW(menu, MF_STRING, ID_EDIT, w!("Edit position…"));
        // Presets: switch in one click (the applied one is checked).
        let (names, active) = APP.with(|a| {
            a.borrow().as_ref().map_or((Vec::new(), None), |a| {
                (a.settings.presets.iter().map(|p| p.name.clone()).collect::<Vec<_>>(), a.settings.active_preset())
            })
        });
        if !names.is_empty() {
            if let Ok(sub) = CreatePopupMenu() {
                for (i, n) in names.iter().enumerate() {
                    let check = if active == Some(i) { MF_CHECKED } else { MF_UNCHECKED };
                    // & counts as a shortcut letter in menus.
                    let label = windows::core::HSTRING::from(n.replace('&', "&&"));
                    let _ = AppendMenuW(sub, MF_STRING | check, ID_PRESET + i, &label);
                }
                let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, w!("Presets"));
            }
        }
        // The player's controls, while there is one.
        let playing = APP.with(|a| {
            a.borrow().as_ref().and_then(|a| {
                let st = a.shared.lock().unwrap();
                st.track.as_ref().map(|_| st.playing)
            })
        });
        if let Some(playing) = playing {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, ID_PLAY, if playing { w!("Pause") } else { w!("Play") });
            let _ = AppendMenuW(menu, MF_STRING, ID_NEXT, w!("Next song"));
            let _ = AppendMenuW(menu, MF_STRING, ID_PREV, w!("Previous song"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        }
        let _ = AppendMenuW(menu, MF_STRING, ID_TOGGLE, if visible { w!("Hide") } else { w!("Show") });
        let (on, blocked) = (APP.with(|a| a.borrow().as_ref().is_some_and(|a| a.settings.game_mode)), game::blocked_by());
        let _ = match blocked {
            Some(by) => AppendMenuW(menu, MF_STRING | MF_GRAYED, ID_GAME, &windows::core::HSTRING::from(format!("Game mode (blocked by {by})"))),
            None => AppendMenuW(menu, MF_STRING | if on { MF_CHECKED } else { MF_UNCHECKED }, ID_GAME, w!("Game mode")),
        };
        let auto = if autostart_enabled() { MF_CHECKED } else { MF_UNCHECKED };
        let _ = AppendMenuW(menu, MF_STRING | auto, ID_AUTOSTART, w!("Start with Windows"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("Quit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        match cmd.0 as usize {
            ID_SETTINGS => open_settings(),
            ID_EDIT => open_editor(),
            ID_TOGGLE => toggle(hwnd),
            ID_GAME => toggle_game_mode(),
            ID_PLAY => send_command(Cmd::PlayPause),
            ID_NEXT => send_command(Cmd::Next),
            ID_PREV => send_command(Cmd::Previous),
            ID_AUTOSTART => set_autostart(!autostart_enabled()),
            ID_QUIT => {
                let _ = DestroyWindow(hwnd);
            }
            n if n >= ID_PRESET => apply_preset(hwnd, n - ID_PRESET),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Start with Windows (HKCU\...\Run)
// ---------------------------------------------------------------------------

fn autostart_enabled() -> bool {
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, None).is_ok()
    }
}

/// The app used to be called Spotify Lyrics Overlay: carry its "start with Windows" entry over.
fn migrate_autostart() {
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, OLD_RUN_VALUE, RRF_RT_REG_SZ, None, None, None).is_err() {
            return;
        }
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key).is_ok() {
            let _ = RegDeleteValueW(key, OLD_RUN_VALUE);
            let _ = RegCloseKey(key);
        }
        set_autostart(true);
    }
}

fn set_autostart(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_SET_VALUE, &mut key).is_err() {
            return;
        }
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let val: Vec<u16> = format!("\"{}\"", exe.display())
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let bytes = std::slice::from_raw_parts(val.as_ptr() as *const u8, val.len() * 2);
                let _ = RegSetValueExW(key, RUN_VALUE, None, REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(key, RUN_VALUE);
        }
        let _ = RegCloseKey(key);
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

fn rebuild_overlay(app: &mut App) {
    app.overlay = Overlay::new(app.hwnd, &app.settings).ok();
    // Redraw with the new settings right away.
    tick(app);
}

fn status_json(st: &Shared, s: &Settings, hk: &hotkeys::Hotkeys, seen: watch::Seen) -> String {
    let (line, next) = target_lines(st, s);
    let lyrics = match &st.lyrics {
        Lyrics::Loading => "loading",
        Lyrics::Synced(_) => "synced",
        Lyrics::Instrumental => "instrumental",
        Lyrics::NotFound => "none",
    };
    serde_json::json!({
        "playing": st.playing,
        "title": st.track.as_ref().map(|t| t.title.as_str()),
        "artist": st.track.as_ref().map(|t| t.artist.as_str()),
        "source": st.track.as_ref().map(|t| t.source),
        "song_key": st.track.as_ref().map(|t| Settings::song_key(&t.artist, &t.title)),
        "lyrics": lyrics,
        "line": line,
        "next": next,
        "hk_failed": hk.failed,
        "hk_blocked": seen.blocked,
        "wallpaper_app": seen.wallpaper,
    })
    .to_string()
}

/// Opens the settings window in a separate process (brings it forward if already open).
fn open_settings() {
    unsafe {
        if let Some(h) = find(settings_window::CLASS) {
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
            return;
        }
    }
    save_if_dirty(true); // the settings process reads it from the file
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--settings-ui").spawn();
    }
}

fn sample_lines() -> Arc<Vec<Line>> {
    let texts = [
        "Earlier lines can stay",
        "as a trail of the song",
        "fading out one by one",
        "Every line takes a spot",
        "The line before shows up here",
        "Your lyrics will be right here",
        "with the next line below",
        "and the rest after it",
    ];
    Arc::new(texts.iter().enumerate().map(|(k, t)| Line { time_ms: 1_000 + 3_000 * k as i64, text: (*t).into(), ..Default::default() }).collect())
}

/// Opens the on-screen position editor over the lyrics screen.
fn open_editor() {
    let opts = APP.with(|a| {
        let g = a.borrow();
        let app = g.as_ref()?;
        let ov = app.overlay.as_ref()?;
        let s = &app.settings;
        Some(editor::Opts {
            area: ov.area,
            scale: ov.scale,
            size: s.size as f32,
            show_next: s.show_next,
            show_prev: s.show_prev,
            pos: editor::Pos {
                x: s.anchor_x,
                y: s.anchor_y,
                w: s.width,
                layout: styles::LAYOUTS.iter().position(|l| *l == s.layout).unwrap_or(0),
                shuffle: s.layout_order == "shuffle",
                extra: editor::EXTRAS.iter().position(|e| *e == s.extra).unwrap_or(0),
                count: s.extra_count,
            },
            hidden: false,
        })
    });
    let Some(o) = opts else { return };
    editor::open(o, set_position);
    // The lyrics come above the windows while editing, right under the editor.
    if let (Some(h), Some(ed)) = (APP.with(|a| a.borrow().as_ref().map(|a| a.hwnd)), editor::hwnd()) {
        unsafe {
            let _ = SetWindowPos(h, Some(ed), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

/// From the editor: the text box moved (`finished` when it closes).
fn set_position(p: editor::Pos, finished: bool) {
    let msg = APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else { return None };
        let app = g.as_mut()?;
        let mut new = app.settings.clone();
        new.anchor_x = p.x;
        new.anchor_y = p.y;
        new.width = p.w;
        new.layout = styles::LAYOUTS[p.layout.min(styles::LAYOUTS.len() - 1)].into();
        new.layout_order = if p.shuffle { "shuffle" } else { "sequence" }.into();
        new.extra = editor::EXTRAS[p.extra.min(editor::EXTRAS.len() - 1)].into();
        new.extra_count = p.count;
        apply_settings(app, new.sanitized());
        tick(app);
        if !finished {
            return None;
        }
        app.dirty_since = Some(Instant::now());
        let win = find(settings_window::CLASS)?;
        Some((win, app.hwnd, serde_json::json!({ "apply_settings": app.settings }).to_string()))
    });
    if finished {
        save_if_dirty(true);
        // Back to desktop level.
        APP.with(|a| {
            if let Some(app) = a.borrow().as_ref() {
                lower(app);
            }
        });
    }
    if let Some((win, from, json)) = msg {
        send_copydata(win, from, COPY_STATUS, &json);
    }
}

/// Message from the page: {"type":"update","settings":{...}}, {"type":"edit_position"},
/// {"type":"media","cmd":"next"} or {"type":"hotkeys_pause","on":true}
pub fn on_settings_message(body: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else { return };
    if v.get("type").and_then(|t| t.as_str()) == Some("edit_position") {
        open_editor();
        return;
    }
    if v.get("type").and_then(|t| t.as_str()) == Some("media") {
        if let Some(cmd) = v.get("cmd").and_then(|c| c.as_str()).and_then(Cmd::from_name) {
            send_command(cmd);
        }
        return;
    }
    if v.get("type").and_then(|t| t.as_str()) == Some("hotkeys_pause") {
        APP.with(|a| {
            if let Ok(mut g) = a.try_borrow_mut() {
                if let Some(app) = g.as_mut() {
                    app.hotkeys.paused = v.get("on").and_then(|o| o.as_bool()).unwrap_or(false);
                    app.hotkeys.update(app.hwnd, &app.settings, watch::seen().blocked.is_none());
                }
            }
        });
        return;
    }
    if v.get("type").and_then(|t| t.as_str()) != Some("update") {
        return;
    }
    let Some(new) = v
        .get("settings")
        .and_then(|s| serde_json::from_value::<Settings>(s.clone()).ok())
    else {
        return;
    };
    let mut new = new.sanitized();
    APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else { return };
        let Some(app) = g.as_mut() else { return };
        // The look to go back to is kept here; only picking a look by hand drops it.
        let picked = v.get("picked").and_then(|p| p.as_bool()).unwrap_or(false);
        new.base_look = if picked { None } else { app.settings.base_look.clone() };
        // A renamed preset is still the same one: not a reason to switch again.
        if let Some(Some(name)) = &mut app.linked {
            let old = &app.settings.presets;
            if old.len() == new.presets.len() && !new.presets.iter().any(|p| p.name == *name) {
                if let Some(i) = old.iter().position(|p| p.name == *name) {
                    *name = new.presets[i].name.clone();
                }
            }
        }
        apply_settings(app, new);
    });
}

/// Applies a preset from the tray menu; updates the settings window too if it is open.
fn apply_preset(hwnd: HWND, i: usize) {
    APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else { return };
        let Some(app) = g.as_mut() else { return };
        let Some(p) = app.settings.presets.get(i).cloned() else { return };
        // Picked by hand: this is the user's own look now.
        let new = Settings { base_look: None, ..app.settings.with_preset(&p) };
        apply_settings(app, new);
        if let Some(win) = find(settings_window::CLASS) {
            let json = serde_json::json!({ "apply_settings": app.settings }).to_string();
            send_copydata(win, hwnd, COPY_STATUS, &json);
        }
    });
}

fn apply_settings(app: &mut App, mut new: Settings) {
    // Every way of turning game mode on ends up here.
    if new.game_mode && !app.settings.game_mode {
        if let Some(by) = game::blocked_by() {
            new.game_mode = false;
            app.game_note = Some(by);
        }
    }
    {
        if new == app.settings {
            return;
        }
        // If only timing/style/motion changed, the renderer need not be rebuilt.
        let needs_rebuild = {
            let o = &app.settings;
            o.font_family != new.font_family
                || o.font_mode != new.font_mode
                || o.fonts != new.fonts
                || o.font_unit != new.font_unit
                || o.font_weight != new.font_weight
                || o.size != new.size
                || o.monitor != new.monitor
        };
        app.settings = new;
        app.shared.lock().unwrap().allowed = app.settings.sources();
        app.dirty_since = Some(Instant::now());
        if needs_rebuild {
            rebuild_overlay(app);
        } else {
            // Colors, opacity, shadow, glow, glass…: the renderer is updated in place.
            if let Some(ov) = app.overlay.as_mut() {
                ov.set_look(&app.settings);
            }
        }
    }
}

/// Writes changes to disk (not on every step while dragging a slider, but once it stops).
fn save_if_dirty(force: bool) {
    APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else { return };
        let Some(app) = g.as_mut() else { return };
        if let Some(t) = app.dirty_since {
            if force || t.elapsed().as_millis() > 600 {
                app.settings.save();
                app.dirty_since = None;
            }
        }
    });
}

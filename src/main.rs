//! Lyricsinwall: shows the synced lyrics of the playing song right on the desktop.
//! No window, no taskbar button: just text on the desktop and a tray icon
//! among the hidden icons (right click → Quit).

#![windows_subsystem = "windows"]

mod audio;
mod desktop;
mod editor;
mod lyrics;
mod media;
mod overlay;
mod paint;
mod settings;
mod settings_window;
mod snapshot;
mod styles;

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
use media::Shared;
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
/// Presets menu: ID_PRESET + index.
const ID_PRESET: usize = 100;
const TIMER_ID: usize = 1;
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("Lyricsinwall");
/// Autostart entry of the old name; replaced by the new one on first start.
const OLD_RUN_VALUE: PCWSTR = w!("SpotifyLyricsOverlay");

struct App {
    shared: Arc<Mutex<Shared>>,
    /// Sound reaction meter (listens only while on).
    meter: Arc<audio::Meter>,
    /// Desktop shake (wallpaper and icons).
    desk: desktop::Shaker,
    /// Copy of the wallpaper for glass panels and automatic colors (only while needed).
    wall: desktop::WallSampler,
    /// When the last desktop shake started, and the previous beat value.
    desk_kick: Option<Instant>,
    last_beat: f32,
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
    if let Some(i) = args.iter().position(|a| a == "--snapshot-wall") {
        return snapshot::run_on_wallpaper(args.get(i + 1).map(String::as_str).unwrap_or("snapshots"));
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
        media::spawn(shared.clone());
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

        let settings = Settings::load();
        shared.lock().unwrap().allowed = settings.sources();
        APP.with(|a| {
            *a.borrow_mut() = Some(App {
                shared,
                meter,
                desk: desktop::Shaker::new(),
                wall: desktop::WallSampler::default(),
                desk_kick: None,
                last_beat: 0.0,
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
                if let Some((to, json)) = out {
                    send_copydata(to, hwnd, COPY_STATUS, &json);
                }
                save_if_dirty(false);
                LRESULT(0)
            }
            // Stay at desktop level: never rise above any window.
            WM_WINDOWPOSCHANGING if !editor::is_open() => {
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
            WM_OPEN_SETTINGS => {
                open_settings();
                LRESULT(0)
            }
            WM_DESTROY => {
                // Never leave the desktop shifted.
                APP.with(|a| {
                    if let Ok(mut g) = a.try_borrow_mut() {
                        if let Some(app) = g.as_mut() {
                            app.desk.close();
                        }
                    }
                });
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => {
                let tc = APP.with(|a| a.borrow().as_ref().map(|a| a.taskbar_created).unwrap_or(0));
                if tc != 0 && msg == tc {
                    // Explorer restarted: put the tray icon back and rebuild the wallpaper layer.
                    add_tray_icon(hwnd);
                    APP.with(|a| {
                        if let Ok(mut g) = a.try_borrow_mut() {
                            if let Some(app) = g.as_mut() {
                                app.desk.explorer_restarted();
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

/// Advances one frame. Returns the status for the settings window, if any.
fn tick(app: &mut App) -> Option<(HWND, String)> {
    let mut outgoing = None;
    let (lines, song_ms, seed, card, playing, cover, progress) = {
        let st = app.shared.lock().unwrap();
        if app.last_status_at.elapsed().as_millis() >= 250 {
            app.last_status_at = Instant::now();
            let win = find(settings_window::CLASS);
            if win != app.status_target {
                app.status_target = win;
                app.last_status.clear();
            }
            if let Some(win) = win {
                let json = status_json(&st, &app.settings);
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
    } else if app.fullscreen {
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
    ov.set_wall(app.wall.poll(want_wall, !app.desk.active()));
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

    // Desktop shake: on beats where the sound rises clearly above the last seconds' average.
    let o = s.style_opts();
    let desk_on = o.react > 0.0 && (o.shake_wall || o.shake_icons) && playing && app.fade > 0.5 && !app.fullscreen;
    let onset = au.beat > app.last_beat + 0.05;
    app.last_beat = au.beat;
    if desk_on && onset {
        desktop::debug_log(&format!("beat: loud {:.2} threshold {:.2}", au.loud, 1.15 + o.desk_thresh * 0.9));
    }
    if desk_on && onset && au.loud > 1.15 + o.desk_thresh * 0.9 && app.desk_kick.is_none_or(|t| t.elapsed().as_millis() > 220) {
        app.desk_kick = Some(now);
    }
    let shaking = match app.desk_kick {
        Some(t) if desk_on && t.elapsed().as_secs_f32() < 0.32 => {
            let e = t.elapsed().as_secs_f32();
            let amp = ov.scale * (4.0 + 14.0 * o.desk_power) * o.react.max(0.3) * (-e / 0.09).exp();
            // A new direction every ~35 ms.
            // A different direction sequence on each beat (based on when it hit).
            let step = ((e / 0.035) as u64) ^ (t.duration_since(app.started).as_millis() as u64).wrapping_mul(0x9e37_79b9);
            let dir = |salt: u64| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (step, salt, seed).hash(&mut h);
                let v = h.finish();
                (((v & 0xffff) as f32 / 65535.0 - 0.5) * 2.0 * amp).round() as i32
            };
            let wall = if o.shake_wall { (dir(1), dir(2)) } else { (0, 0) };
            let icons = if o.shake_icons { (dir(3), dir(4)) } else { (0, 0) };
            app.desk.shake(wall, icons);
            true
        }
        _ => {
            app.desk.shake((0, 0), (0, 0));
            false
        }
    };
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
    let want = if out.animating || fading || shaking || app.desk.active() {
        16
    } else if ov.animates() && !out.blocks.is_empty() {
        33
    } else {
        100
    };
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
        }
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
        let _ = AppendMenuW(menu, MF_STRING, ID_TOGGLE, if visible { w!("Hide") } else { w!("Show") });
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

fn status_json(st: &Shared, s: &Settings) -> String {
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
        if let Some(h) = APP.with(|a| a.borrow().as_ref().map(|a| a.hwnd)) {
            unsafe {
                let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                let _ = SetWindowPos(h, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
    if let Some((win, from, json)) = msg {
        send_copydata(win, from, COPY_STATUS, &json);
    }
}

/// Message from the page: {"type":"update","settings":{...}} or {"type":"edit_position"}
pub fn on_settings_message(body: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else { return };
    if v.get("type").and_then(|t| t.as_str()) == Some("edit_position") {
        open_editor();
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
    let new = new.sanitized();
    APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else { return };
        let Some(app) = g.as_mut() else { return };
        apply_settings(app, new);
    });
}

/// Applies a preset from the tray menu; updates the settings window too if it is open.
fn apply_preset(hwnd: HWND, i: usize) {
    APP.with(|a| {
        let Ok(mut g) = a.try_borrow_mut() else { return };
        let Some(app) = g.as_mut() else { return };
        let Some(p) = app.settings.presets.get(i).cloned() else { return };
        let new = app.settings.with_preset(&p);
        apply_settings(app, new);
        if let Some(win) = find(settings_window::CLASS) {
            let json = serde_json::json!({ "apply_settings": app.settings }).to_string();
            send_copydata(win, hwnd, COPY_STATUS, &json);
        }
    });
}

fn apply_settings(app: &mut App, new: Settings) {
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

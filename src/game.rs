//! Game mode: while a game is in front, the lyrics come above it. They stay an
//! ordinary click-through window; nothing touches the game.
//!
//! Some games must never see a window on top of them. While one of the programs in `BLOCKED`
//! runs, game mode cannot be turned on, and it turns itself off if one starts. Only the names
//! in the system's process list are read; no process is ever opened.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, THREAD_PRIORITY_NORMAL};
use windows::Win32::UI::WindowsAndMessaging::*;

/// What to show → how the names of its processes start (lowercase). Add a line per game.
const BLOCKED: &[(&str, &[&str])] = &[
    ("Valorant", &["valorant"]),
    ("League of Legends", &["leagueclient", "league of legends"]),
    ("Riot Client", &["riotclient", "riot client"]),
];

/// Window classes of common game engines (how the name starts): these count as a game in a
/// plain window too, not only when they cover the whole screen.
const GAME_WINDOWS: &[&str] = &["SDL_app", "GLFW", "LWJGL", "UnityWndClass", "UnrealWindow", "Valve001", "Engine"];

fn is_game_class(class: &str) -> bool {
    GAME_WINDOWS.iter().any(|g| class.starts_with(g))
}

/// Is a game in front on this screen: anything fullscreen, or a known kind of game window?
pub fn in_front(mon: HMONITOR) -> bool {
    if crate::overlay::fullscreen_on(mon) {
        return true;
    }
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || (!mon.is_invalid() && MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) != mon) {
            return false;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        is_game_class(&String::from_utf16_lossy(&cls[..n]))
    }
}

/// Whether the lyrics windows are above the other windows right now.
static RAISED: AtomicBool = AtomicBool::new(false);

pub fn raised() -> bool {
    RAISED.load(Ordering::Relaxed)
}

/// Above a game the drawing also gives way to it (lower thread priority).
pub fn set_raised(on: bool) {
    if RAISED.swap(on, Ordering::Relaxed) != on {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), if on { THREAD_PRIORITY_BELOW_NORMAL } else { THREAD_PRIORITY_NORMAL });
        }
    }
}

type Programs = &'static [(&'static str, &'static [&'static str])];

fn match_name(list: Programs, exe: &str) -> Option<&'static str> {
    let exe = exe.to_lowercase();
    list.iter().find(|(_, names)| names.iter().any(|n| exe.starts_with(n))).map(|(label, _)| *label)
}

/// The running program that rules game mode out, if any. If the process list cannot be read
/// completely, the answer is "blocked" too.
pub fn blocked_by() -> Option<&'static str> {
    running(BLOCKED)
}

/// The first program of the list that is running.
pub fn running(list: Programs) -> Option<&'static str> {
    const UNKNOWN: Option<&str> = Some("an unknown program");
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return UNKNOWN };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        let mut next = Process32FirstW(snap, &mut e);
        while next.is_ok() && found.is_none() {
            let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            found = match_name(list, &String::from_utf16_lossy(&e.szExeFile[..n]));
            next = Process32NextW(snap, &mut e);
        }
        if let (None, Err(err)) = (found, next) {
            if err.code() != ERROR_NO_MORE_FILES.to_hresult() {
                found = UNKNOWN;
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// Puts a window where it belongs now: above everything, or back at desktop level.
pub fn place(hwnd: HWND) {
    const KEEP: SET_WINDOW_POS_FLAGS = SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);
    unsafe {
        if raised() {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, KEEP);
        } else {
            let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, KEEP);
            let _ = SetWindowPos(hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, KEEP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_game_windows() {
        for c in ["SDL_app", "GLFW30", "UnityWndClass", "UnrealWindow"] {
            assert!(is_game_class(c), "{c}");
        }
        for c in ["Chrome_WidgetWin_1", "CabinetWClass", "LyricsinwallSettings", ""] {
            assert!(!is_game_class(c), "{c}");
        }
    }

    /// Looks at whatever is in front right now; changes nothing.
    #[test]
    #[ignore]
    fn probe_front() {
        let mon = crate::overlay::monitors()[0].handle;
        println!("fullscreen {} game {} blocked {:?}", crate::overlay::fullscreen_on(mon), in_front(mon), blocked_by());
    }

    #[test]
    fn knows_the_blocked_programs() {
        for exe in [
            "VALORANT.exe",
            "VALORANT-Win64-Shipping.exe",
            "RiotClientServices.exe",
            "RiotClientUx.exe",
            "Riot Client.exe",
            "LeagueClientUxRender.exe",
            "League of Legends.exe",
        ] {
            assert!(match_name(BLOCKED, exe).is_some(), "{exe}");
        }
        for exe in ["explorer.exe", "Spotify.exe", "cs2.exe", "vgtray.exe", ""] {
            assert!(match_name(BLOCKED, exe).is_none(), "{exe}");
        }
    }
}

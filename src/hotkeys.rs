//! Music shortcuts that work with any program in front.
//!
//! Windows' own `RegisterHotKey` is used: Windows tells us when exactly these key combinations
//! are pressed. No other key is seen, and nothing is hooked. While a program that game mode
//! refuses (see `game`) is running, the shortcuts are given back to Windows.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::media::Cmd;
use crate::settings::Settings;

/// Setting name, command, in the order of the hotkey ids (1…).
const KEYS: [(&str, Cmd); 3] = [("hk_play", Cmd::PlayPause), ("hk_next", Cmd::Next), ("hk_prev", Cmd::Previous)];

/// "Ctrl+Alt+Right" → modifiers and key. None if it is not usable as a shortcut.
pub fn parse(text: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut key = None;
    for part in text.split('+').map(str::trim) {
        match part {
            "Ctrl" => mods |= MOD_CONTROL,
            "Alt" => mods |= MOD_ALT,
            "Shift" => mods |= MOD_SHIFT,
            _ if key.is_none() => key = Some(key_code(part)?),
            _ => return None,
        }
    }
    // Without Ctrl or Alt the key would be lost for typing everywhere.
    if mods.0 & (MOD_CONTROL.0 | MOD_ALT.0) == 0 {
        return None;
    }
    Some((mods, key?))
}

fn key_code(name: &str) -> Option<u32> {
    let named = match name {
        "Space" => VK_SPACE,
        "Left" => VK_LEFT,
        "Right" => VK_RIGHT,
        "Up" => VK_UP,
        "Down" => VK_DOWN,
        "Home" => VK_HOME,
        "End" => VK_END,
        "PageUp" => VK_PRIOR,
        "PageDown" => VK_NEXT,
        "Insert" => VK_INSERT,
        _ => VIRTUAL_KEY(0),
    };
    if named.0 != 0 {
        return Some(named.0 as u32);
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        // F12 is kept by Windows for debuggers.
        return (matches!(n, 1..=24) && n != 12).then(|| VK_F1.0 as u32 + n - 1);
    }
    if let Some(n) = name.strip_prefix("Num").and_then(|n| n.parse::<u32>().ok()) {
        return (n <= 9).then(|| VK_NUMPAD0.0 as u32 + n);
    }
    let mut c = name.chars();
    match (c.next(), c.next()) {
        (Some(k @ ('A'..='Z' | '0'..='9')), None) => Some(k as u32),
        _ => None,
    }
}

#[derive(Default)]
pub struct Hotkeys {
    /// What was asked for last.
    applied: Option<[String; 3]>,
    /// Settings whose keys another program already uses.
    pub failed: Vec<&'static str>,
    /// The settings window is waiting for a key press: the page must see it, not us.
    pub paused: bool,
}

impl Hotkeys {
    /// Brings the registered shortcuts in line with the settings (cheap when nothing changed).
    pub fn update(&mut self, hwnd: HWND, s: &Settings, allowed: bool) {
        let on = s.hotkeys && allowed && !self.paused;
        let want = [&s.hk_play, &s.hk_next, &s.hk_prev].map(|k| if on { k.as_str() } else { "" });
        if self.applied.as_ref().is_some_and(|a| a.iter().zip(want).all(|(a, b)| a == b)) {
            return;
        }
        self.release(hwnd);
        for (i, text) in want.iter().enumerate() {
            let Some((mods, vk)) = parse(text) else { continue };
            if unsafe { RegisterHotKey(Some(hwnd), i as i32 + 1, mods | MOD_NOREPEAT, vk) }.is_err() {
                self.failed.push(KEYS[i].0);
            }
        }
        self.applied = Some(want.map(String::from));
    }

    pub fn release(&mut self, hwnd: HWND) {
        if self.applied.take().is_some() {
            for i in 0..KEYS.len() {
                unsafe {
                    let _ = UnregisterHotKey(Some(hwnd), i as i32 + 1);
                }
            }
        }
        self.failed.clear();
    }
}

/// The command of a pressed shortcut.
pub fn command(id: usize) -> Option<Cmd> {
    KEYS.get(id.checked_sub(1)?).map(|k| k.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_shortcuts() {
        assert_eq!(parse("Ctrl+Alt+Right"), Some((MOD_CONTROL | MOD_ALT, VK_RIGHT.0 as u32)));
        assert_eq!(parse("Ctrl+Shift+N"), Some((MOD_CONTROL | MOD_SHIFT, 'N' as u32)));
        assert_eq!(parse("Alt+F5"), Some((MOD_ALT, VK_F5.0 as u32)));
        assert_eq!(parse("Ctrl+Num0"), Some((MOD_CONTROL, VK_NUMPAD0.0 as u32)));
        for bad in ["", "N", "Shift+N", "Ctrl", "Ctrl+Alt", "Ctrl+A+B", "Ctrl+F12", "Ctrl+Delete", "Ctrl+ı"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        let d = Settings::default();
        assert!([&d.hk_play, &d.hk_next, &d.hk_prev].iter().all(|k| parse(k).is_some()));
    }

    /// Registers, finds a taken combination, and gives everything back.
    #[test]
    fn registers_and_releases() {
        let mut s = Settings::default();
        (s.hk_play, s.hk_next, s.hk_prev) = ("Ctrl+Alt+Shift+F22".into(), "Ctrl+Alt+Shift+F23".into(), "Ctrl+Alt+Shift+F22".into());
        let mut h = Hotkeys::default();
        h.update(HWND::default(), &s, true);
        assert_eq!(h.failed, ["hk_prev"]);
        h.update(HWND::default(), &s, false);
        assert!(h.failed.is_empty());
        s.hk_prev = "Ctrl+Alt+Shift+F21".into();
        h.update(HWND::default(), &s, true);
        assert!(h.failed.is_empty());
        h.release(HWND::default());
    }
}

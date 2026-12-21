//! Keeps an eye on the running programs, on a thread of its own (reading the process list
//! takes a few ms: too long for the thread that draws).

use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Copy)]
pub struct Seen {
    /// A program that rules out game mode and the shortcuts.
    pub blocked: Option<&'static str>,
    /// A live wallpaper app: rules out the wallpaper zoom.
    pub wallpaper: Option<&'static str>,
}

/// Until the first look, everything counts as ruled out.
static SEEN: Mutex<Seen> = Mutex::new(Seen { blocked: Some(""), wallpaper: Some("") });

pub fn seen() -> Seen {
    *SEEN.lock().unwrap()
}

pub fn spawn() {
    std::thread::spawn(|| loop {
        let now = Seen { blocked: crate::game::blocked_by(), wallpaper: crate::wallzoom::blocked_by() };
        *SEEN.lock().unwrap() = now;
        std::thread::sleep(Duration::from_millis(2500));
    });
}

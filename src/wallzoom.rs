//! Wallpaper zoom: on loud beats the wallpaper jumps a little closer and eases back.
//!
//! Neither the real wallpaper nor the icons are touched. A copy of the user's own wallpaper
//! picture lies right on top of the real one, inside the wallpaper layer and behind the icons
//! (at rest the two look the same), and only the copy is scaled. The picture is painted once;
//! each jump is one DirectComposition animation that Windows plays at the screen's own refresh
//! rate, so it stays smooth however busy the lyrics are.
//!
//! With a live wallpaper app (Wallpaper Engine, Lively…) there is no still picture to copy,
//! and two programs would compete for the layer: then this stays off (`blocked_by`).

use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use windows::core::{w, IUnknown, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desktop::{self, debug_log};

/// Live wallpaper apps: what to show → how the names of their processes start (lowercase).
/// Any other program with a window inside the wallpaper layer counts too.
const LIVE_APPS: &[(&str, &[&str])] = &[
    // Not wallpaperservice32: that one also runs while Wallpaper Engine is closed.
    ("Wallpaper Engine", &["wallpaper32.exe", "wallpaper64.exe", "webwallpaper32.exe"]),
    ("Lively Wallpaper", &["lively.exe", "livelywpf.exe", "lively.ui.winui.exe"]),
    ("DeskScapes", &["deskscapes"]),
    ("MyLiveWallpapers", &["mylivewallpapers"]),
    ("RainWallpaper", &["rainwallpaper"]),
    ("Plastuer", &["plastuer"]),
];

/// The live wallpaper app in use, if any (reading the process list takes a few ms).
pub fn blocked_by() -> Option<&'static str> {
    crate::game::running(LIVE_APPS).or_else(|| desktop::live_wallpaper().then_some("a live wallpaper app"))
}

/// A painted picture; whoever drops it last frees it.
struct Picture(isize);

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.0 as *mut _));
        }
    }
}

/// The picture on its way from the painting thread; the inner None means it failed.
type Slot = Arc<Mutex<Option<Option<Picture>>>>;

#[derive(Default)]
pub struct WallZoom {
    comp: Option<Comp>,
    pending: Option<Slot>,
    /// What the copy was made from; a change means a new wallpaper.
    stamp: Option<SystemTime>,
    checked: Option<Instant>,
    /// The copy could not be made: wait for the next check.
    failed: bool,
    /// Last time the zoom was wanted (the copy is dropped a while after).
    wanted: Option<Instant>,
}

impl WallZoom {
    /// Every frame. `want`: the option is on and music plays.
    pub fn update(&mut self, want: bool) {
        if !want {
            // A short pause keeps the copy, but never on top of a live wallpaper.
            if (self.comp.is_some() || self.pending.is_some()) && self.wanted.is_none_or(|t| t.elapsed().as_secs() >= 5 || crate::watch::seen().wallpaper.is_some()) {
                self.close();
            }
            return;
        }
        self.wanted = Some(Instant::now());
        if self.checked.is_none_or(|t| t.elapsed().as_secs() >= 3) {
            self.checked = Some(Instant::now());
            self.failed = false;
            let stamp = desktop::wallpaper_stamp();
            if stamp != self.stamp {
                self.stamp = stamp;
                self.close();
            }
        }
        if crate::watch::seen().wallpaper.is_some() || self.failed {
            self.close();
            return;
        }
        if self.comp.as_ref().is_some_and(|c| !c.alive()) {
            // Explorer restarted.
            self.close();
        }
        match (&mut self.comp, &self.pending) {
            (Some(_), _) => {}
            (None, None) => self.pending = paint(),
            (None, Some(slot)) => {
                let got = slot.lock().unwrap().take();
                if let Some(pic) = got {
                    self.pending = None;
                    if let Some(pic) = pic {
                        let made = Comp::new(HBITMAP(pic.0 as *mut _));
                        if let Err(e) = &made {
                            debug_log(&format!("wallpaper copy failed: {e}"));
                        }
                        self.comp = made.ok();
                    }
                    if self.comp.is_none() {
                        // Try again later, not on every frame.
                        self.failed = true;
                    }
                }
            }
        }
    }

    /// Jumps closer by `amount` (0.05 = 5%) and eases back.
    pub fn kick(&mut self, amount: f32) {
        if let Some(c) = &mut self.comp {
            if let Err(e) = c.kick(amount) {
                debug_log(&format!("zoom failed: {e}"));
            }
        }
    }

    /// The wallpaper or the screens changed.
    pub fn invalidate(&mut self) {
        self.close();
    }

    /// Removes the copy: the real wallpaper is what shows again.
    pub fn close(&mut self) {
        self.comp = None;
        self.pending = None;
    }
}

/// Starts painting the copy on another thread (reading a big picture takes a while).
fn paint() -> Option<Slot> {
    let (_, size, origin) = desktop::layer_box()?;
    let slot = Slot::default();
    let theirs = slot.clone();
    std::thread::spawn(move || {
        let pic = desktop::wallpaper_bitmap(size, origin).map(|b| Picture(b.0 as isize));
        *theirs.lock().unwrap() = Some(pic);
    });
    Some(slot)
}

/// The copy on screen: a window in the wallpaper layer composed of one scaled view per screen.
struct Comp {
    host: HWND,
    parent: HWND,
    dev: IDCompositionDevice,
    _target: IDCompositionTarget,
    /// Per screen: the scaling of the picture around the middle of that screen.
    views: Vec<IDCompositionScaleTransform>,
    /// The last jump: when it began, from which zoom, and how far.
    last: Option<(Instant, f32, f32)>,
}

/// A jump takes this long to get closest (two frames), and this long to ease back (s).
const IN: f32 = 0.035;
const OUT: f32 = 0.42;

/// Zoom (0 = none) `t` seconds into a jump.
fn zoom_at(t: f32, from: f32, to: f32) -> f32 {
    if t < IN {
        from + (to - from) * t / IN
    } else {
        to * (1.0 - (t - IN) / OUT).max(0.0).powi(3)
    }
}

impl Comp {
    fn new(bmp: HBITMAP) -> windows::core::Result<Comp> {
        let Some((parent, size, origin)) = desktop::layer_box() else { return Err(windows::core::Error::from_hresult(E_FAIL)) };
        unsafe {
            let host = child_window(parent, size, WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE)?;
            let made = Self::compose(host, bmp, size, origin);
            match made {
                Ok((dev, target, views)) => Ok(Comp { host, parent, dev, _target: target, views, last: None }),
                Err(e) => {
                    let _ = DestroyWindow(host);
                    Err(e)
                }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    unsafe fn compose(
        host: HWND,
        bmp: HBITMAP,
        size: (i32, i32),
        origin: POINT,
    ) -> windows::core::Result<(IDCompositionDevice, IDCompositionTarget, Vec<IDCompositionScaleTransform>)> {
        unsafe {
            SetLayeredWindowAttributes(host, COLORREF(0), 255, LWA_ALPHA)?;
            // The picture lives in a window of its own that is never shown itself (cloaked):
            // the composition takes its surface.
            let pic = child_window(host, size, WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE)?;
            let on = BOOL(1);
            DwmSetWindowAttribute(pic, DWMWA_CLOAK, &on as *const _ as *const _, std::mem::size_of::<BOOL>() as u32)?;
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bmp.into());
            let drawn = UpdateLayeredWindow(
                pic,
                None,
                None,
                Some(&SIZE { cx: size.0, cy: size.1 }),
                Some(dc),
                Some(&POINT::default()),
                COLORREF(0),
                None,
                ULW_OPAQUE,
            );
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            drawn?;
            let _ = ShowWindow(pic, SW_SHOWNA);

            let dev: IDCompositionDevice = DCompositionCreateDevice(None::<&IDXGIDevice>)?;
            let target = dev.CreateTargetForHwnd(host, true)?;
            let root = dev.CreateVisual()?;
            let surface: IUnknown = dev.CreateSurfaceFromHwnd(pic)?;
            let mut views = Vec::new();
            for m in crate::overlay::monitors() {
                let r = m.full;
                let (l, t) = ((r.left - origin.x) as f32, (r.top - origin.y) as f32);
                let (rt, b) = ((r.right - origin.x) as f32, (r.bottom - origin.y) as f32);
                // The frame keeps the picture on its own screen; the picture scales inside it.
                let frame = dev.CreateVisual()?;
                frame.SetClip2(&D2D_RECT_F { left: l, top: t, right: rt, bottom: b })?;
                let view = dev.CreateVisual()?;
                view.SetContent(&surface)?;
                view.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
                frame.AddVisual(&view, true, None::<&IDCompositionVisual>)?;
                root.AddVisual(&frame, true, None::<&IDCompositionVisual>)?;
                let zoom = dev.CreateScaleTransform()?;
                zoom.SetCenterX2((l + rt) / 2.0)?;
                zoom.SetCenterY2((t + b) / 2.0)?;
                view.SetTransform(&zoom)?;
                views.push(zoom);
            }
            target.SetRoot(&root)?;
            dev.Commit()?;
            // In front of the wallpaper, behind the icons.
            SetWindowPos(host, Some(HWND_TOP), 0, 0, size.0, size.1, SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
            Ok((dev, target, views))
        }
    }

    fn alive(&self) -> bool {
        unsafe { IsWindow(Some(self.host)).as_bool() && IsWindow(Some(self.parent)).as_bool() }
    }

    fn kick(&mut self, amount: f32) -> windows::core::Result<()> {
        // Only ever closer than the picture's own size: no gap at the edges.
        let to = amount.clamp(0.0, 0.25);
        let from = self.last.map_or(0.0, |(t, from, to)| zoom_at(t.elapsed().as_secs_f32(), from, to));
        self.last = Some((Instant::now(), from, to));
        unsafe {
            let a = self.dev.CreateAnimation()?;
            a.AddCubic(0.0, 1.0 + from, (to - from) / IN, 0.0, 0.0)?;
            // to * (1 - t / OUT)^3, written out.
            a.AddCubic(IN as f64, 1.0 + to, -3.0 * to / OUT, 3.0 * to / (OUT * OUT), -to / (OUT * OUT * OUT))?;
            a.End((IN + OUT) as f64, 1.0)?;
            for v in &self.views {
                v.SetScaleX(&a)?;
                v.SetScaleY(&a)?;
            }
            self.dev.Commit()
        }
    }
}

impl Drop for Comp {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(Some(self.host)).as_bool() {
                let _ = ShowWindow(self.host, SW_HIDE);
                // Cut the link to Explorer, then destroy (the picture's window goes with it).
                let _ = SetParent(self.host, None);
                let _ = DestroyWindow(self.host);
            }
        }
    }
}

unsafe fn child_window(parent: HWND, (cx, cy): (i32, i32), ex: WINDOW_EX_STYLE) -> windows::core::Result<HWND> {
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                // Clicks always go to what is below (the icons are on top anyway).
                WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
                WM_ERASEBKGND => LRESULT(1),
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                _ => DefWindowProcW(h, msg, wp, lp),
            }
        }
    }
    static REGISTER: std::sync::Once = std::sync::Once::new();
    let class = w!("LyricsinwallWallZoom");
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?.into();
        REGISTER.call_once(|| {
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hinst, lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
        });
        CreateWindowExW(ex, class, w!(""), WS_CHILD | WS_CLIPSIBLINGS, 0, 0, cx, cy, Some(parent), None, Some(hinst), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Puts the copy into the real wallpaper layer for a moment (even over a live wallpaper) and
    /// writes what the layer looks like at rest and zoomed: `cargo test wall_zoom_shows -- --ignored`
    #[test]
    #[ignore]
    fn wall_zoom_shows() {
        use windows::Win32::UI::HiDpi::*;
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let dir = std::env::var("ZOOM_OUT").unwrap_or_else(|_| ".".into());
        let (parent, size, origin) = desktop::layer_box().expect("layer");
        println!("layer {size:?} blocked by {:?}", blocked_by());
        desktop::save_layer(parent, size, &format!("{dir}/before.bmp"));
        let bmp = desktop::wallpaper_bitmap(size, origin).expect("bitmap");
        let mut c = Comp::new(bmp).expect("composition");
        let pump = |ms: u64| {
            let t = Instant::now();
            while t.elapsed().as_millis() < ms as u128 {
                unsafe {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        pump(300);
        desktop::save_layer(parent, size, &format!("{dir}/rest.bmp"));
        // Caught on the way back: a jump, looked at every 40 ms.
        c.kick(0.2).unwrap();
        for i in 0..14 {
            pump(40);
            if i == 1 {
                desktop::save_layer(parent, size, &format!("{dir}/zoomed.bmp"));
            }
        }
        desktop::save_layer(parent, size, &format!("{dir}/back.bmp"));
        let t = Instant::now();
        for _ in 0..200 {
            c.kick(0.03).unwrap();
        }
        println!("per jump {:.3} ms", t.elapsed().as_secs_f64() * 5.0);
        drop(c);
        pump(200);
        desktop::save_layer(parent, size, &format!("{dir}/after.bmp"));
    }

    #[test]
    fn jump_is_smooth() {
        assert_eq!(zoom_at(0.0, 0.01, 0.05), 0.01);
        assert!((zoom_at(IN - 1e-4, 0.01, 0.05) - zoom_at(IN + 1e-4, 0.01, 0.05)).abs() < 1e-3);
        assert_eq!(zoom_at(IN + OUT + 1.0, 0.01, 0.05), 0.0);
    }
}

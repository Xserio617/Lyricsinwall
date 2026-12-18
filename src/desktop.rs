//! Desktop shake.
//!
//! - **Icons:** the icon window (SysListView32) is moved a few pixels and put straight
//!   back. Explorer is not affected; icon order and positions never change.
//! - **Wallpaper:** the windows of Explorer or of a live wallpaper app are **never
//!   moved** (moving Explorer's window makes it rearrange the icons, and Wallpaper Engine
//!   pins its own window in place). Instead, like live wallpaper apps do, we put a window of
//!   our own inside the wallpaper layer (WorkerW), behind the icons. When a shake starts, an
//!   image of the wallpaper is prepared
//!   (on a separate thread), enlarged slightly so no gap shows at the edges,
//!   and drawn shifted in this window for the length of the shake; afterwards the window is
//!   hidden and the image freed.
//!   - A static picture is not captured from the layer (the capture would include the icons):
//!     we draw the image file Windows reports ourselves, with the same fit per screen (fill, fit,
//!     stretch, center, tile, span).
//!   - A live wallpaper (Wallpaper Engine, Lively…) is captured from the layer as its current frame.
//!
//! On exit the window is detached from Explorer and destroyed; even after a crash it goes
//! away with the process. If the icon window was left shifted mid-shake, it is put back
//! on the next start.

use std::sync::{Arc, Mutex};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::*;

/// PrintWindow: include content drawn with DirectX (live wallpapers).
const PW_RENDERFULLCONTENT: PRINT_WINDOW_FLAGS = PRINT_WINDOW_FLAGS(2);

/// What our wallpaper window draws: (image, shift x, shift y, margin).
/// The window is only painted on the main thread; the image handle and the shift live here.
static PAINT: Mutex<(isize, i32, i32, i32)> = Mutex::new((0, 0, 0, 0));

pub struct Shaker {
    /// Icons (SysListView32).
    icons: HWND,
    cur_icons: (i32, i32),
    /// Real icons hidden: the icons inside the live wallpaper image shake in their place.
    icons_hidden: bool,
    /// When the real icons were last shown again.
    icons_shown: Option<std::time::Instant>,
    wall: WallLayer,
}

/// Hand-off of the image captured in the background. If the shake ends before the capture,
/// `cancelled` is set and the capturing thread frees the image itself; otherwise the stopping
/// side frees it. Both happen under the same lock, so the image is never lost or freed twice.
#[derive(Default)]
struct Capture {
    done: bool,
    cancelled: bool,
    bmp: isize,
}

fn delete_bitmap(bmp: isize) {
    if bmp != 0 {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bmp as *mut _));
        }
    }
}

#[derive(Default)]
struct WallLayer {
    /// Our window (inside the wallpaper layer); invalid until created.
    hwnd: HWND,
    /// The wallpaper layer it lives in (WorkerW).
    parent: HWND,
    /// Size of the layer (physical pixels).
    size: (i32, i32),
    /// Image being captured.
    pending: Option<Arc<Mutex<Capture>>>,
    /// Image on show (0 = none).
    bmp: isize,
    cur: (i32, i32),
    /// The image contains the icons too (live wallpaper): they must move with the wallpaper.
    with_icons: bool,
}

impl Shaker {
    pub fn new() -> Self {
        let mut s = Shaker { icons: HWND::default(), cur_icons: (0, 0), icons_hidden: false, icons_shown: None, wall: WallLayer::default() };
        s.icons = icon_window();
        // If the previous run quit mid-shake, the icons may have been left hidden.
        if !s.icons.is_invalid() && unsafe { !IsWindowVisible(s.icons).as_bool() } {
            unsafe {
                let _ = ShowWindowAsync(s.icons, SW_SHOWNA);
            }
        }
        debug_log(&format!("icons {:?} wallpaper layer {:?}", s.icons.0, wallpaper_layer().0));
        // Put back anything a previous run (or the WorkerW an old version moved) left shifted.
        for h in [s.icons, explorer_worker_w()] {
            if !h.is_invalid() && offset_of(h) != (0, 0) {
                move_to(h, (0, 0));
            }
        }
        s
    }

    /// Shifts the wallpaper and the icons by the given amounts ((0, 0) = in place).
    pub fn shake(&mut self, wall: (i32, i32), icons: (i32, i32)) {
        if self.icons.is_invalid() || unsafe { !IsWindow(Some(self.icons)).as_bool() } {
            // Explorer may have restarted.
            self.icons = icon_window();
        }
        // Shake ending: bring the real icons back first, then remove the image (so no gap shows).
        if wall == (0, 0) && self.icons_hidden {
            self.show_icons(true);
        }
        // A live wallpaper image is taken with the icons in it, and the real icons are hidden for
        // the shake. Showing them again happens asynchronously in Explorer: if the next shake took
        // its image before they were back on screen, the image would have no icons and the icons
        // would vanish. So a new shake waits until the icons are really back.
        if wall != (0, 0) && self.wall.bmp == 0 && self.wall.pending.is_none() && !self.icons_ready() && self.wall.is_live() {
            return;
        }
        self.wall.shake(wall);
        // The live wallpaper image contains the icons too. When the real icons move separately the
        // two layers do not update in step and the icons show twice. So for the length of the
        // shake the real icons are hidden and the ones in the image shake with the wallpaper.
        if self.wall.with_icons && self.wall.bmp != 0 {
            if !self.icons_hidden {
                self.show_icons(false);
            }
            return;
        }
        if self.icons_hidden {
            self.show_icons(true);
        }
        if icons != self.cur_icons {
            if !self.icons.is_invalid() {
                move_to(self.icons, icons);
            }
            self.cur_icons = icons;
        }
    }

    /// The real icons are on screen, in place, and have been for a moment.
    fn icons_ready(&self) -> bool {
        if self.icons.is_invalid() {
            return true;
        }
        !self.icons_hidden
            && self.cur_icons == (0, 0)
            && unsafe { IsWindowVisible(self.icons).as_bool() }
            && self.icons_shown.is_none_or(|t| t.elapsed().as_millis() >= 250)
    }

    fn show_icons(&mut self, show: bool) {
        if !self.icons.is_invalid() {
            if self.cur_icons != (0, 0) {
                move_to(self.icons, (0, 0));
                self.cur_icons = (0, 0);
            }
            unsafe {
                let _ = ShowWindowAsync(self.icons, if show { SW_SHOWNA } else { SW_HIDE });
            }
        }
        self.icons_hidden = !show;
        if show {
            self.icons_shown = Some(std::time::Instant::now());
        }
    }

    pub fn active(&self) -> bool {
        self.cur_icons != (0, 0) || self.wall.bmp != 0 || self.wall.pending.is_some()
    }

    /// Explorer restarted: the old layer is gone, a new one is set up on the next shake.
    pub fn explorer_restarted(&mut self) {
        self.wall.close();
        self.icons = icon_window();
        self.cur_icons = (0, 0);
        self.icons_hidden = false;
    }

    /// Puts everything back and detaches and destroys the wallpaper window.
    pub fn close(&mut self) {
        self.shake((0, 0), (0, 0));
        if self.icons_hidden {
            self.show_icons(true);
        }
        self.wall.close();
    }
}

impl Drop for Shaker {
    fn drop(&mut self) {
        self.close();
    }
}

impl WallLayer {
    /// The wallpaper is a live wallpaper app.
    fn is_live(&self) -> bool {
        let parent = wallpaper_layer();
        !parent.is_invalid() && !live_wallpaper_in(parent).is_invalid()
    }

    fn shake(&mut self, off: (i32, i32)) {
        if off == (0, 0) {
            if self.bmp != 0 || self.pending.is_some() {
                self.stop();
            }
            return;
        }
        // Shake starting: first the wallpaper image.
        if self.bmp == 0 && self.pending.is_none() {
            self.start();
        }
        if let Some(slot) = &self.pending {
            let got = {
                let mut c = slot.lock().unwrap();
                if c.done { Some(std::mem::take(&mut c.bmp)) } else { None }
            };
            match got {
                Some(bmp) => {
                    self.pending = None;
                    if bmp == 0 {
                        return;
                    }
                    self.bmp = bmp;
                    self.cur = (i32::MIN, 0);
                    unsafe {
                        // Topmost inside the layer (in front of a live wallpaper), behind the icons.
                        let _ = SetWindowPos(
                            self.hwnd,
                            Some(HWND_TOP),
                            0,
                            0,
                            self.size.0,
                            self.size.1,
                            SWP_NOACTIVATE | SWP_SHOWWINDOW,
                        );
                    }
                }
                None => return,
            }
        }
        // Stay within the margin (beyond it a gap would show at the edge).
        let lim = margin(self.size) - 1;
        let off = (off.0.clamp(-lim, lim), off.1.clamp(-lim, lim));
        if self.bmp != 0 && off != self.cur {
            self.cur = off;
            *PAINT.lock().unwrap() = (self.bmp, off.0, off.1, margin(self.size));
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
                let _ = UpdateWindow(self.hwnd);
            }
        }
    }

    /// Prepare the window (create it if needed) and start capturing the image in the background.
    fn start(&mut self) {
        let parent = wallpaper_layer();
        if parent.is_invalid() {
            return;
        }
        if parent != self.parent || self.hwnd.is_invalid() || unsafe { !IsWindow(Some(self.hwnd)).as_bool() } {
            self.close();
            match create_layer_window(parent) {
                Ok(h) => (self.hwnd, self.parent) = (h, parent),
                Err(_) => return,
            }
        }
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(parent, &mut r);
        }
        self.size = (r.right - r.left, r.bottom - r.top);
        if self.size.0 <= 0 || self.size.1 <= 0 {
            return;
        }
        let slot = Arc::new(Mutex::new(Capture::default()));
        let theirs = slot.clone();
        // A live wallpaper (DirectX) cannot be captured from its own window (it comes out black);
        // the whole layer is captured instead, and that image contains the icons. So during the
        // shake the real icons are hidden (see `Shaker::shake`), or they would show twice.
        let live = !live_wallpaper_in(parent).is_invalid();
        self.with_icons = live;
        let mut origin = POINT::default();
        unsafe {
            let _ = ClientToScreen(parent, &mut origin);
        }
        let (src, size) = (parent.0 as isize, self.size);
        std::thread::spawn(move || {
            let bmp = capture(HWND(src as *mut _), size, live, origin);
            debug_log(&format!("wallpaper image {size:?} -> {bmp:#x}"));
            let mut c = theirs.lock().unwrap();
            if c.cancelled {
                // The shake ended meanwhile: nobody will take it.
                delete_bitmap(bmp);
            } else {
                (c.done, c.bmp) = (true, bmp);
            }
        });
        self.pending = Some(slot);
    }

    /// Shake over: hide the window, free the image.
    fn stop(&mut self) {
        if let Some(slot) = self.pending.take() {
            let mut c = slot.lock().unwrap();
            c.cancelled = true;
            // Ready but never taken: free it here. If the capture is still running, the thread frees it.
            delete_bitmap(std::mem::take(&mut c.bmp));
        }
        if self.bmp != 0 {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            *PAINT.lock().unwrap() = (0, 0, 0, 0);
            delete_bitmap(self.bmp);
            self.bmp = 0;
        }
    }

    fn close(&mut self) {
        self.stop();
        if !self.hwnd.is_invalid() {
            unsafe {
                if IsWindow(Some(self.hwnd)).as_bool() {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    // Cut the link to Explorer, then destroy.
                    let _ = SetParent(self.hwnd, None);
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
        self.hwnd = HWND::default();
        self.parent = HWND::default();
    }
}

/// Margin: the shake moves at most this far; the image is enlarged by this much on each side.
fn margin(size: (i32, i32)) -> i32 {
    // Kept small: the image grows by this much when a shake starts (~1% at 2560 wide).
    (size.0.max(size.1) / 90).clamp(12, 40)
}

/// Draws the static wallpaper into `dc` with the Windows fit (in layer coordinates).
unsafe fn draw_static_wallpaper(dc: HDC, (w, h): (i32, i32), origin: POINT) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let dw: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
        // Background color (where the picture does not cover).
        let bg = dw.GetBackgroundColor().unwrap_or(COLORREF(0));
        let brush = CreateSolidBrush(bg);
        FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, brush);
        let _ = DeleteObject(brush.into());
        let pos = dw.GetPosition().unwrap_or(DWPOS_FILL);
        SetStretchBltMode(dc, HALFTONE);
        let _ = SetBrushOrgEx(dc, 0, 0, None);
        let to_local = |r: RECT| RECT { left: r.left - origin.x, top: r.top - origin.y, right: r.right - origin.x, bottom: r.bottom - origin.y };
        let take = |p: windows::core::PWSTR| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        };
        let n = dw.GetMonitorDevicePathCount()?;
        let mut monitors = Vec::new();
        for i in 0..n {
            let id = take(dw.GetMonitorDevicePathAt(i)?);
            let idw = windows::core::HSTRING::from(id.as_str());
            let Ok(rect) = dw.GetMonitorRECT(&idw) else { continue };
            let path = dw.GetWallpaper(&idw).map(take).unwrap_or_default();
            monitors.push((to_local(rect), path));
        }
        // Span: one picture across all screens.
        if pos == DWPOS_SPAN {
            if let Some(path) = monitors.iter().map(|m| m.1.clone()).find(|p| !p.is_empty()) {
                let all = monitors.iter().fold(None::<RECT>, |a, (r, _)| {
                    Some(match a {
                        None => *r,
                        Some(a) => RECT { left: a.left.min(r.left), top: a.top.min(r.top), right: a.right.max(r.right), bottom: a.bottom.max(r.bottom) },
                    })
                });
                monitors = all.map(|r| vec![(r, path)]).unwrap_or_default();
            }
        }
        let mut last: Option<(String, Image)> = None;
        for (r, path) in monitors {
            if path.is_empty() {
                continue;
            }
            if last.as_ref().is_none_or(|(p, _)| *p != path) {
                let Ok(img) = Image::load(&path) else { continue };
                last = Some((path.clone(), img));
            }
            let img = &last.as_ref().unwrap().1;
            img.draw(dc, r, pos);
        }
        Ok(())
    }
}

/// A picture read from a file (as a GDI bitmap).
struct Image {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
}

impl Image {
    unsafe fn load(path: &str) -> windows::core::Result<Image> {
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let dec = wic.CreateDecoderFromFilename(&windows::core::HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
            let frame = dec.GetFrame(0)?;
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(&frame, &GUID_WICPixelFormat32bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let (mut w, mut h) = (0u32, 0u32);
            conv.GetSize(&mut w, &mut h)?;
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let len = (w * h * 4) as usize;
            if let Err(e) = conv.CopyPixels(std::ptr::null(), w * 4, std::slice::from_raw_parts_mut(bits as *mut u8, len)) {
                let _ = DeleteObject(bmp.into());
                return Err(e);
            }
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bmp.into());
            Ok(Image { dc, bmp, old, w: w as i32, h: h as i32 })
        }
    }

    /// Draws into a screen rectangle with the Windows fit.
    unsafe fn draw(&self, dc: HDC, r: RECT, pos: DESKTOP_WALLPAPER_POSITION) {
        unsafe {
            let (mw, mh) = (r.right - r.left, r.bottom - r.top);
            let (iw, ih) = (self.w as f32, self.h as f32);
            let saved = SaveDC(dc);
            let _ = IntersectClipRect(dc, r.left, r.top, r.right, r.bottom);
            let blit = |x: i32, y: i32, w: i32, h: i32| {
                let _ = StretchBlt(dc, x, y, w, h, Some(self.dc), 0, 0, self.w, self.h, SRCCOPY);
            };
            match pos {
                DWPOS_STRETCH => blit(r.left, r.top, mw, mh),
                DWPOS_CENTER => blit(r.left + (mw - self.w) / 2, r.top + (mh - self.h) / 2, self.w, self.h),
                DWPOS_TILE => {
                    let mut y = r.top;
                    while y < r.bottom {
                        let mut x = r.left;
                        while x < r.right {
                            let _ = BitBlt(dc, x, y, self.w, self.h, Some(self.dc), 0, 0, SRCCOPY);
                            x += self.w.max(1);
                        }
                        y += self.h.max(1);
                    }
                }
                _ => {
                    // Fill (and span): grow until it covers, crop the rest. Fit: grow until it fits.
                    let s = if pos == DWPOS_FIT { (mw as f32 / iw).min(mh as f32 / ih) } else { (mw as f32 / iw).max(mh as f32 / ih) };
                    let (dw, dh) = ((iw * s).round() as i32, (ih * s).round() as i32);
                    blit(r.left + (mw - dw) / 2, r.top + (mh - dh) / 2, dw, dh);
                }
            }
            let _ = RestoreDC(dc, saved);
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bmp.into());
        }
    }
}

/// Window of another program (a live wallpaper) inside the wallpaper layer.
fn live_wallpaper_in(worker: HWND) -> HWND {
    unsafe {
        let mut explorer = 0u32;
        GetWindowThreadProcessId(worker, Some(&mut explorer));
        let me = std::process::id();
        let mut c = GetWindow(worker, GW_CHILD).ok();
        while let Some(h) = c {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid != explorer && pid != me {
                return h;
            }
            c = GetWindow(h, GW_HWNDNEXT).ok();
        }
        HWND::default()
    }
}

/// Image of the wallpaper layer, enlarged by `margin` on each side.
/// `origin`: screen position of the layer's top-left corner.
fn capture(src: HWND, (w, h): (i32, i32), live: bool, origin: POINT) -> isize {
    let m = margin((w, h));
    unsafe {
        let screen = GetDC(None);
        let a = CreateCompatibleDC(Some(screen));
        let ba = CreateCompatibleBitmap(screen, w, h);
        let old_a = SelectObject(a, ba.into());
        let ok = if live {
            PrintWindow(src, a, PW_RENDERFULLCONTENT).as_bool()
        } else {
            draw_static_wallpaper(a, (w, h), origin).is_ok()
        };
        let mut out = 0isize;
        if ok {
            // The whole image is enlarged by `m` on each side: no gap opens at the edges during a
            // shake, and there is no seam or mirroring. (With a live wallpaper the icons in the image
            // grow too; the real icons are hidden meanwhile, so they need not line up.)
            let b = CreateCompatibleDC(Some(screen));
            let bb = CreateCompatibleBitmap(screen, w + 2 * m, h + 2 * m);
            let old_b = SelectObject(b, bb.into());
            SetStretchBltMode(b, HALFTONE);
            let _ = SetBrushOrgEx(b, 0, 0, None);
            let _ = StretchBlt(b, 0, 0, w + 2 * m, h + 2 * m, Some(a), 0, 0, w, h, SRCCOPY);
            SelectObject(b, old_b);
            let _ = DeleteDC(b);
            out = bb.0 as isize;
        }
        SelectObject(a, old_a);
        let _ = DeleteObject(ba.into());
        let _ = DeleteDC(a);
        ReleaseDC(None, screen);
        out
    }
}

/// A small copy of what the wallpaper looks like (for glass panels and automatic colors).
pub struct WallSample {
    /// Screen position of the top-left pixel and the size of the covered area (screen pixels).
    pub x: i32,
    pub y: i32,
    pub sw: i32,
    pub sh: i32,
    /// Size of the copy; one pixel covers `sw / w` screen pixels.
    pub w: i32,
    pub h: i32,
    /// BGRX, top-down.
    pub px: Vec<u8>,
}

/// One pixel of the copy stands for this many screen pixels on each axis.
const SAMPLE_STEP: i32 = 4;

/// Takes a small copy of the wallpaper layer (with a live wallpaper, its current frame;
/// with a picture, the picture). Blocks for ~50 ms: call it on a separate thread.
pub fn sample_wallpaper() -> Option<WallSample> {
    let parent = wallpaper_layer();
    if parent.is_invalid() {
        return None;
    }
    let mut r = RECT::default();
    let mut origin = POINT::default();
    unsafe {
        let _ = GetClientRect(parent, &mut r);
        let _ = ClientToScreen(parent, &mut origin);
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return None;
    }
    let live = !live_wallpaper_in(parent).is_invalid();
    let (tw, th) = ((w / SAMPLE_STEP).max(1), (h / SAMPLE_STEP).max(1));
    unsafe {
        let screen = GetDC(None);
        let a = CreateCompatibleDC(Some(screen));
        let ba = CreateCompatibleBitmap(screen, w, h);
        let old_a = SelectObject(a, ba.into());
        let ok = if live {
            PrintWindow(parent, a, PW_RENDERFULLCONTENT).as_bool()
        } else {
            draw_static_wallpaper(a, (w, h), origin).is_ok()
        };
        let mut out = None;
        if ok {
            let b = CreateCompatibleDC(Some(screen));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: tw,
                    biHeight: -th,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(dib) = CreateDIBSection(Some(b), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                let old_b = SelectObject(b, dib.into());
                SetStretchBltMode(b, HALFTONE);
                let _ = SetBrushOrgEx(b, 0, 0, None);
                let _ = StretchBlt(b, 0, 0, tw, th, Some(a), 0, 0, w, h, SRCCOPY);
                let _ = GdiFlush();
                let px = std::slice::from_raw_parts(bits as *const u8, (tw * th * 4) as usize).to_vec();
                SelectObject(b, old_b);
                let _ = DeleteObject(dib.into());
                out = Some(WallSample { x: origin.x, y: origin.y, sw: w, sh: h, w: tw, h: th, px });
            }
            let _ = DeleteDC(b);
        }
        SelectObject(a, old_a);
        let _ = DeleteObject(ba.into());
        let _ = DeleteDC(a);
        ReleaseDC(None, screen);
        out
    }
}

/// Keeps a wallpaper copy fresh while something needs it: a picture is taken again now and
/// then (and when the wallpaper changes), a live wallpaper more often. Taken on a separate
/// thread, since the capture needs this thread to keep handling messages.
#[derive(Default)]
pub struct WallSampler {
    slot: Arc<Mutex<Option<Arc<WallSample>>>>,
    busy: Arc<std::sync::atomic::AtomicBool>,
    taken: Option<std::time::Instant>,
    live: bool,
}

impl WallSampler {
    /// The latest copy; starts a new capture when it is due. `want = false` frees it.
    pub fn poll(&mut self, want: bool, can_capture: bool) -> Option<Arc<WallSample>> {
        use std::sync::atomic::Ordering;
        if !want {
            self.slot.lock().unwrap().take();
            self.taken = None;
            return None;
        }
        let every = if self.live { 3.0 } else { 30.0 };
        let due = self.taken.is_none_or(|t| t.elapsed().as_secs_f32() > every);
        if due && can_capture && !self.busy.swap(true, Ordering::AcqRel) {
            self.taken = Some(std::time::Instant::now());
            self.live = !live_wallpaper_in(wallpaper_layer()).is_invalid();
            let (slot, busy) = (self.slot.clone(), self.busy.clone());
            std::thread::spawn(move || {
                if let Some(s) = sample_wallpaper() {
                    *slot.lock().unwrap() = Some(Arc::new(s));
                }
                busy.store(false, Ordering::Release);
            });
        }
        self.slot.lock().unwrap().clone()
    }

    /// Wallpaper or screens changed: take a new copy on the next poll.
    pub fn invalidate(&mut self) {
        self.taken = None;
    }
}

fn create_layer_window(parent: HWND) -> windows::core::Result<HWND> {
    unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                // Clicks always go to what is below (the icons are on top anyway).
                WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
                WM_ERASEBKGND => LRESULT(1),
                WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(h, &mut ps);
                    let (bmp, dx, dy, m) = *PAINT.lock().unwrap();
                    if bmp != 0 {
                        let mut r = RECT::default();
                        let _ = GetClientRect(h, &mut r);
                        let mem = CreateCompatibleDC(Some(dc));
                        let old = SelectObject(mem, HGDIOBJ(bmp as *mut _));
                        let _ = BitBlt(dc, 0, 0, r.right, r.bottom, Some(mem), m - dx, m - dy, SRCCOPY);
                        SelectObject(mem, old);
                        let _ = DeleteDC(mem);
                    }
                    let _ = EndPaint(h, &ps);
                    LRESULT(0)
                }
                _ => DefWindowProcW(h, msg, wp, lp),
            }
        }
    }
    static REGISTER: std::sync::Once = std::sync::Once::new();
    let class = w!("LyricsinwallWallShake");
    unsafe {
        let hinst: HINSTANCE = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?.into();
        REGISTER.call_once(|| {
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: hinst, lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
        });
        // Starts hidden; only visible during a shake. Must be layered: the desktop is composed with
        // DirectComposition and a plain child window's drawing never reaches the screen, while a
        // layered window gets a surface of its own.
        let h = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            class,
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            1,
            1,
            Some(parent),
            None,
            Some(hinst),
            None,
        )?;
        let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
        Ok(h)
    }
}

fn progman() -> HWND {
    unsafe { FindWindowW(w!("Progman"), None).unwrap_or_default() }
}

/// The wallpaper window inside Progman (Windows 11 24H2+); missing in the older layout.
fn explorer_worker_w() -> HWND {
    unsafe { FindWindowExW(Some(progman()), None, w!("WorkerW"), None).unwrap_or_default() }
}

/// The layer behind the icons where the wallpaper is drawn.
fn wallpaper_layer() -> HWND {
    let w = explorer_worker_w();
    if !w.is_invalid() {
        return w;
    }
    // No layer yet (e.g. no live wallpaper app was ever started): sending 0x052C to Progman
    // makes Explorer move the wallpaper to a separate WorkerW behind the icons. Live wallpaper
    // apps do the same; nothing visible changes.
    unsafe {
        let prog = progman();
        if prog.is_invalid() {
            return HWND::default();
        }
        let _ = SendMessageTimeoutW(prog, 0x052C, WPARAM(0), LPARAM(0), SMTO_NORMAL, 1000, None);
        // Windows 11 24H2+: it is created inside Progman.
        let w = explorer_worker_w();
        if !w.is_invalid() {
            return w;
        }
        // Older layout: the WorkerW after the top-level WorkerW that holds the icons.
        let mut after = None;
        while let Ok(h) = FindWindowExW(None, after, w!("WorkerW"), None) {
            if FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None).is_ok() {
                return FindWindowExW(None, Some(h), w!("WorkerW"), None).unwrap_or_default();
            }
            after = Some(h);
        }
        HWND::default()
    }
}

fn icon_window() -> HWND {
    unsafe {
        let prog = progman();
        let mut view = FindWindowExW(Some(prog), None, w!("SHELLDLL_DefView"), None).unwrap_or_default();
        if view.is_invalid() {
            // Older layout: the icons live in a top-level WorkerW.
            let mut after = None;
            while let Ok(h) = FindWindowExW(None, after, w!("WorkerW"), None) {
                if let Ok(v) = FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None) {
                    view = v;
                    break;
                }
                after = Some(h);
            }
        }
        if view.is_invalid() {
            return HWND::default();
        }
        FindWindowExW(Some(view), None, w!("SysListView32"), None).unwrap_or_default()
    }
}

fn move_to(h: HWND, (x, y): (i32, i32)) {
    unsafe {
        // Asynchronous: never wait if Explorer is busy.
        let _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
    }
}

/// For development: if the SLO_DESK_LOG environment variable is a file path, log there.
pub fn debug_log(line: &str) {
    use std::io::Write;
    use std::sync::OnceLock;
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    if let Some(p) = PATH.get_or_init(|| std::env::var("SLO_DESK_LOG").ok()) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() % 100_000);
            let _ = writeln!(f, "{t:>6} {line}");
        }
    }
}

/// Offset of a window relative to its parent.
fn offset_of(h: HWND) -> (i32, i32) {
    unsafe {
        let (mut r, mut p) = (RECT::default(), RECT::default());
        let Ok(parent) = GetParent(h) else { return (0, 0) };
        if GetWindowRect(h, &mut r).is_err() || GetWindowRect(parent, &mut p).is_err() {
            return (0, 0);
        }
        (r.left - p.left, r.top - p.top)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which step leaves GDI objects behind (for development).
    #[test]
    #[ignore]
    fn capture_leak_probe() {
        unsafe {
            use windows::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS};
            use windows::Win32::UI::HiDpi::*;
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let gdi = || GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
            let layer = wallpaper_layer();
            let mut r = RECT::default();
            let _ = GetClientRect(layer, &mut r);
            let size = (r.right, r.bottom);
            for live in [true, false] {
                let b = capture(layer, size, live, POINT::default());
                delete_bitmap(b);
                let g0 = gdi();
                for _ in 0..5 {
                    delete_bitmap(capture(layer, size, live, POINT::default()));
                }
                eprintln!("capture(live={live}) x5: {} -> {}", g0, gdi());
            }
            let g0 = gdi();
            for _ in 0..5 {
                let (l, sz) = (layer.0 as isize, size);
                std::thread::spawn(move || delete_bitmap(capture(HWND(l as *mut _), sz, true, POINT::default()))).join().unwrap();
            }
            eprintln!("capture on a thread x5: {} -> {}", g0, gdi());
            let g0 = gdi();
            for _ in 0..5 {
                std::thread::spawn(|| {
                    let dc = GetDC(None);
                    ReleaseDC(None, dc);
                })
                .join()
                .unwrap();
            }
            eprintln!("GetDC on a thread x5: {} -> {}", g0, gdi());
            let g0 = gdi();
            for _ in 0..5 {
                let h = create_layer_window(layer).unwrap();
                let _ = SetParent(h, None);
                let _ = DestroyWindow(h);
            }
            eprintln!("create/destroy window x5: {} -> {}", g0, gdi());
            // PrintWindow alone.
            let screen = GetDC(None);
            let g0 = gdi();
            for _ in 0..5 {
                let a = CreateCompatibleDC(Some(screen));
                let ba = CreateCompatibleBitmap(screen, size.0, size.1);
                let old = SelectObject(a, ba.into());
                let _ = PrintWindow(layer, a, PW_RENDERFULLCONTENT);
                SelectObject(a, old);
                let _ = DeleteObject(ba.into());
                let _ = DeleteDC(a);
            }
            eprintln!("PrintWindow x5: {} -> {}", g0, gdi());
            ReleaseDC(None, screen);
        }
    }

    /// Short and long shakes (including ones that end before the capture) must not leak GDI objects.
    #[test]
    #[ignore]
    fn shakes_do_not_leak() {
        unsafe {
            use windows::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS};
            use windows::Win32::UI::HiDpi::*;
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let gdi = || GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS);
            // Messages are pumped as in the app (the capture also makes our window paint).
            let pump = |ms: u64| {
                let t = std::time::Instant::now();
                while t.elapsed().as_millis() < ms as u128 {
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            };
            let mut s = Shaker::new();
            s.shake((3, 3), (0, 0));
            pump((400));
            s.shake((0, 0), (0, 0));
            pump((300));
            let before = gdi();
            for k in 0..24u64 {
                let hold = [0u64, 5, 20, 40, 80, 150, 300, 500][(k % 8) as usize];
                let t = std::time::Instant::now();
                while t.elapsed().as_millis() as u64 <= hold {
                    s.shake((4, -4), (0, 0));
                    pump((5));
                }
                let mid = gdi();
                s.shake((0, 0), (0, 0));
                pump((60));
                eprintln!("hold {hold:>3} ms: during shake {mid}, after {}", gdi());
            }
            // Let running captures finish.
            pump((1500));
            let after = gdi();
            eprintln!("GDI before {before} after {after}");
            assert!(after <= before + 1, "GDI leak: {before} -> {after}");
        }
    }

    /// Shows the wallpaper layer shifted for 4 s (to check with a screenshot).
    #[test]
    #[ignore]
    fn wall_layer_shows() {
        unsafe {
            use windows::Win32::UI::HiDpi::*;
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let mut s = Shaker::new();
        let t = std::time::Instant::now();
        while t.elapsed().as_secs_f32() < 4.0 {
            s.shake((40, 40), (0, 0));
            unsafe {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        eprintln!("bmp {:#x} hwnd {:?}", s.wall.bmp, s.wall.hwnd.0);
    }

    /// Shakes the real icon window for half a second, then checks it was put back.
    #[test]
    #[ignore]
    fn shakes_and_restores() {
        let mut s = Shaker::new();
        assert!(!s.icons.is_invalid(), "desktop windows not found");
        for k in 0..15 {
            let d = if k % 2 == 0 { 6 } else { -6 };
            s.shake((0, 0), (-d, d));
            std::thread::sleep(std::time::Duration::from_millis(35));
        }
        s.shake((0, 0), (7, 3));
        std::thread::sleep(std::time::Duration::from_millis(80));
        assert_eq!(offset_of(s.icons), (7, 3));
        drop(s);
        std::thread::sleep(std::time::Duration::from_millis(150));
        let s = Shaker::new();
        assert_eq!(offset_of(s.icons), (0, 0));
    }
}

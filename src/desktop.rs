//! The desktop: the wallpaper layer behind the icons, the user's wallpaper picture, and a
//! small copy of what the wallpaper looks like (for glass and automatic colors).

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

/// Older versions shook the icons. If one quit in the middle of it, they may still be shifted
/// or hidden: put them back.
pub fn restore_icons() {
    let icons = icon_window();
    if !icons.is_invalid() && unsafe { !IsWindowVisible(icons).as_bool() } {
        unsafe {
            let _ = ShowWindowAsync(icons, SW_SHOWNA);
        }
    }
    for h in [icons, explorer_worker_w()] {
        if !h.is_invalid() && offset_of(h) != (0, 0) {
            move_to(h, (0, 0));
        }
    }
}

/// The wallpaper layer: its window, size and the screen position of its corner.
pub fn layer_box() -> Option<(HWND, (i32, i32), POINT)> {
    let h = wallpaper_layer();
    if h.is_invalid() {
        return None;
    }
    let (mut r, mut origin) = (RECT::default(), POINT::default());
    unsafe {
        let _ = GetClientRect(h, &mut r);
        let _ = ClientToScreen(h, &mut origin);
    }
    let size = (r.right - r.left, r.bottom - r.top);
    (size.0 > 0 && size.1 > 0).then_some((h, size, origin))
}

/// Whether another program draws the wallpaper.
pub fn live_wallpaper() -> bool {
    let h = explorer_worker_w();
    !h.is_invalid() && !live_wallpaper_in(h).is_invalid()
}

/// Changes whenever Windows shows another picture (also in a slideshow).
pub fn wallpaper_stamp() -> Option<std::time::SystemTime> {
    let dir = std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("Microsoft\\Windows\\Themes");
    let list = std::fs::read_dir(dir).ok()?;
    list.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("Transcoded"))
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .max()
}

/// The user's wallpaper picture the way Windows shows it, as a bitmap of the whole layer.
pub fn wallpaper_bitmap((w, h): (i32, i32), origin: POINT) -> Option<HBITMAP> {
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bmp.into());
        let ok = draw_static_wallpaper(dc, (w, h), origin).is_ok();
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        if ok {
            return Some(bmp);
        }
        let _ = DeleteObject(bmp.into());
        None
    }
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

    /// Whether there is a copy to use (a game hides the wallpaper: no need for a new one).
    pub fn has_copy(&self) -> bool {
        self.slot.lock().unwrap().is_some()
    }

    /// Wallpaper or screens changed: take a new copy on the next poll.
    pub fn invalidate(&mut self) {
        self.taken = None;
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

/// For tests: what the layer looks like right now, written as a 32-bit BMP.
#[cfg(test)]
pub fn save_layer(h: HWND, (cw, ch): (i32, i32), path: &str) {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let hdr = BITMAPINFOHEADER { biSize: 40, biWidth: cw, biHeight: -ch, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let dib = CreateDIBSection(None, &BITMAPINFO { bmiHeader: hdr, ..Default::default() }, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let old = SelectObject(dc, dib.into());
        let _ = PrintWindow(h, dc, PW_RENDERFULLCONTENT);
        let _ = GdiFlush();
        let len = (cw * ch * 4) as usize;
        let mut out = b"BM".to_vec();
        out.extend((54 + len as u32).to_le_bytes());
        out.extend([0; 4]);
        out.extend(54u32.to_le_bytes());
        out.extend(std::slice::from_raw_parts(&hdr as *const _ as *const u8, 40));
        out.extend(std::slice::from_raw_parts(bits as *const u8, len));
        let _ = std::fs::write(path, out);
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(dib.into());
    }
}

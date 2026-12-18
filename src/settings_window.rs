//! Settings window. Runs in a **separate process** of the same exe started with
//! `--settings-ui`: the overlay never loads WebView2, and when the window closes
//! this process and the WebView2 processes end completely.
//!
//! The two processes talk over WM_COPYDATA:
//!   settings → overlay: `COPY_UPDATE` (new settings, JSON)
//!   overlay → settings: `COPY_STATUS` (playing song and current line, JSON)

use std::cell::RefCell;
use std::num::NonZeroIsize;
use std::path::PathBuf;

use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use wry::raw_window_handle as rwh;
use wry::{WebContext, WebView, WebViewBuilder};

use crate::settings::Settings;

pub const CLASS: PCWSTR = w!("LyricsinwallSettings");
pub const COPY_UPDATE: usize = 1;
pub const COPY_STATUS: usize = 2;

const HTML: &str = include_str!("ui/settings.html");

thread_local! {
    static WEBVIEW: RefCell<Option<WebView>> = const { RefCell::new(None) };
}

/// Sends a text to the `to` window (which may be in another process).
pub fn send_copydata(to: HWND, from: HWND, kind: usize, text: &str) {
    let bytes = text.as_bytes();
    let cds = COPYDATASTRUCT {
        dwData: kind,
        cbData: bytes.len() as u32,
        lpData: bytes.as_ptr() as *mut _,
    };
    unsafe {
        let _ = SendMessageTimeoutW(
            to,
            WM_COPYDATA,
            WPARAM(from.0 as usize),
            LPARAM(&cds as *const _ as isize),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            500,
            None,
        );
    }
}

/// Extracts (kind, text) from WM_COPYDATA.
pub unsafe fn read_copydata(lp: LPARAM) -> (usize, String) {
    unsafe {
        let cds = &*(lp.0 as *const COPYDATASTRUCT);
        let s = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
        (cds.dwData, String::from_utf8_lossy(s).into_owned())
    }
}

pub fn find(class: PCWSTR) -> Option<HWND> {
    unsafe { FindWindowW(class, None).ok().filter(|h| !h.is_invalid()) }
}

struct Handle(HWND);

impl rwh::HasWindowHandle for Handle {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        let h = NonZeroIsize::new(self.0 .0 as isize).ok_or(rwh::HandleError::Unavailable)?;
        let raw = rwh::RawWindowHandle::Win32(rwh::Win32WindowHandle::new(h));
        Ok(unsafe { rwh::WindowHandle::borrow_raw(raw) })
    }
}

fn system_is_dark() -> bool {
    let mut v: u32 = 1;
    let mut size = 4u32;
    unsafe {
        let ok = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut size),
        );
        ok.is_ok() && v == 0
    }
}

/// WebView2 cache: under %LOCALAPPDATA%, not next to the exe.
fn webview_data_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Lyricsinwall").join("WebView2"))
}

/// The `--settings-ui` process: opens the window and runs until it closes.
pub fn run() -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Lyricsinwall Settings"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            420,
            720,
            None,
            None,
            Some(hinst),
            None,
        )?;

        // Size it for the scale of the window's own screen; place it at the top right
        // so the lyrics on the desktop (usually at the bottom) stay visible.
        let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let margin = (24.0 * scale) as i32;
        let w = (420.0 * scale) as i32;
        let h = ((720.0 * scale) as i32).min(work.bottom - work.top - 2 * margin);
        let _ = SetWindowPos(hwnd, None, work.right - w - margin, work.top + margin, w, h, SWP_NOZORDER | SWP_NOACTIVATE);

        let dark = system_is_dark();
        if dark {
            let on = BOOL(1);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &on as *const _ as *const _,
                std::mem::size_of::<BOOL>() as u32,
            );
        }

        let init = serde_json::json!({
            "settings": Settings::load(),
            "defaults": Settings::default(),
            "fonts": crate::overlay::system_fonts(),
            "monitors": crate::overlay::monitor_labels(),
            "lyrics_dir": crate::lyrics::local_dir().map(|p| p.display().to_string()),
        });
        let bg = if dark { (28, 28, 28, 255) } else { (247, 247, 245, 255) };
        let mut ctx = WebContext::new(webview_data_dir());
        let webview = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_html(HTML)
            .with_initialization_script(format!("window.__INIT__ = {init};"))
            .with_background_color(bg)
            .with_devtools(cfg!(debug_assertions))
            .with_ipc_handler(move |req| {
                if let Some(main) = find(crate::OVERLAY_CLASS) {
                    // The position editor comes forward from the other process.
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    send_copydata(main, hwnd, COPY_UPDATE, req.body());
                }
            })
            .build(&Handle(hwnd));
        let Ok(webview) = webview else {
            let _ = DestroyWindow(hwnd);
            return Ok(());
        };
        WEBVIEW.with(|v| *v.borrow_mut() = Some(webview));

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(ctx);
    }
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COPYDATA => {
                let (kind, text) = read_copydata(lp);
                if kind == COPY_STATUS {
                    WEBVIEW.with(|v| {
                        if let Ok(v) = v.try_borrow() {
                            if let Some(v) = v.as_ref() {
                                let _ = v.evaluate_script(&format!("window.onStatus && window.onStatus({text})"));
                            }
                        }
                    });
                }
                LRESULT(1)
            }
            WM_CLOSE => {
                let v = WEBVIEW.with(|v| v.borrow_mut().take());
                drop(v);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let mmi = &mut *(lp.0 as *mut MINMAXINFO);
                let scale = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                mmi.ptMinTrackSize = POINT { x: (360.0 * scale) as i32, y: (420.0 * scale) as i32 };
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

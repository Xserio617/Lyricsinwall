//! Development tool: `lyricsinwall.exe --snapshot <folder>`
//!
//! Writes frames of every style with sample lyrics at set moments to BMP files, using the
//! same renderer as the desktop overlay. For seeing the result while designing a style
//! without opening Spotify or closing windows.

use std::io::Write;

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::lyrics::Line;
use crate::overlay::Overlay;
use crate::settings::Settings;
use crate::styles::{self, Ctx};

/// Preview background (a dark, neutral wallpaper tone).
const BG: [u8; 3] = [0x2a, 0x2c, 0x30];

pub fn run(dir: &str) -> windows::core::Result<()> {
    let _ = std::fs::create_dir_all(dir);
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW { lpfnWndProc: Some(def_proc), hInstance: hinst, lpszClassName: w!("SloSnapshot"), ..Default::default() };
        RegisterClassW(&wc);
        // Window that is never shown: only for the DPI.
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("SloSnapshot"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst), None)?;

        let lines = vec![
            Line { time_ms: 1_000, text: "I've held on for as long as I can".into(), ..Default::default() },
            Line { time_ms: 5_000, text: "Gözlerin bir deniz, ben içinde kayboldum".into(), ..Default::default() },
            Line { time_ms: 9_000, text: "For the ones that I had to defend".into(), ..Default::default() },
            Line { time_ms: 13_000, text: "".into(), ..Default::default() },
        ];
        // From the start of the second line (ms), and the continuous clock (s).
        let moments: &[(&str, i64, f32)] = &[("a_40ms", 40, 0.0), ("b_160ms", 160, 0.2), ("c_450ms", 450, 0.5), ("d_1500ms", 1500, 1.7), ("e_3200ms", 3200, 2.9)];

        let mut report = String::new();
        let mut bench = String::new();
        for (id, _) in styles::STYLES {
            let s = Settings { style: id.to_string(), ..Settings::default() };
            let mut ov = Overlay::new(hwnd, &s)?;
            for (label, at, wall) in moments {
                let ctx = Ctx { lines: &lines, song_ms: 5_000 + at, wall: *wall, seed: 1234, s: &s, area: ov.area, scale: ov.scale, card: None, audio: Default::default() };
                let out = styles::frame(&ctx, &mut ov);
                let (x, y, w, h, px) = ov.snapshot(&out.blocks, *wall)?;
                let path = format!("{dir}/{id}_{label}.bmp");
                write_bmp(&path, w, h, &px).ok();
                report.push_str(&format!("{id}\t{label}\t{x}\t{y}\t{w}\t{h}\t{}\n", out.blocks.len()));
            }
            // Frame cost: draw a 2 s animation at 60 fps (drawing + pixel copy included).
            let t0 = std::time::Instant::now();
            for f in 0..120 {
                let ms = 5_000 + f * 16;
                let ctx = Ctx { lines: &lines, song_ms: ms, wall: f as f32 / 60.0, seed: 1234, s: &s, area: ov.area, scale: ov.scale, card: None, audio: Default::default() };
                let out = styles::frame(&ctx, &mut ov);
                ov.snapshot(&out.blocks, f as f32 / 60.0)?;
            }
            let per = t0.elapsed().as_secs_f64() * 1000.0 / 120.0;
            bench.push_str(&format!("{id}\t{per:.2} ms/frame\t~{:.1}% of one core @60fps\n", per / 16.67 * 100.0));
        }
        // Color modes and glow: (name, style, settings JSON).
        let looks: &[(&str, &str, &str)] = &[
            ("gecis_yatay", "sade", r##"{"color_mode":"gecis","colors":["#ff5e62","#ffc371"]}"##),
            ("gecis_capraz3", "sade", r##"{"color_mode":"gecis","grad_dir":"capraz","colors":["#00c6ff","#ffffff","#f7797d"]}"##),
            ("dagilim_kelime", "sade", r##"{"color_mode":"dagilim","colors":["#ffd166","#06d6a0","#118ab2","#ef476f"]}"##),
            ("dagilim_harf_rastgele", "titrek", r##"{"color_mode":"dagilim","dist_unit":"harf","dist_order":"rastgele","colors":["#ffd166","#06d6a0","#ef476f"]}"##),
            ("gokkusagi", "sade", r##"{"color_mode":"gokkusagi"}"##),
            ("neon_sade", "sade", r##"{"colors":["#3df2ff"],"shadow":0,"style_opts":{"sade":{"glow":0.8,"glow_size":0.5}}}"##),
            ("neon_karaoke_dagilim", "karaoke", r##"{"color_mode":"dagilim","colors":["#ff4fd8","#3df2ff"],"style_opts":{"karaoke":{"glow":1.0,"glow_size":0.8}}}"##),
            ("neon_gokkusagi_dalga", "dalga", r##"{"color_mode":"gokkusagi","shadow":0,"style_opts":{"dalga":{"glow":0.6,"glow_size":0.3}}}"##),
            ("font_secili_satir", "sade", r##"{"font_mode":"secili","fonts":["Georgia","Consolas","Segoe Script","Impact"]}"##),
            ("font_rastgele_kelime", "karaoke", r##"{"font_mode":"rastgele","font_unit":"kelime"}"##),
            ("font_rastgele_kelime_titrek", "titrek", r##"{"font_mode":"rastgele","font_unit":"kelime"}"##),
            ("daginik_titrek_neon", "titrek", r##"{"colors":["#ffd166"],"style_opts":{"titrek":{"scatter":true,"glow":0.5}}}"##),
            ("daginik_kopya6", "sade", r##"{"style_opts":{"sade":{"scatter":true,"copies":6}}}"##),
            ("daginik_kopya6_farkli", "sade", r##"{"style_opts":{"sade":{"scatter":true,"copies":6,"copy_styles":true}}}"##),
            ("daginik_kopya6_farkli_neon", "sade", r##"{"colors":["#3df2ff"],"style_opts":{"sade":{"scatter":true,"copies":6,"copy_styles":true,"glow":0.5}}}"##),
            ("daginik_kopya3_neon_karaoke", "karaoke", r##"{"color_mode":"gokkusagi","style_opts":{"karaoke":{"scatter":true,"copies":3,"glow":0.5}}}"##),
        ];
        for (name, style, json) in looks {
            let mut v: serde_json::Value = serde_json::from_str(json).unwrap();
            v["style"] = serde_json::Value::from(*style);
            let s: Settings = serde_json::from_value::<Settings>(v).unwrap().sanitized();
            let mut ov = Overlay::new(hwnd, &s)?;
            let ctx = Ctx { lines: &lines, song_ms: 5_000 + 1500, wall: 1.7, seed: 1234, s: &s, area: ov.area, scale: ov.scale, card: None, audio: Default::default() };
            let out = styles::frame(&ctx, &mut ov);
            let (_, _, w, h, px) = ov.snapshot(&out.blocks, 1.7)?;
            write_bmp(&format!("{dir}/look_{name}.bmp"), w, h, &px).ok();
            let t0 = std::time::Instant::now();
            for f in 0..60 {
                let ctx = Ctx { lines: &lines, song_ms: 5_000 + f * 16, wall: f as f32 / 60.0, seed: 1234, s: &s, area: ov.area, scale: ov.scale, card: None, audio: Default::default() };
                let out = styles::frame(&ctx, &mut ov);
                ov.snapshot(&out.blocks, f as f32 / 60.0)?;
            }
            bench.push_str(&format!("look_{name}\t{:.2} ms/kare\n", t0.elapsed().as_secs_f64() * 1000.0 / 60.0));
        }
        std::fs::write(format!("{dir}/frames.tsv"), report).ok();
        std::fs::write(format!("{dir}/bench.txt"), bench).ok();
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

unsafe extern "system" fn def_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// Blends premultiplied BGRA onto a dark background and writes a 24-bit BMP.
fn write_bmp(path: &str, w: i32, h: i32, px: &[u8]) -> std::io::Result<()> {
    let row = ((w * 3 + 3) & !3) as usize;
    let size = 54 + row * h as usize;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(b"BM")?;
    f.write_all(&(size as u32).to_le_bytes())?;
    f.write_all(&[0; 4])?;
    f.write_all(&54u32.to_le_bytes())?;
    f.write_all(&40u32.to_le_bytes())?;
    f.write_all(&w.to_le_bytes())?;
    f.write_all(&(-h).to_le_bytes())?; // top-down
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&24u16.to_le_bytes())?;
    f.write_all(&[0; 24])?;
    for y in 0..h as usize {
        let mut line = Vec::with_capacity(row);
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            let a = px[i + 3] as u32;
            // BGR order; premultiplied: c + bg * (1 - a)
            for (k, bg) in [BG[2], BG[1], BG[0]].iter().enumerate() {
                line.push((px[i + k] as u32 + *bg as u32 * (255 - a) / 255).min(255) as u8);
            }
        }
        line.resize(row, 0);
        f.write_all(&line)?;
    }
    Ok(())
}

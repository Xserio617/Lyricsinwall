//! Reacting to sound: listens to whatever the computer plays (from any app) through WASAPI
//! "loopback" and extracts bass, treble, overall level and beats.
//!
//! Runs only while a style has sound reaction on; when off it never touches the audio device.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

use crate::styles::Audio;

/// Latest measurements, shared between the listener thread and the renderer.
pub struct Meter {
    bass: AtomicU32,
    treble: AtomicU32,
    level: AtomicU32,
    loud: AtomicU32,
    /// Time of the last beat (ms since start; 0 = none yet).
    beat_at: AtomicU64,
    /// Whether listening is on (from the settings).
    pub enabled: AtomicBool,
    started: Instant,
}

impl Meter {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            bass: AtomicU32::new(0),
            treble: AtomicU32::new(0),
            level: AtomicU32::new(0),
            loud: AtomicU32::new(0),
            beat_at: AtomicU64::new(0),
            enabled: AtomicBool::new(false),
            started: Instant::now(),
        })
    }

    /// Current summary. The beat pulse fades out in ~180 ms.
    pub fn read(&self) -> Audio {
        if !self.enabled.load(Ordering::Relaxed) {
            return Audio::default();
        }
        let f = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
        let at = self.beat_at.load(Ordering::Relaxed);
        let now = self.started.elapsed().as_millis() as u64;
        let beat = if at == 0 { 0.0 } else { (-(now.saturating_sub(at) as f32) / 180.0).exp() };
        Audio { bass: f(&self.bass), treble: f(&self.treble), level: f(&self.level), beat, loud: f(&self.loud) }
    }

    fn set(&self, a: &AtomicU32, v: f32) {
        a.store(v.to_bits(), Ordering::Relaxed);
    }
}

pub fn spawn(meter: Arc<Meter>) {
    thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        loop {
            if !meter.enabled.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(300));
                continue;
            }
            // If the device changes or something fails, wait a little and reconnect.
            let _ = listen(&meter);
            for v in [&meter.bass, &meter.treble, &meter.level, &meter.loud] {
                meter.set(v, 0.0);
            }
            thread::sleep(Duration::from_millis(1000));
        }
    });
}

/// Coefficient of a simple one-pole filter.
fn coef(cut_hz: f32, rate: f32) -> f32 {
    1.0 - (-2.0 * std::f32::consts::PI * cut_hz / rate).exp()
}

unsafe fn listen(meter: &Meter) -> windows::core::Result<()> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let fmt = client.GetMixFormat()?;
        let (channels, rate, bits, tag) = ((*fmt).nChannels as usize, (*fmt).nSamplesPerSec as f32, (*fmt).wBitsPerSample, (*fmt).wFormatTag);
        let r = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, fmt, None);
        CoTaskMemFree(Some(fmt as *const _));
        r?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;

        // WAVE_FORMAT_PCM = 1 (16-bit integer); the others (IEEE float, extensible) are 32-bit float.
        let is_float = !(tag == 1 && bits == 16);
        let (a_bass, a_mid, a_treble) = (coef(140.0, rate), coef(700.0, rate), coef(4000.0, rate));
        let (mut lp_bass, mut lp_mid, mut lp_tr) = (0.0f32, 0.0f32, 0.0f32);
        // Energy over ~23 ms windows.
        let win = (rate / 43.0) as usize;
        let (mut eb, mut et, mut el, mut n) = (0.0f32, 0.0f32, 0.0f32, 0usize);
        // Automatic gain: scale to 0–1 by the peaks of the last few seconds.
        let (mut pk_b, mut pk_t, mut pk_l) = (0.02f32, 0.01f32, 0.03f32);
        let mut avg_b = 0.0f32; // moving average for beat detection
        let mut last_beat = Instant::now();
        let (mut sb, mut st, mut sl) = (0.0f32, 0.0f32, 0.0f32);
        // Long-term average level (~6 s): "getting really loud" is measured against this.
        let mut long_l = 0.0f32;

        while meter.enabled.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(10));
            loop {
                let size = capture.GetNextPacketSize()?;
                if size == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                for i in 0..frames as usize {
                    let mut x = 0.0f32;
                    if !silent {
                        for c in 0..channels {
                            let k = i * channels + c;
                            x += if is_float { *(data as *const f32).add(k) } else { *(data as *const i16).add(k) as f32 / 32768.0 };
                        }
                        x /= channels as f32;
                    }
                    lp_bass += a_bass * (x - lp_bass);
                    lp_mid += a_mid * (x - lp_mid);
                    lp_tr += a_treble * (x - lp_tr);
                    let treble = x - lp_tr;
                    eb += lp_bass * lp_bass;
                    et += treble * treble;
                    el += x * x;
                    n += 1;
                    if n >= win {
                        let (b, t, l) = ((eb / n as f32).sqrt(), (et / n as f32).sqrt(), (el / n as f32).sqrt());
                        (eb, et, el, n) = (0.0, 0.0, 0.0, 0);
                        // Peaks decay slowly (~4 s).
                        pk_b = (pk_b * 0.994).max(b).max(1e-4);
                        pk_t = (pk_t * 0.994).max(t).max(1e-4);
                        pk_l = (pk_l * 0.994).max(l).max(1e-4);
                        let (nb, nt, nl) = (b / pk_b, t / pk_t, l / pk_l);
                        // Fast attack, slow release.
                        let follow = |s: &mut f32, v: f32| *s = if v > *s { *s + (v - *s) * 0.6 } else { *s + (v - *s) * 0.18 };
                        follow(&mut sb, nb);
                        follow(&mut st, nt);
                        follow(&mut sl, nl);
                        meter.set(&meter.bass, sb);
                        meter.set(&meter.treble, st);
                        meter.set(&meter.level, if l < 1e-4 { 0.0 } else { sl });
                        long_l = if long_l == 0.0 { l } else { long_l + (l - long_l) * 0.004 };
                        meter.set(&meter.loud, if long_l < 1e-4 { 0.0 } else { l / long_l });
                        // Beat: bass energy clearly above its average.
                        if nb > avg_b * 1.45 && nb > 0.35 && last_beat.elapsed().as_millis() > 170 {
                            last_beat = Instant::now();
                            meter.beat_at.store(meter.started.elapsed().as_millis() as u64, Ordering::Relaxed);
                        }
                        avg_b += (nb - avg_b) * 0.05;
                    }
                }
                let _ = lp_mid;
                capture.ReleaseBuffer(frames)?;
            }
        }
        let _ = client.Stop();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Listens to the real audio device for 3 s (meaningful while music plays).
    #[test]
    #[ignore]
    fn listens_to_output() {
        let m = Meter::new();
        m.enabled.store(true, Ordering::Relaxed);
        spawn(m.clone());
        let mut beats = 0;
        let mut last = 0.0;
        for _ in 0..60 {
            thread::sleep(Duration::from_millis(50));
            let a = m.read();
            if a.beat > 0.9 && last <= 0.9 {
                beats += 1;
            }
            last = a.beat;
            println!("bass {:.2} treble {:.2} level {:.2} beat {:.2}", a.bass, a.treble, a.level, a.beat);
        }
        println!("beats: {beats}");
    }
}

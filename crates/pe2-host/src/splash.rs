//! The Divergent Evolution splash before the publisher intro. Skip it during
//! unattended runs and replays so their timing stays unchanged.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const FADE: Duration = Duration::from_millis(400);
const HOLD: Duration = Duration::from_millis(1400);
/// The game starts anyway after this long (a window that never draws).
const TIMEOUT: Duration = Duration::from_secs(6);

const AFTERGLOW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/afterglow.png"));

static DONE: AtomicBool = AtomicBool::new(false);
static STARTED: OnceLock<Instant> = OnceLock::new();

fn wanted() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| {
        !AFTERGLOW.is_empty()
            && !crate::settings::flag(crate::settings::Id::SkipIntro)
            && ["PE2_INPUT", "PE2_REPLAY", "PE2_LIBTEST", "PE2_SELFTEST"].iter().all(|v| std::env::var_os(v).is_none())
    })
}

/// On the game thread, before the game starts: waits for the screen to end.
pub fn wait() {
    if !wanted() {
        return;
    }
    let since = Instant::now();
    while !DONE.load(Ordering::SeqCst) && since.elapsed() < TIMEOUT {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The screen's brightness now (0-1), its time counted from the first call;
/// None once it is over (or not wanted).
pub fn level() -> Option<f32> {
    if !wanted() || DONE.load(Ordering::SeqCst) {
        return None;
    }
    let t = STARTED.get_or_init(Instant::now).elapsed();
    let value = brightness(t);
    if value.is_none() {
        DONE.store(true, Ordering::SeqCst);
    }
    value
}

fn brightness(t: Duration) -> Option<f32> {
    let ramp = |d: Duration| d.as_secs_f32() / FADE.as_secs_f32();
    if t < FADE {
        Some(ramp(t))
    } else if t < FADE + HOLD {
        Some(1.0)
    } else if t < FADE * 2 + HOLD {
        Some(1.0 - ramp(t - FADE - HOLD))
    } else {
        None
    }
}

/// The screen at full brightness as 0x00RRGGBB words.
pub fn picture() -> Option<&'static (Vec<u32>, u32, u32)> {
    static PICTURE: OnceLock<Option<(Vec<u32>, u32, u32)>> = OnceLock::new();
    PICTURE
        .get_or_init(|| {
            let image = crate::mods::decode_png(AFTERGLOW, false).ok()?;
            let pixels = image.rgba.chunks_exact(4).map(|p| u32::from_be_bytes([0, p[0], p[1], p[2]])).collect();
            Some((pixels, image.width, image.height))
        })
        .as_ref()
}

/// RGBA pixels of a WebP picture, and its size.
pub(crate) fn decode(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    let (w, h) = decoder.dimensions();
    let mut buf = vec![0u8; decoder.output_buffer_size()?];
    decoder.read_image(&mut buf).ok()?;
    if !decoder.has_alpha() {
        buf = buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    }
    Some((buf, w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splash_timing_preserves_the_original_intro() {
        for (ms, level) in [(0, 0.0), (200, 0.5), (400, 1.0), (1800, 1.0), (2000, 0.5)] {
            assert_eq!(brightness(Duration::from_millis(ms)), Some(level));
        }
        assert_eq!(brightness(Duration::from_millis(2200)), None);
    }

    #[test]
    fn embedded_splash_is_a_full_four_thirds_frame() {
        if AFTERGLOW.is_empty() {
            assert!(!wanted());
            return;
        }
        let (pixels, width, height) = picture().unwrap();
        assert_eq!((*width, *height), (960, 720));
        assert_eq!(pixels.len(), (width * height) as usize);
        assert!(pixels.iter().all(|p| *p <= 0x00ff_ffff));
        assert!(pixels.iter().any(|p| *p > 0x00ee_eeee));
    }
}

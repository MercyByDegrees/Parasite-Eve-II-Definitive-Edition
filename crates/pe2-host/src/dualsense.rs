//! Keep shared input independent of the optional motor writer. No feature reports.
pub mod rumble;
mod crc;
mod hid;
pub(crate) mod ds4;
use crate::xinput::Pad;
use std::{
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};
pub const NAME: &str = "DualSense (native)";

/// Windows' gilrs mapping gives both DualSense models this older picker name.
pub fn controller_name(name: &str) -> &str {
    if name.eq_ignore_ascii_case("PS5 Controller") { NAME } else { name }
}

fn decode(b: &[u8], bt: bool) -> Option<(Pad, &'static str, bool)> {
    // The controller can change format without re-enumerating. Inspect every frame.
    let (s, k, t, mode) = match (bt, *b.first()?, b.len()) {
        (true, 1, 10 | 78) => (1, 5, 8, "Bluetooth simple"),
        (true, 49, 78) if crc::crc(0xa1, &b[..74]) == u32::from_le_bytes(b[74..].try_into().ok()?) => {
            (2, 9, 6, "Bluetooth enhanced")
        }
        (false, 1, 64) => (1, 8, 5, "USB"),
        _ => return None,
    };
    sony_buttons(b, s, k, t, mode)
}

// The Sony reports share button layout but place the controls at
// different offsets. Callers validate the complete report first.
fn sony_buttons(b: &[u8], s: usize, k: usize, t: usize, mode: &'static str) -> Option<(Pad, &'static str, bool)> {
    let face = b[k];
    let aux = b[k + 1];
    let hat = *[1u16, 9, 8, 10, 2, 6, 4, 5, 0].get((face & 15) as usize)?;
    // Directions, Options/Create, stick clicks, shoulders, PS, Cross/Circle/Square/Triangle.
    let mut bits = hat | u16::from(aux & 0xc0) | (u16::from(aux & 3) << 8) | (u16::from(b[k + 2] & 1) << 10);
    for (v, mask, out) in
        [(aux, 32, 16), (aux, 16, 32), (face, 32, 4096), (face, 64, 8192), (face, 16, 16384), (face, 128, 32768)]
    {
        if v & mask != 0 {
            bits |= out;
        }
    }
    let mut tr = [b[t], b[t + 1]];
    if mode == "Bluetooth simple" {
        for (i, v) in tr.iter_mut().enumerate() {
            if *v == 0 && aux & (4 << i) != 0 {
                *v = 255;
            }
        }
    }
    Some((Pad::from_sony(b[s..s + 4].try_into().ok()?, tr, bits), mode, b[k + 2] & 2 != 0))
}

fn open() -> Option<(hid::Hid, bool, String)> {
    let mut candidates = hid::paths();
    candidates.retain(|p| p.contains("054c") && (p.contains("0df2") || p.contains("0ce6")));
    candidates.sort_by_key(|p| !p.contains("0df2"));
    for path in candidates {
        let Some(d) = hid::Hid::open(&path) else { continue };
        let bt = path.contains("00001124");
        if matches!(d.ids, (0x54c, 0xdf2 | 0xce6))
            && d.caps.UsagePage == 1
            && matches!(d.caps.Usage, 4 | 5)
            && d.caps.InputReportByteLength == if bt { 78 } else { 64 }
        {
            return Some((d, bt, path));
        }
    }
    None
}
type Sample = (Pad, bool, Instant);
static LAST: Mutex<Option<Sample>> = Mutex::new(None);
fn worker() {
    loop {
        if let Some((d, bt, path)) = open() {
            let mut buf = [0; 78];
            let mut last = None;
            let mut valid = Instant::now();
            while let Some(n) = d.read(&mut buf[..if bt { 78 } else { 64 }], 350) {
                if let Some((pad, mode, click)) = decode(&buf[..n], bt) {
                    if last.is_none() {
                        rumble::connect(&path, bt, d.ids.1);
                    }
                    valid = Instant::now();
                    *LAST.lock().unwrap() = Some((pad, click, valid));
                    if last != Some(mode) {
                        eprintln!("pe2: input: native DualSense {:04x} / {mode}", d.ids.1);
                        last = Some(mode);
                    }
                } else if valid.elapsed() > Duration::from_millis(250) {
                    break;
                }
            }
            *LAST.lock().unwrap() = None;
            if last.is_some() {
                rumble::shutdown();
                eprintln!("pe2: input: native DualSense reports stopped");
            }
        }
        thread::sleep(Duration::from_millis(750));
    }
}
pub fn sample() -> Option<Pad> {
    sample_with_click().map(|(pad, _)| pad)
}

// Keep the mechanical touchpad switch separate from the PSX buttons and
// launcher navigation. Contact coordinates are deliberately ignored.
pub fn sample_with_click() -> Option<(Pad, bool)> {
    static START: OnceLock<()> = OnceLock::new();
    START.get_or_init(|| {
        thread::Builder::new().name("sony-reader".into()).spawn(worker).expect("DualSense worker");
    });
    LAST.lock().unwrap().filter(|s| s.2.elapsed() < Duration::from_millis(200)).map(|s| (s.0, s.1))
}

// Bounded passive test. No game startup, settings, saves or button data recorded.
pub fn check() -> std::process::ExitCode {
    let mut status = "No valid report".to_owned();
    let mut count = 0;
    if let Some((d, bt, _)) = open() {
        let mut b = [0; 78];
        let start = Instant::now();
        while count < 32 && start.elapsed() < Duration::from_secs(2) {
            let Some(n) = d.read(&mut b[..if bt { 78 } else { 64 }], 350) else { break };
            if let Some((_, mode, _)) = decode(&b[..n], bt) {
                status = format!("{:04x} {mode}", d.ids.1);
                count += 1;
            }
        }
    }
    let path = std::env::current_exe().unwrap().with_file_name("dualsense-check.txt");
    if std::fs::write(path, format!("{status}, {count} valid frames")).is_ok() && count == 32 {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gilrs::{Axis, Button};
    fn frame(simple: bool, bt: bool) -> Vec<u8> {
        let mut v = vec![0; if bt { 78 } else { 64 }];
        let (s, k, t) = if simple {
            (1, 5, 8)
        } else if bt {
            (2, 9, 6)
        } else {
            (1, 8, 5)
        };
        v[0] = if bt && !simple { 49 } else { 1 };
        v[s..s + 4].copy_from_slice(&[255, 0, 128, 128]);
        v[k..k + 3].copy_from_slice(&[0x21, 0x31, 0]);
        v[t..t + 2].copy_from_slice(&[0, 190]);
        if bt && !simple {
            let c = crc::crc(0xa1, &v[..74]);
            v[74..].copy_from_slice(&c.to_le_bytes());
        }
        v
    }
    #[test]
    fn switch_while_held() {
        let a = decode(&frame(true, true), true).unwrap().0;
        let b = decode(&frame(false, true), true).unwrap().0;
        let c = decode(&frame(false, false), false).unwrap().0;
        assert!(a == b && b == c);
        assert!(b.pressed_since(Some(a)).next().is_none());
        for x in [
            Button::South,
            Button::Start,
            Button::Select,
            Button::DPadUp,
            Button::DPadRight,
            Button::LeftTrigger,
            Button::RightTrigger2,
        ] {
            assert!(a.is_pressed(x));
        }
        assert!(!a.is_pressed(Button::West));
        assert_eq!(a.value(Axis::LeftStickX), 1.);
        assert_eq!(a.value(Axis::LeftStickY), 1.);
        assert_eq!(a.value(Axis::RightStickX), 0.);
        assert_eq!(a.triggers(), (0., 190. / 255.));
    }
    #[test]
    fn touchpad_click_is_independent_of_buttons_and_touch_contacts() {
        for (simple, bt, offset) in [(false, false, 10), (true, true, 7), (false, true, 11)] {
            let mut b = frame(simple, bt);
            let (neutral, _, clicked) = decode(&b, bt).unwrap();
            assert!(!clicked);
            for state in [1, 2, 3, 4, 0] {
                b[offset] = state;
                if !simple { b[34] = 1; }
                if bt && !simple {
                    let c = crc::crc(0xa1, &b[..74]);
                    b[74..].copy_from_slice(&c.to_le_bytes());
                }
                let (pad, _, click) = decode(&b, bt).unwrap();
                assert_eq!(click, state & 2 != 0);
                if state == 2 { assert!(pad == neutral); }
                if simple { assert_eq!(decode(&b[..10], bt).unwrap().2, click); }
            }
        }
    }
    #[test]
    fn reject_bad_reports() {
        let mut b = frame(false, true);
        b[9] ^= 32;
        assert!(decode(&b, true).is_none());
        for n in 0..78 {
            assert!(decode(&b[..n], true).is_none());
        }
        let mut v = frame(true, true);
        v[5] = 15;
        assert!(decode(&v, true).is_none());
        assert!(decode(&frame(false, false), true).is_none());
    }
    #[test]
    fn directions_and_face() {
        for (i, key) in [Button::West, Button::South, Button::East, Button::North].into_iter().enumerate() {
            let mut v = frame(true, true);
            v[5] = (16 << i) | 8;
            v[6] = 0;
            v[9] = 0;
            let p = decode(&v, true).unwrap().0;
            assert_eq!(p.pressed_since(None).collect::<Vec<_>>(), vec![key]);
        }
    }
}

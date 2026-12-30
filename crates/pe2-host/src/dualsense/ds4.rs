//! Read-only fallback for DualShock 4 extended Bluetooth reports after Steam
//! switches modes. Layout from PE2PC v0.13.0 sony_hid.rs. Simple reports,
//! USB, and the Proton XInput backend retain their existing input paths.
use super::{Pad, crc, hid, sony_buttons};
use std::{
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

static LAST: Mutex<Option<(Pad, Instant)>> = Mutex::new(None);
const FRESH: Duration = Duration::from_millis(200);

fn decode(report: &[u8]) -> Option<Pad> {
    // Windows may pad the input to the longest report in the descriptor.
    let b = report.get(..78)?;
    if b[0] != 0x11 || crc::crc(0xa1, &b[..74]) != u32::from_le_bytes(b[74..].try_into().ok()?) {
        return None;
    }
    Some(sony_buttons(b, 3, 7, 10, "DS4 Bluetooth enhanced")?.0)
}

fn read_one() {
    let mut candidates = hid::paths()
        .into_iter()
        .filter(|p| p.contains("054c") && (p.contains("05c4") || p.contains("09cc")))
        .filter_map(|p| hid::Hid::open(&p))
        .filter(|d| {
            matches!(d.ids, (0x054c, 0x05c4 | 0x09cc))
                && d.caps.UsagePage == 1
                && matches!(d.caps.Usage, 4 | 5)
                && d.caps.InputReportByteLength >= 78
        });
    let Some(d) = candidates.next() else { return };
    if candidates.next().is_some() {
        return;
    }
    let mut buf = vec![0; usize::from(d.caps.InputReportByteLength)];
    let mut live = false;
    while let Some(n) = d.read(&mut buf, 350) {
        if let Some(pad) = decode(&buf[..n]) {
            if !live {
                eprintln!("pe2: input: DualShock 4 extended Bluetooth reports active");
                live = true;
            }
            *LAST.lock().unwrap() = Some((pad, Instant::now()));
        } else if live && buf[0] == 1 {
            *LAST.lock().unwrap() = None;
            live = false;
        }
    }
    *LAST.lock().unwrap() = None;
}

fn fresh(sample: Option<(Pad, Instant)>, now: Instant) -> Option<Pad> {
    sample.filter(|(_, at)| now.saturating_duration_since(*at) < FRESH).map(|(pad, _)| pad)
}

pub(crate) fn sample() -> Option<Pad> {
    static START: OnceLock<()> = OnceLock::new();
    START.get_or_init(|| {
        if let Err(err) = thread::Builder::new().name("ds4-reader".into()).spawn(|| {
            loop {
                read_one();
                thread::sleep(Duration::from_secs(2));
            }
        }) {
            eprintln!("pe2: DS4 reader unavailable: {err}");
        }
    });
    fresh(*LAST.lock().unwrap(), Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gilrs::{Axis, Button};

    #[test]
    fn extended_report_and_expiry() {
        let mut b = [0u8; 78];
        b[0] = 0x11;
        b[3..7].copy_from_slice(&[0, 255, 128, 128]);
        b[7..12].copy_from_slice(&[0x22, 0x21, 0xfd, 255, 0]);
        let crc = crc::crc(0xa1, &b[..74]);
        b[74..].copy_from_slice(&crc.to_le_bytes());
        let pad = decode(&b).unwrap();
        for key in [Button::South, Button::DPadRight, Button::LeftTrigger, Button::Start, Button::Mode] {
            assert!(pad.is_pressed(key));
        }
        assert!(!pad.is_pressed(Button::East));
        assert_eq!(pad.triggers(), (1., 0.));
        assert!(pad.value(Axis::LeftStickX) < -0.99 && pad.value(Axis::LeftStickY) < -0.99);
        assert!(pad.pressed_since(Some(pad)).next().is_none());
        let at = Instant::now();
        assert!(fresh(Some((pad, at)), at).is_some());
        assert!(fresh(Some((pad, at)), at + FRESH).is_none());
        assert!(decode(&b[..77]).is_none());
        b[3] ^= 1;
        assert!(decode(&b).is_none());
        assert!(decode(&[1; 64]).is_none());
    }
}

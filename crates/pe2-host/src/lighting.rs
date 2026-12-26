//! Shared game flare lighting. No change to the game's GPU packets.
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
};
use std::time::Instant;

static ROOM: AtomicU32 = AtomicU32::new(0);
static CLOCK: AtomicU32 = AtomicU32::new(0);

fn switch() -> &'static AtomicBool {
    static ON: OnceLock<AtomicBool> = OnceLock::new();
    ON.get_or_init(|| {
        let on = std::fs::read_to_string(crate::paths::user_file("lighting.txt"))
            .is_ok_and(|s| s.trim().eq_ignore_ascii_case("on"));
        eprintln!("pe2: lighting: game-wide flares enabled={on} (F7)");
        AtomicBool::new(on)
    })
}
pub fn enabled() -> bool {
    switch().load(Relaxed)
}
pub fn toggle() {
    let on = !switch().fetch_xor(true, Relaxed);
    eprintln!("pe2: lighting: F7 enabled={on}");
}
pub fn sample(stage: i32, area: i32) {
    static START: OnceLock<Instant> = OnceLock::new();
    CLOCK.store(START.get_or_init(Instant::now).elapsed().as_millis() as u32, Relaxed);
    ROOM.store((stage as u32) << 16 | (area as u32 & 65535), Relaxed);
}
fn pulse(ms: u32, x: i32, y: i32) -> i32 {
    let t = (ms % 1000000) as f32 * 0.001;
    let phase = x as f32 * 0.103 + y as f32 * 0.057;
    (40.0 + 2.7 * (t * 4.2 + phase).sin() + 1.3 * (t * 9.1 - phase * 1.8).sin()).round() as i32
}
pub fn intensity(x: i32, y: i32) -> Option<i32> {
    if !enabled() {
        return None;
    }
    static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
    let room = ROOM.load(Relaxed);
    if LAST.swap(room, Relaxed) != room {
        eprintln!("pe2: lighting: matched flare stage={} area={} at {x},{y}", room >> 16, room & 65535);
    }
    Some(pulse(CLOCK.load(Relaxed), x, y))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gentle_pulse() {
        for t in (0..30000).step_by(33) {
            let a = pulse(t, 120, 90);
            assert!((36..=44).contains(&a));
            assert!((a - pulse(t + 33, 120, 90)).abs() <= 2);
        }
    }
}

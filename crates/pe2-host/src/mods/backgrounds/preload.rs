//! Stage display-sized still backgrounds ahead of a boundary crossing.
//! All reads are advisory. The renderer still selects by actual screen hash.
use super::{backgrounds, prefetch, start_front};
use crate::mods::{Picture, resize};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Plan {
    location: u32,
    images: u32,
}

#[derive(Default)]
struct State {
    plan: Plan,
    resident: Vec<u64>,
    ready: Vec<(u64, Arc<Picture>)>,
}

static WORK: Mutex<State> =
    Mutex::new(State { plan: Plan { location: 0, images: 0 }, resident: Vec::new(), ready: Vec::new() });
static WAKE: Condvar = Condvar::new();
static SCALE: OnceLock<u32> = OnceLock::new();

pub fn init(scale: i32) {
    // Four 2560 x 1920 RGBA buffers cost 75 MiB. Avoid unbounded growth on x86.
    if !(1..=8).contains(&scale) {
        return;
    }
    SCALE.get_or_init(|| {
        let scale = scale as u32;
        if std::thread::Builder::new().name("camera-preload".into()).spawn(move || worker(scale)).is_err() {
            eprintln!("[preload] worker unavailable");
            return 0;
        }
        eprintln!("[preload] worker ready at {scale}x");
        scale
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_preload_enabled() -> i32 {
    use crate::controls::{FAST_CAMERA_OPTIONS, pc_input_options};
    // The player can switch fast cameras on or off in the pause menu.
    i32::from(SCALE.get().is_some_and(|&s| s != 0) && pc_input_options() & FAST_CAMERA_OPTIONS == FAST_CAMERA_OPTIONS)
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_preload_neighbors(location: u32, images: u32) {
    // The game repeats this hint during movement. Skip a contested turn.
    let Ok(mut state) = WORK.try_lock() else { return };
    let plan = Plan { location, images };
    if state.plan != plan {
        state.plan = plan;
        WAKE.notify_one();
    }
}

fn targets(plan: Plan, hints: &super::Hints) -> Vec<u64> {
    let stage = plan.location >> 24;
    let area = (plan.location >> 16) & 255;
    let mut out = Vec::new();
    for image in plan.images.to_le_bytes().into_iter().filter(|&i| i != 0) {
        let key = format!("stage{stage}/{area}01/file{image}");
        if let Some(&hash) = hints.files.get(&key).and_then(|list| list.first())
            && !out.contains(&hash)
        {
            out.push(hash);
        }
    }
    out
}

// A stale snapshot can only cause extra work or a normal on-demand resize.
pub fn resident(keys: impl Iterator<Item = u64>) {
    if pc_preload_enabled() != 0
        && let Ok(mut state) = WORK.try_lock()
    {
        state.resident.clear();
        state.resident.extend(keys);
    }
}

fn worker(scale: u32) {
    let mut last = Plan::default();
    loop {
        let plan = {
            let Ok(state) = WORK.lock() else { return };
            let Ok(state) = WAKE.wait_while(state, |s| s.plan == last) else { return };
            state.plan
        };
        last = plan;
        let targets = targets(plan, prefetch());
        for &hash in &targets {
            {
                let Ok(state) = WORK.lock() else { return };
                if state.plan != plan {
                    break;
                }
                if state.resident.contains(&hash) || state.ready.iter().any(|p| p.0 == hash) {
                    continue;
                }
            }
            start_front(hash);
            let Some(src) = backgrounds().wait(hash, Duration::from_millis(700)) else { continue };
            let old = {
                let Ok(mut state) = WORK.lock() else { return };
                if state.plan != plan {
                    break;
                }
                if state.resident.contains(&hash) {
                    continue;
                }
                if state.ready.len() >= 4 {
                    let Some(i) = state.ready.iter().position(|p| !targets.contains(&p.0)) else { continue };
                    Some(state.ready.swap_remove(i))
                } else {
                    None
                }
            };
            drop(old);
            let (width, height) = (320 * scale, 240 * scale);
            let start = std::time::Instant::now();
            let picture = Arc::new(Picture { width, height, rgba: resize(&src, width, height) });
            let Ok(mut state) = WORK.lock() else { return };
            if state.plan != plan {
                break;
            }
            if state.resident.contains(&hash) {
                continue;
            }
            state.ready.push((hash, picture));
            drop(state);
            eprintln!(
                "[preload] from={:08x} prepared={hash:016x} resize_ms={}",
                plan.location,
                start.elapsed().as_millis()
            );
        }
    }
}

fn find(state: &State, hash: u64, w: u32, h: u32) -> Option<Arc<Picture>> {
    state.ready.iter().find(|(id, p)| *id == hash && p.width == w && p.height == h).map(|(_, p)| p.clone())
}

pub fn profile() -> bool {
    static PROFILE: OnceLock<bool> = OnceLock::new();
    *PROFILE.get_or_init(|| std::env::var("PE2_CUT_PROFILE").as_deref() == Ok("1"))
}

pub fn prepared(hash: u64, w: u32, h: u32, original: &Picture) -> Option<Arc<Picture>> {
    if pc_preload_enabled() == 0 {
        return None;
    }
    let prepared = find(&*WORK.try_lock().ok()?, hash, w, h)?;
    // Only static PNGs from this library may use staged bytes.
    let loaded = backgrounds().loaded.try_lock().ok()?;
    match loaded.get(&hash) {
        Some(crate::mods::Slot::Ready(src, _)) if std::ptr::eq(src.as_ref(), original) => Some(prepared),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_maps_area_and_deduplicates() {
        let mut hints = super::super::Hints::default();
        hints.add("stage4/1601/file23 1a\nstage4/1601/file4 1b\nstage4/1601/file8 1b\nstage3/301/file2 9");
        assert_eq!(targets(Plan { location: 0x04100303, images: 0x08000417 }, &hints), vec![0x1a, 0x1b]);
        assert_eq!(targets(Plan { location: 0x03030101, images: 2 }, &hints), vec![9]);
        assert!(targets(Plan::default(), &hints).is_empty());
    }

    #[test]
    fn exact_match_only() {
        let mut s = State::default();
        let src = Picture { width: 1, height: 1, rgba: vec![4, 7, 11, 255] };
        s.ready.push((3, Arc::new(Picture { width: 4, height: 3, rgba: resize(&src, 4, 3) })));
        assert!(find(&s, 4, 4, 3).is_none());
        assert!(find(&s, 3, 3, 4).is_none());
        assert_eq!(find(&s, 3, 4, 3).unwrap().rgba, resize(&src, 4, 3));
    }
}

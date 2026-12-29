//! Frames in between (60 fps from the game's 30). The game draws each new
//! frame into the framebuffer not on screen and shows it two vertical
//! blanks later; at the blank in between, the window shows that frame drawn
//! again with its models halfway from their positions in the frame on
//! screen. The game is unchanged and runs at its own rate, and nothing is
//! shown later than on the console.
//!
//! Model vertices are matched between frames by their keys (Vertex::key:
//! the model part and the vertex, from the game's TMD renderer). The
//! pre-rendered backgrounds, the interface and anything drawn by other
//! code stay as the new frame has them. Needs sub-pixel positions (the keys travel with the exact positions).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::hw::{self, Hw};
use crate::runtime::vsync::FIELD;

/// Whether frames in between are drawn: PE2_INTERPOLATION=0/1, else the
/// setting (pe2.toml's [video] frame_interpolation, the pause menu's
/// Options; on by default).
pub fn enabled() -> bool {
    static FORCED: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    FORCED
        .get_or_init(|| std::env::var("PE2_INTERPOLATION").ok().map(|v| v.trim() != "0"))
        .unwrap_or_else(|| crate::settings::flag(crate::settings::Id::Interpolation))
}

/// How far between the two frames the frame in between is: halfway, or
/// PE2_INTERP_T for checks (1 draws the new frame itself again, which must
/// come out the same as the frame).
fn between_t() -> f32 {
    static T: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("PE2_INTERP_T").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0.5))
}

/// A displayed region of the layer: x, y, width, height in its pixels.
pub type Region = (u32, u32, u32, u32);

// A replay is optional. Leave headroom in the 16.68 ms field for the
// snapshots, audio and resuming the game. Estimate from the last few
// replays. After repeated misses, stay at native cadence for a second.
#[derive(Default)]
struct Budget {
    cost: Duration,
    misses: u8,
    cooldown: u8,
}

impl Budget {
    fn allow(&mut self, elapsed: Duration) -> bool {
        debug_assert_eq!(self.cooldown, 0);
        if elapsed + self.cost.max(Duration::from_millis(2)) > Duration::from_millis(14) {
            self.miss();
            return false;
        }
        true
    }

    fn miss(&mut self) {
        self.misses += 1;
        if self.misses >= 2 {
            self.cooldown = 30;
            self.misses = 0;
            self.cost = Duration::ZERO;
        }
    }

    fn record(&mut self, cost: Duration, total: Duration) {
        self.cost = if self.cost.is_zero() { cost } else { (self.cost * 3 + cost) / 4 };
        if total > Duration::from_millis(15) {
            self.miss();
        } else {
            self.misses = 0;
        }
    }
}

#[test]
fn late_replays_back_off_and_recover() {
    let ms = Duration::from_millis;
    let mut b = Budget::default();
    assert!(!b.allow(ms(14)));
    assert!(b.allow(ms(5)));
    b.record(ms(7), ms(12));
    assert!(b.allow(ms(7)));
    b.record(ms(10), ms(17));
    assert!(!b.allow(ms(8)));
    assert_eq!(b.cooldown, 30);
    b.cooldown = 0;
    assert!(b.allow(ms(5)));
    b.record(ms(1), ms(6));
    assert!(b.allow(ms(10)));
}

// One field of work at most. The game can replace the drawing buffers on
// the next blank, so the owner must check the GPU generation before use.
struct Deferred {
    frame: Vec<hw::Chunk>,
    region: Region,
    shown: Region,
    backdrop_moved: bool,
    due: Instant,
    ready: Instant,
}

// Match the native picture's phase without waiting into the next blank.
fn redraw_at(spare: Instant, native: Instant, ready: Instant) -> Instant {
    spare + ready.saturating_duration_since(native).min(Duration::from_millis(14))
}

#[test]
fn split_redraw_follows_native_phase_with_a_ceiling() {
    let now = Instant::now();
    let ms = Duration::from_millis;
    assert_eq!(redraw_at(now + FIELD, now, now + ms(9)), now + FIELD + ms(9));
    assert_eq!(redraw_at(now + FIELD, now, now + ms(27)), now + FIELD + ms(14));
    assert_eq!(redraw_at(now + FIELD, now, now - ms(2)), now + FIELD);
}

#[derive(Default)]
pub struct Interp {
    deferred: Option<Deferred>,
    /// Vertical blanks so far, and the one the last new frame came at.
    blank: u64,
    last_frame: u64,
    /// The last frame's keyed vertex positions, relative to its
    /// framebuffer (the game alternates between two).
    before: HashMap<u32, [f32; 2]>,
    previous: HashMap<u32, [f32; 2]>,
    budget: Option<Budget>,
    stats: ReplayStats,
    /// Where `hw.between` holds the frame for the next blank.
    pending: Option<Region>,
    /// New frames so far (PE2_TRACE=interp).
    traced: u64,
}

#[derive(Default)]
struct ReplayStats {
    eligible: u32,
    drawn: u32,
    elapsed: Duration,
    replay: Duration,
}

impl ReplayStats {
    fn sample(&mut self, elapsed: Duration, replay: Option<Duration>) {
        self.eligible += 1;
        self.elapsed += elapsed;
        if let Some(cost) = replay {
            self.drawn += 1;
            self.replay += cost;
        }
        if self.eligible == 120 {
            eprintln!(
                "[motion] replayed {}/{} eligible, mean before replay {:.2} ms, mean replay {:.2} ms",
                self.drawn, self.eligible, self.elapsed.as_secs_f64() * 1000.0 / self.eligible as f64,
                self.replay.as_secs_f64() * 1000.0 / self.drawn.max(1) as f64
            );
            *self = Self::default();
        }
    }
}

impl Interp {
    pub fn for_runtime(adaptive: bool) -> Self {
        Self { budget: adaptive.then(Budget::default), ..Self::default() }
    }

    /// Each vertical blank, before anything else.
    pub fn blank(&mut self) {
        self.blank += 1;
    }

    /// At a blank with no new frame: the region of `hw.between` to show,
    /// once after each new frame.
    pub fn take_pending(&mut self) -> Option<Region> {
        self.pending.take()
    }

    /// A new frame not shown from the layer (a 24-bit movie).
    pub fn new_frame_hidden(&mut self) {
        self.deferred = None;
        self.pending = None;
        self.last_frame = self.blank;
        self.before.clear();
        self.previous.clear();
    }

    /// Both regions are in scaled card coordinates. Staging to their
    /// right cannot overwrite either buffer of the pending frame.
    pub fn deferred_left_of(&self, x: u32) -> bool {
        self.deferred.as_ref().is_some_and(|d| {
            let left = |(start, _, width, _): Region| start + width <= x;
            left(d.shown) && left(d.region)
        })
    }

    pub fn cancel_deferred(&mut self) {
        if self.deferred.is_some() {
            // Neither the snapshot nor the vertex history advanced.
            self.new_frame_hidden();
        }
    }

    pub fn defer(&mut self, frame: Vec<hw::Chunk>, region: Region, shown: Region,
                 backdrop_moved: bool, due: Instant) {
        debug_assert!(self.deferred.is_none());
        self.pending = None;
        self.deferred = Some(Deferred { frame, region, shown, backdrop_moved, due, ready: Instant::now() });
    }

    pub fn finish_deferred(&mut self, hw: &mut Hw, spare: Instant) -> Option<(Region, Region, Instant)> {
        let d = self.deferred.take()?;
        // Instant can round a field to the host clock's tick size.
        if spare.saturating_duration_since(d.due).abs_diff(FIELD) > Duration::from_micros(10)
            || spare.elapsed() >= FIELD {
            self.new_frame_hidden();
            return None;
        }
        self.new_frame(hw, &d.frame, Some(d.region), d.shown, d.backdrop_moved, spare);
        // The replay must read the previous snapshots before either advances.
        if hw.keeping_frames() {
            hw.keep_vram();
        }
        self.take_pending().map(|r| (r, d.shown, redraw_at(spare, d.due, d.ready)))
    }

    /// A new frame, `frame` (as hw.rs kept it), drawn into `region` of the
    /// layer (None: not to be shown from it) while `shown` is on screen:
    /// draws it again into `hw.between`, halfway from the last frame, for
    /// the next blank, unless `backdrop_moved` (gpu.rs note_backdrop).
    /// Returns whether it did.
    pub fn new_frame(
        &mut self,
        hw: &mut Hw,
        frame: &[hw::Chunk],
        region: Option<Region>,
        shown: Region,
        backdrop_moved: bool,
        due: Instant,
    ) -> bool {
        self.pending = None;
        // No replay work at native cadence. Count actual new pictures, not
        // blanks. The first fully recorded picture rebuilds both snapshots
        // and the position history before another replay can be attempted.
        if let Some(b) = &mut self.budget && b.cooldown > 0 {
            b.cooldown -= 1;
            if b.cooldown == 0 {
                hw.keep_frames();
            }
            self.new_frame_hidden();
            return false;
        }
        let origin = region.map_or([0.0; 2], |r| [r.0 as f32, r.1 as f32]);
        std::mem::swap(&mut self.before, &mut self.previous);
        hw::positions(frame, origin, &mut self.before);
        // At 60 fps (menus) the next blank brings a frame of its own: no
        // use drawing one in between.
        let steady = self.blank - self.last_frame >= 2;
        self.last_frame = self.blank;
        let before = &self.previous;
        if crate::runtime::trace("interp") {
            self.traced += 1;
            if self.traced.is_multiple_of(30) {
                let moves: Vec<f32> = self.before.iter()
                    .filter_map(|(k, p)| before.get(k).map(|q| (p[0] - q[0]).abs().max((p[1] - q[1]).abs())))
                    .collect();
                let matched = moves.len();
                eprintln!(
                    "[interp] blank {}: {} keyed vertices, {matched} matched (moved: mean {:.2}, max {:.2} px), steady {steady}, shown {}, backdrop moved {backdrop_moved}",
                    self.blank,
                    self.before.len(),
                    moves.iter().sum::<f32>() / matched.max(1) as f32,
                    moves.iter().copied().fold(0.0, f32::max),
                    region.is_some()
                );
            }
        }
        let Some(region) = region else { return false };
        // Keep the original frame and advance history normally on atlas rollover.
        let eligible = steady && !backdrop_moved && self.before.keys().any(|k| before.contains_key(k))
            && hw.replay_safe(frame);
        let start = Instant::now();
        let elapsed = start.saturating_duration_since(due);
        let drawn = eligible && self.budget.as_mut().is_none_or(|b| b.allow(elapsed));
        if drawn {
            // Further than this in one frame (1/30 s) is a cut, not movement.
            let limit = 32.0 * hw.scale as f32;
            hw.draw_between(frame, before, origin, between_t(), limit);
            self.pending = Some(region);
        }
        if eligible {
            let cost = drawn.then(|| start.elapsed());
            if let (Some(b), Some(cost)) = (&mut self.budget, cost) {
                b.record(cost, elapsed + cost);
            }
            if crate::runtime::trace("motion") {
                self.stats.sample(elapsed, cost);
            }
        }
        if self.budget.as_ref().is_some_and(|b| b.cooldown > 0) {
            hw.pause_recording();
            if crate::runtime::trace("motion") {
                eprintln!("[motion] pausing replay capture for 30 native frames");
            }
        } else {
            // The next frame is drawn where this one is shown.
            hw.keep_before(shown);
        }
        drawn
    }
}

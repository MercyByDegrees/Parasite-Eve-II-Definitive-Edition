//! Windows split motion. Both halves target the same phase of the emulated
//! field clock. Measure after encoding, before Present, so neither replay
//! cost nor window dispatch latency is counted twice.
use crate::runtime::vsync::FIELD;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Picture {
    pub due: Instant,
    pub midpoint: bool,
    pub latched: Instant,
    pub requested: Instant,
}

#[derive(Default)]
pub(crate) struct Clock {
    last: Option<(Instant, bool)>,
    phase: Duration,
    trace: Trace,
}

impl Clock {
    fn deadline(&mut self, due: Instant, midpoint: bool, ready: Instant) -> Option<Instant> {
        let cost = ready.saturating_duration_since(due);
        if cost >= FIELD {
            self.last = None;
            return None;
        }
        let paired = self.last.replace((due, midpoint)).is_some_and(|(prev, mid)| {
            mid != midpoint && due.saturating_duration_since(prev).abs_diff(FIELD) <= Duration::from_micros(10)
        });
        // Follow the slower half, then shed headroom gradually as load falls.
        // A cut, missing replay or a new sequence starts without a wait.
        let floor = if paired { self.phase.saturating_sub(Duration::from_micros(30)) } else { Duration::ZERO };
        self.phase = floor.max(cost).min(FIELD / 2);
        paired.then_some(due + self.phase)
    }

    pub fn before_present(&mut self, picture: Option<Picture>) {
        let Some(p) = picture else {
            self.last = None;
            return;
        };
        let ready = Instant::now();
        let target = self.deadline(p.due, p.midpoint, ready);
        if let Some(at) = target
            && let Some(wait) = at.checked_duration_since(Instant::now())
        {
            std::thread::sleep(wait);
        }
        if super::FOUNTAIN_DIAGNOSTICS {
            self.trace.sample(p, ready, Instant::now(), target.is_some());
        }
    }
}

#[derive(Default)]
struct Trace {
    previous: Option<Instant>,
    start: Option<Instant>,
    counts: [u32; 2],
    sums: [[u64; 5]; 2],
}

impl Trace {
    fn sample(&mut self, p: Picture, ready: Instant, now: Instant, paired: bool) {
        let start = *self.start.get_or_insert(now);
        let prev = self.previous.replace(now);
        if let Some(prev) = prev
            && paired
        {
            let i = usize::from(p.midpoint);
            self.counts[i] += 1;
            for (sum, d) in self.sums[i].iter_mut().zip([
                p.latched - p.due,
                p.requested - p.due,
                ready - p.due,
                now - p.due,
                now - prev,
            ]) {
                *sum += d.as_micros() as u64;
            }
        }
        if now - start >= Duration::from_secs(5) {
            let mean = |i: usize| self.sums[i].map(|s| s / u64::from(self.counts[i].max(1)));
            eprintln!(
                "[motion-clock] pairs by destination {:?} mean us [latch, request, ready, present, gap] native {:?} midpoint {:?}",
                self.counts,
                mean(0),
                mean(1)
            );
            *self = Self { start: Some(now), previous: Some(now), ..Default::default() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balances_either_heavy_phase_without_drift() {
        for heavy in [false, true] {
            let mut c = Clock::default();
            let start = Instant::now();
            let mut last = start;
            for n in 0..1200 {
                let due = start + FIELD * n;
                let mid = n % 2 == 1;
                let ready = due + Duration::from_micros(if mid == heavy { 4600 } else { 1440 });
                let at = c.deadline(due, mid, ready).unwrap_or(ready).max(ready);
                if n > 1 {
                    assert!((at - last).abs_diff(FIELD) < Duration::from_micros(35));
                }
                last = at;
            }
        }
    }

    #[test]
    fn does_not_carry_delays_across_a_cut_or_a_stall() {
        let mut c = Clock::default();
        let now = Instant::now();
        let mut schedule = |n, mid, cost| {
            let due = now + FIELD * n;
            c.deadline(due, mid, due + Duration::from_millis(cost))
        };
        assert_eq!(schedule(0, false, 15), None);
        assert!(schedule(1, true, 1).unwrap() <= now + FIELD + FIELD / 2);
        assert_eq!(schedule(2, true, 3), None);
        assert_eq!(schedule(4, false, 2), None);
        assert_eq!(schedule(5, true, 20), None);
        assert_eq!(schedule(6, false, 1), None);
    }
}

#[test]
#[ignore = "wall clock test, run alone on the Windows host"]
fn timed_unequal_work() {
    let mut clock = Clock::default();
    let start = Instant::now();
    let mut last = start;
    let mut gaps = [Vec::new(), Vec::new()];
    for n in 0..302 {
        let due = start + FIELD * n;
        let midpoint = n % 2 == 1;
        let ready = due + Duration::from_micros(if midpoint { 1440 } else { 4600 });
        std::thread::sleep(ready.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        clock.before_present(Some(Picture { due, midpoint, latched: now, requested: now }));
        let sent = Instant::now();
        if n >= 2 {
            gaps[usize::from(midpoint)].push((sent - last).as_micros());
        }
        last = sent;
    }
    for mut g in gaps {
        g.sort();
        eprintln!("mean {} us p99 {} max {}", g.iter().sum::<u128>() / 150, g[148], g[149]);
    }
}

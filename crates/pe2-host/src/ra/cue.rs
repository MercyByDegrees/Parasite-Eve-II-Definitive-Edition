//! A short mono notification at the SPU rate. Mixed on the host only,
//! before resampling and the game's master volume. No file I/O on playback.
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(pe2_ra_bubble))]
const BUBBLE: &[u8] = &[];
#[cfg(pe2_ra_bubble)]
const BUBBLE: &[u8; 14112] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../local/ra-bubble.s16le"));
static REQUESTED: AtomicBool = AtomicBool::new(false);

pub(super) fn play() {
    REQUESTED.store(true, Ordering::Release);
}

#[derive(Default)]
pub(crate) struct Mixer {
    remaining: &'static [u8],
}

impl Mixer {
    pub(crate) fn mix(&mut self, samples: &mut [(i16, i16)]) {
        if REQUESTED.load(Ordering::Acquire) && REQUESTED.swap(false, Ordering::AcqRel) {
            self.remaining = BUBBLE;
        }
        if self.remaining.is_empty() {
            return;
        }
        let n = samples.len().min(self.remaining.len() / 2);
        for ((left, right), bytes) in samples.iter_mut().zip(self.remaining.chunks_exact(2)) {
            let pop = i16::from_le_bytes([bytes[0], bytes[1]]);
            *left = left.saturating_add(pop);
            *right = right.saturating_add(pop);
        }
        self.remaining = &self.remaining[2 * n..];
    }
}

#[cfg(all(test, pe2_ra_bubble))]
mod tests {
    use super::*;
    #[test]
    fn one_soft_bubble_per_request_then_silence() {
        assert_eq!(BUBBLE.len(), 2 * 44100 * 160 / 1000);
        let mut mix = Mixer::default();
        let mut samples = vec![(0, 0); 8200];
        mix.mix(&mut samples);
        assert!(samples.iter().all(|p| *p == (0, 0)));
        play();
        for chunk in samples.chunks_mut(256) {
            mix.mix(chunk);
        }
        assert_eq!(samples.iter().map(|p| p.0.abs()).max(), Some(4200));
        assert!(samples.iter().all(|(l, r)| l == r));
        assert!(samples[7055..].iter().all(|p| *p == (0, 0)));
        assert_eq!(samples[0], (0, 0));
        play();
        let mut loud = vec![(i16::MAX, i16::MIN); 8200];
        mix.mix(&mut loud);
        for (l, r) in loud {
            assert!(l > 0 && r < 0);
        }
    }
}

//! Dryfield pilot. The CAP interpreter owns the clock. Each timed subtitle
//! starts one preloaded clip. It can extend only its last visible frame.
use crate::runtime::{irq, spu};
use crate::settings::{self, Id};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

const SALOON: u64 = 0x98bd9eb16f95a828;
const OFFSETS: [usize; 29] = [
    0x1390, 0x13a8, 0x13c0, 0x13d8, 0x13f0, 0x1408, 0x1420, 0x1438, 0x1450, 0x1474, 0x1480, 0x1498, 0x14b0, 0x14c8,
    0x14e0, 0x14f8, 0x1510, 0x1528, 0x1540, 0x1558, 0x1564, 0x157c, 0x1594, 0x15ac, 0x15c4, 0x15dc, 0x15f4, 0x160c,
    0x1624,
];
type Bank = HashMap<usize, Vec<i16>>;
static BANK: OnceLock<Bank> = OnceLock::new();
static FILE: AtomicUsize = AtomicUsize::new(0);
static CURRENT: Mutex<Option<Playback<'static>>> = Mutex::new(None);

fn read_bank(root: &Path) -> Bank {
    let mut bank = Bank::new();
    let path = root.join("voices").join(format!("{SALOON:016x}"));
    for id in OFFSETS {
        let Ok(mut wav) = hound::WavReader::open(path.join(format!("{id:04x}.wav"))) else { continue };
        let s = wav.spec();
        if s.channels != 1
            || s.sample_rate != 44100
            || s.bits_per_sample != 16
            || s.sample_format != hound::SampleFormat::Int
            || !(1..=44100 * 10).contains(&wav.duration())
        {
            continue;
        }
        if let Ok(data) = wav.samples::<i16>().collect::<Result<Vec<_>, _>>() {
            if !data.is_empty() {
                bank.insert(id, data);
            }
        }
    }
    bank
}
pub fn load() {
    let bank = BANK.get_or_init(|| read_bank(crate::paths::user_dir()));
    eprintln!("[voices] Dryfield Saloon {}/29 loaded, enabled={}", bank.len(), settings::flag(Id::CutsceneVoices));
}
pub fn installed() -> bool {
    BANK.get().is_some_and(|b| !b.is_empty())
}

// pc_cap_translate sees the original hash before relocation. Its font
// replacement appends glyph data without moving the sequence records.
pub fn forget(ptr: *const u8) {
    let _ = FILE.compare_exchange(ptr as usize, 0, Ordering::Relaxed, Ordering::Relaxed);
}
pub fn register(ptr: *const u8, hash: u64) {
    if hash == SALOON && installed() {
        FILE.store(ptr as usize, Ordering::Relaxed);
    }
}

struct Playback<'a> {
    id: usize,
    pcm: &'a [i16],
    pos: usize,
    last: usize,
    stalled: u16,
    held: u16,
}
impl<'a> Playback<'a> {
    fn new(id: usize, pcm: &'a [i16]) -> Self {
        Self { id, pcm, pos: 0, last: 0, stalled: 0, held: 0 }
    }
    fn hold(&mut self) -> bool {
        if self.pos >= self.pcm.len() {
            return false;
        }
        self.stalled = if self.pos == self.last { self.stalled + 1 } else { 0 };
        self.last = self.pos;
        self.held += 1;
        // Loss of the output device or a stalled callback must never lock the scene.
        self.stalled < 15 && self.held < 360
    }
    fn render(&mut self, frames: &mut [(i16, i16)]) {
        for ((l, r), &sample) in frames.iter_mut().zip(&self.pcm[self.pos..]) {
            // Ease the background down during speech. Leave master volume to the device.
            let ramp = self.pos.min(self.pcm.len() - self.pos).min(2205) as i32;
            let add = |x: i16| {
                let y = i32::from(x) * (6615 - ramp) / 6615 + i32::from(sample) * 5 / 4;
                y.clamp(-32768, 32767) as i16
            };
            *l = add(*l);
            *r = add(*r);
            self.pos += 1;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_voice_begin(file: usize, record: usize) {
    if file == 0 || file != FILE.load(Ordering::Relaxed) {
        return;
    }
    let id = record.wrapping_sub(file);
    let Some(samples) = BANK.get().and_then(|bank| bank.get(&id)) else { return };
    let _guard = irq::guard();
    if !settings::flag(Id::CutsceneVoices) || !spu::has_output() {
        return;
    }
    if let Ok(mut slot) = CURRENT.lock() {
        *slot = Some(Playback::new(id, samples));
        eprintln!("[voices] start {id:04x} {}ms", samples.len() * 1000 / 44100);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_voice_hold() -> i32 {
    let _guard = irq::guard();
    let Ok(mut slot) = CURRENT.lock() else { return 0 };
    let Some(p) = slot.as_mut() else { return 0 };
    i32::from(settings::flag(Id::CutsceneVoices) && p.hold())
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_voice_stop() {
    let _guard = irq::guard();
    if let Ok(mut slot) = CURRENT.lock() {
        if let Some(p) = slot.take() {
            eprintln!("[voices] stop {:04x} {}/{} samples, {} extra ticks", p.id, p.pos, p.pcm.len(), p.held);
        }
    }
}

pub fn mix(frames: &mut [(i16, i16)]) {
    // Never wait for a game-thread lock on the audio thread.
    let Ok(mut slot) = CURRENT.try_lock() else { return };
    if let Some(p) = slot.as_mut() {
        if settings::flag(Id::CutsceneVoices) {
            p.render(frames);
        } else {
            *slot = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stalled_device_releases_caption() {
        let mut p = Playback::new(1, &[5; 1000]);
        assert!(p.hold());
        assert!((0..15).any(|_| !p.hold()));
    }
    #[test]
    fn no_overrun_or_wrap() {
        let mut p = Playback::new(1, &[20000, -20000]);
        let mut frames = [(30000, 30000), (-30000, -30000), (21, 22)];
        p.render(&mut frames);
        assert_eq!(frames, [(32767, 32767), (-32768, -32768), (21, 22)]);
        assert!(!p.hold());
    }
    #[test]
    #[ignore = "requires local disc extract and audition pack"]
    fn saloon_records() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let bytes = std::fs::read(root.join("build/saloon.cap")).unwrap();
        let cap = crate::mods::dialogue::Cap::new(&bytes).unwrap();
        assert_eq!(cap.hash(), SALOON);
        let word = |n| u32::from_le_bytes(bytes[n..n + 4].try_into().unwrap()) as usize;
        let first = word(word(16) + 4 + 7 * 4) + 12;
        let records = (first..)
            .step_by(12)
            .take_while(|&n| word(n + 8) != 0xffffffff)
            .filter(|&n| bytes[n + 1] & 128 == 0 && bytes[n + 2] > 0)
            .collect::<Vec<_>>();
        assert_eq!(records, OFFSETS);
        let clips = read_bank(&root);
        assert_eq!(clips.len(), 29);
        for id in records {
            assert_eq!(bytes[id + 4] & 1, 1);
            let mut p = Playback::new(id, &clips[&id]);
            let mut audio = vec![(0, 0); 1470];
            let mut ticks = bytes[id + 2] as usize;
            let mut audible = false;
            while ticks > 0 {
                audio.fill((0, 0));
                p.render(&mut audio);
                audible |= audio.iter().any(|&(l, r)| l != 0 && l == r);
                if ticks != 1 || !p.hold() {
                    ticks -= 1
                }
            }
            assert!(audible);
            assert_eq!(p.pos, p.pcm.len());
            println!("{id:04x} held {}", p.held);
        }
    }
}

//! Casual tracking. A single worker owns rc_client. The
//! interrupt handler only copies guest memory at a genuine vertical blank.
mod badges;
mod client;
pub mod credentials;
pub(crate) mod cue;
mod hash;
pub mod overlay;

use client::{Client, Event};
use std::{
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const RAM: usize = 0x20_0000;
const SCRATCH: usize = 0x400;
const DEPTH: usize = 8;
const WAIT: Duration = Duration::from_secs(30);
const INACTIVE: &str = "Tracking unavailable";

struct Frames {
    slots: [Mutex<Box<[u8]>>; DEPTH],
    sent: AtomicUsize,
    taken: AtomicUsize,
    missed: AtomicBool,
}

impl Frames {
    fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| Mutex::new(vec![0; RAM + SCRATCH].into_boxed_slice())),
            sent: AtomicUsize::new(0),
            taken: AtomicUsize::new(0),
            missed: AtomicBool::new(false),
        }
    }

    // Single producer. No waiting on the network, renderer or worker.
    fn put(&self, write: impl FnOnce(&mut [u8])) {
        let index = self.sent.load(Ordering::Relaxed);
        if index.wrapping_sub(self.taken.load(Ordering::Acquire)) < DEPTH
            && let Ok(mut buf) = self.slots[index % DEPTH].try_lock()
        {
            write(&mut buf);
            drop(buf);
            self.sent.store(index.wrapping_add(1), Ordering::Release);
            return;
        }
        self.missed.store(true, Ordering::Release);
    }

    // Single consumer. Swap allocations so a slow rc_client never pins a slot.
    fn take(&self, output: &mut Box<[u8]>) -> bool {
        let n = self.taken.load(Ordering::Relaxed);
        if self.sent.load(Ordering::Acquire) == n {
            return false;
        }
        let Ok(mut buf) = self.slots[n % DEPTH].lock() else { return false };
        std::mem::swap(output, &mut buf);
        drop(buf);
        self.taken.store(n.wrapping_add(1), Ordering::Release);
        true
    }
}

static FRAMES: OnceLock<Frames> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static DISC: AtomicUsize = AtomicUsize::new(0);
static PENDING: AtomicUsize = AtomicUsize::new(0);

// Give a just-earned unlock a short window to finish on a normal exit.
// Do not hold up shutdown indefinitely on a lost connection.
pub fn flush_awards() {
    let start = Instant::now();
    while ACTIVE.load(Ordering::Acquire) && PENDING.load(Ordering::Acquire) != 0 {
        if start.elapsed() >= Duration::from_secs(3) {
            eprintln!("pe2: RA Casual: closing with unconfirmed awards");
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
}

pub fn inserted(disc: usize) {
    DISC.store(disc, Ordering::Release);
}

pub fn vblank() {
    if !ACTIVE.load(Ordering::Acquire) {
        return;
    }
    if let Some(frames) = FRAMES.get() {
        frames.put(|dst| {
            // SAFETY: pc_boot_load has mapped these two regions for the
            // lifetime of the game. IRQ delivery suspends the game thread
            // and serializes other callbacks. Never hand live RAM to HTTP.
            unsafe {
                std::ptr::copy_nonoverlapping(0x8000_0000usize as *const u8, dst.as_mut_ptr(), RAM);
                std::ptr::copy_nonoverlapping(0x1f80_0000usize as *const u8, dst.as_mut_ptr().add(RAM), SCRATCH);
            }
        });
    }
}

fn login(client: &mut Client, user: &str, secret: &str, token: bool) -> Result<(String, String), String> {
    let begin = Instant::now();
    client.login(user, secret, token);
    while begin.elapsed() < WAIT {
        for event in client.tick(None) {
            match event {
                Event::Login(name, token) => return Ok((name, token)),
                Event::Error(message) => return Err(message),
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err("Sign-in timed out. Check your connection.".into())
}

// Invoked only on the launcher's login worker.
pub fn authenticate(user: &str, password: &str) -> Result<(String, String), String> {
    login(&mut Client::new()?, user, password, false)
}

pub fn start(images: &[PathBuf]) {
    if crate::config::get().general.retroachievements != Some(true) {
        return;
    }
    let discs = images.to_vec();
    let worker = thread::Builder::new().name("ra-casual".into()).spawn(move || {
        let result = run(&discs);
        ACTIVE.store(false, Ordering::Release);
        if let Err(message) = result {
            eprintln!("pe2: RA Casual inactive: {message}");
            overlay::show(INACTIVE, &message, false);
        }
    });
    if worker.is_err() {
        overlay::show(INACTIVE, "Could not start the tracking thread.", false);
    }
}

fn identify(discs: &[PathBuf], index: usize) -> Result<String, String> {
    let path = discs.get(index).ok_or("No disc inserted.")?;
    hash::identify(path).map_err(|_| "Could not identify the inserted PlayStation disc.".to_owned())
}

fn display_event(event: Event, earned: &mut u32) -> Result<(), String> {
    match event {
        Event::Error(message) => return Err(message),
        Event::Pending(id, badge) => {
            PENDING.fetch_add(1, Ordering::Release);
            badges::prepare(id, badge);
        }
        Event::Awarded(..) | Event::Duplicate | Event::Unsaved => {
            let _ = PENDING.try_update(Ordering::AcqRel, Ordering::Relaxed, |n| n.checked_sub(1));
            if matches!(event, Event::Unsaved) {
                eprintln!("pe2: RA Casual: could not confirm an award");
                overlay::show("Unlock not confirmed", "Check your account.", false);
            } else {
                *earned += 1;
                if let Event::Awarded(name, description, points, id) = event {
                    eprintln!("pe2: RA Casual: award confirmed");
                    badges::confirmed(id, name, description, points);
                }
            }
        }
        Event::Notice(text) => overlay::show("Tracking notice", &text, false),
        Event::Retrying => overlay::show("Retrying unlock", "Keep the game open while we reconnect.", false),
        // Each saved achievement already gets a separate confirmation.
        Event::Synced | Event::Loaded(..) | Event::Login(..) | Event::MediaChanged => {}
    }
    Ok(())
}

fn wait_for_set(client: &mut Client, change: bool, earned: &mut u32) -> Result<Option<(String, u32)>, String> {
    let since = Instant::now();
    while since.elapsed() < WAIT * 2 {
        let mut done = false;
        for event in client.tick(None) {
            match event {
                Event::Loaded(_, _, 0) => return Err("Game recognized, but no core achievements loaded.".into()),
                Event::Loaded(title, count, total) if !change => {
                    *earned = count;
                    return Ok(Some((title, total)));
                }
                Event::MediaChanged if change => done = true,
                other => display_event(other, earned)?,
            }
        }
        if done {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(15));
    }
    Err("Game identification timed out. Check your connection.".into())
}

fn run(discs: &[PathBuf]) -> Result<(), String> {
    let (user, token) = credentials::read()?.ok_or("Sign in under Settings → General to enable tracking.")?;
    let mut client = Client::new()?;
    let mut disc = DISC.load(Ordering::Acquire);
    let first_hash = identify(discs, disc)?;
    login(&mut client, &user, &token, true)?;
    drop(token);
    client.load(&first_hash);
    let mut earned = 0;
    let (title, total) = wait_for_set(&mut client, false, &mut earned)?.ok_or("Missing achievement set.")?;
    eprintln!("pe2: RA Casual: disc {} recognized, {earned}/{total} achievements earned", disc + 1);

    let frames = FRAMES.get_or_init(Frames::new);
    let mut ram = vec![0; RAM + SCRATCH].into_boxed_slice();
    let mut announce = true;
    ACTIVE.store(true, Ordering::Release);
    let mut last = Instant::now();
    loop {
        let next = DISC.load(Ordering::Acquire);
        if next != disc {
            ACTIVE.store(false, Ordering::Release);
            client.change_media(&identify(discs, next)?);
            wait_for_set(&mut client, true, &mut earned)?;
            disc = next;
            while frames.take(&mut ram) {}
            frames.missed.store(false, Ordering::Release);
            announce = true;
            ACTIVE.store(true, Ordering::Release);
            continue;
        }
        if frames.missed.swap(false, Ordering::AcqRel) {
            return Err("Tracking fell behind. Restart the game to retry.".into());
        }
        let got = frames.take(&mut ram);
        if !got && last.elapsed() < Duration::from_millis(100) {
            thread::sleep(Duration::from_millis(3));
            continue;
        }
        let events = client.tick(got.then_some(&ram[..]));
        last = Instant::now();
        if got && announce {
            eprintln!("pe2: RA Casual: tracking disc {} with account awards enabled", disc + 1);
            overlay::show(&title, &format!("Casual  •  Disc {}  •  {earned} / {total} earned", disc + 1), true);
            announce = false;
        }
        for event in events {
            display_event(event, &mut earned)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_preserve_order_and_do_not_overwrite_when_full() {
        let pool = Frames::new();
        let mut output = vec![0; RAM + SCRATCH].into_boxed_slice();
        for round in 0..3 {
            for i in 0..DEPTH {
                pool.put(|mem| {
                    mem[RAM - 1] = (round * DEPTH + i) as u8;
                    mem[RAM + SCRATCH - 1] = 123;
                });
            }
            pool.put(|_| panic!("must not overwrite"));
            assert!(pool.missed.swap(false, Ordering::AcqRel));
            for i in 0..DEPTH {
                assert!(pool.take(&mut output));
                assert_eq!(output[RAM - 1], (round * DEPTH + i) as u8);
                assert_eq!(output[RAM + SCRATCH - 1], 123);
            }
            assert!(!pool.take(&mut output));
        }
    }

    #[test]
    fn disabled_frames_never_read_game_memory() {
        vblank();
        assert!(FRAMES.get().is_none());
    }
}

//! Game controllers (Xbox, DualShock 4/5 and others, through gilrs, or
//! XInput on Wine/Proton or where gilrs cannot start; a DualSense through
//! its own reports when it can be), read on their own thread into the state
//! the controller emulation picks up.
//!
//! The controller pe2.toml's [input] controller names drives port 1 while it
//! is connected; otherwise the only one connected does, or of several the
//! one last used (see Picker). Its buttons map as [input.gamepad] says
//! (by default by position: south = Cross, east = Circle, west = Square,
//! north = Triangle, bumpers = L1/R1, triggers = L2/R2, back = Select,
//! stick clicks = L3/R3; see controls.rs), and its sticks become the
//! DualShock's. [input] vibration = false turns rumble off.

use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use gilrs::ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder, Replay, Ticks};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs};

use crate::xinput::{Pad, XInput};

pub(crate) mod menu;

/// Buttons held on the controller, PSX bit layout (1 = pressed).
pub static BUTTONS: AtomicU16 = AtomicU16::new(0);
/// Stick positions in DualShock wire order (right X, right Y, left X,
/// left Y), one byte each, 0x00 = left/up, 0x80 = centre, 0xFF = right/down.
pub static STICKS: AtomicU32 = AtomicU32::new(0x8080_8080);
/// True while a controller is connected.
pub static CONNECTED: AtomicBool = AtomicBool::new(false);
/// Requested vibration: large motor strength (0-255) in bits 8-15, small
/// motor on in bit 0.
static RUMBLE: AtomicU32 = AtomicU32::new(0);
/// True while port 1 reads the native DualSense: its motors get the requests.
static NATIVE_ACTIVE: AtomicBool = AtomicBool::new(false);

// Each game refresh renews a short motor lease. If frames stop, the native
// writer brakes independently instead of repeating a stale request forever.
pub fn request_rumble(want: u32) {
    let previous = RUMBLE.swap(want, Ordering::SeqCst);
    if (want | previous) != 0 && NATIVE_ACTIVE.load(Ordering::SeqCst) {
        crate::dualsense::rumble::game(rumble_wanted());
    }
}

/// A stick axis (-1.0..1.0, up positive for Y) as a DualShock byte.
fn axis_byte(v: f32, invert: bool) -> u8 {
    let v = if invert { -v } else { v };
    (v.clamp(-1.0, 1.0) * 127.5 + 127.5).round() as u8
}

/// A stick's position (x, y) from a round range onto the square one the
/// game expects, keeping its direction: pushed fully in any direction, the
/// larger axis reaches the edge. Modern sticks stop on a circle, so a full
/// diagonal gave each axis only 0.71; the game takes a dead zone off each
/// axis and runs above 29/32 of a full push, and diagonals fell just short
/// of it (Aya walked).
fn square(x: f32, y: f32) -> (f32, f32) {
    let larger = x.abs().max(y.abs());
    if larger < f32::EPSILON {
        return (x, y);
    }
    let scale = x.hypot(y).min(1.0) / larger;
    ((x * scale).clamp(-1.0, 1.0), (y * scale).clamp(-1.0, 1.0))
}

/// How far the left stick goes before the player walks and runs, with
/// modern movement: pe2.toml's [input] stick_walk and stick_run, in parts of
/// its travel. The game's own points are about 0.4 and 0.92 straight, and
/// nearer on the diagonals.
#[derive(Clone, Copy, Debug)]
struct WalkRun {
    walk: f32,
    run: f32,
}

impl WalkRun {
    /// None with neither set (or 0): the stick as the game reads it.
    fn new(walk: Option<i64>, run: Option<i64>) -> Option<WalkRun> {
        let (walk, run) = (walk.filter(|&v| v > 0), run.filter(|&v| v > 0));
        if walk.is_none() && run.is_none() {
            return None;
        }
        let walk = walk.unwrap_or(40).clamp(10, 60);
        let run = run.unwrap_or(92).clamp(walk + 10, 95);
        Some(WalkRun { walk: walk as f32 / 100.0, run: run as f32 / 100.0 })
    }

    /// The left stick (x, y) as one the game walks and runs with from these
    /// points, the same in every direction. `dead` is the dead zone already
    /// taken off it.
    fn apply(self, x: f32, y: f32, dead: f32) -> (f32, f32) {
        // What the game (pad_input.c) compares, in parts of its full scale:
        // the larger axis with 1/4 to walk, the length with 29/32 to run.
        const WALKS: f32 = 0.27;
        const STILL_WALKS: f32 = 0.89;
        const RUNS: f32 = 0.93;
        let length = x.hypot(y);
        let travel = dead + length.min(1.0) * (1.0 - dead);
        if length < f32::EPSILON || travel < self.walk {
            return (0.0, 0.0);
        }
        let (x, y) = (x / length, y / length);
        let larger = x.abs().max(y.abs());
        let between = |from: f32, to: f32, a: f32, b: f32| a + (b - a) * ((travel - from) / (to - from)).min(1.0);
        let wanted = if travel < self.run {
            between(self.walk, self.run, WALKS / larger, STILL_WALKS)
        } else {
            between(self.run, 1.0, RUNS, 1.0 / larger)
        };
        // The game takes 24 of a byte's 127 steps off each axis first.
        let axis = |v: f32| if v == 0.0 { 0.0 } else { v.signum() * ((24.5 + v.abs() * 102.5) / 127.5).min(1.0) };
        (axis(x * wanted), axis(y * wanted))
    }
}

// Latest controller-library sample, before square mapping. For diagnostics only.
static TANK_SAMPLE: AtomicU32 = AtomicU32::new(0x8080);

fn tank_decision(x: i32, y: i32, was_running: bool, limits: (i32, i32)) -> bool {
    if y >= -2048 {
        return false;
    }
    // Square mapping puts post-gilrs radial travel on the larger axis.
    // Undo the game's 24-unit dead zone approximately for the threshold.
    let extent = x.abs().max(y.abs()).min(4096);
    let limit = if was_running { limits.1 } else { limits.0 };
    y < -3712 || (limit > 0 && (extent * 104 + 24 * 4096) * 100 >= limit * 128 * 4096)
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_tank_run(x: i32, y: i32, eligible: i32) -> i32 {
    static LAST: AtomicU32 = AtomicU32::new(0);
    static RUN: AtomicBool = AtomicBool::new(false);
    static LIMITS: std::sync::OnceLock<(i32, i32)> = std::sync::OnceLock::new();
    if eligible == 0 {
        RUN.store(false, Ordering::Relaxed);
        LAST.store(0, Ordering::Relaxed);
        return 0;
    }
    let _guard = crate::runtime::irq::guard();
    let limits = *LIMITS.get_or_init(|| {
        let text = std::fs::read_to_string(crate::paths::user_file("tank-run.txt")).unwrap_or_default();
        let mut it = text.split_whitespace().filter_map(|s| s.parse::<i32>().ok());
        let v = match (it.next(), it.next()) {
            (Some(0), Some(0)) => (0, 0),
            (Some(a), Some(b)) if (70..=100).contains(&a) && (60..=a).contains(&b) => (a, b),
            _ => (90, 85),
        };
        eprintln!("[tank1] enter={} hold={} units=percent", v.0, v.1);
        v
    });
    let now = tank_decision(x, y, RUN.load(Ordering::Relaxed), limits);
    RUN.store(now, Ordering::Relaxed);
    let axes = (x as u16 as u32) | ((y as u16 as u32) << 16);
    if LAST.swap(axes, Ordering::Relaxed) != axes {
        let [a, b, _, _] = TANK_SAMPLE.load(Ordering::Relaxed).to_le_bytes();
        let stock = if y < -3712 {
            "run"
        } else if y < -2048 {
            "walk"
        } else if y > 2048 {
            "back"
        } else if x.abs() > 2048 {
            "turn"
        } else {
            "idle"
        };
        let adjusted = if now { "run" } else { stock };
        eprintln!("[tank1] sample={a},{b} game={x},{y} stock={stock} adjusted={adjusted}");
    }
    now as i32
}

/// Both sticks in DualShock wire order (see STICKS). `left` gives the left
/// one's travel its walk and run points, with the dead zone taken off it.
fn stick_bytes(value: impl Fn(Axis) -> f32, left: Option<(WalkRun, f32)>) -> u32 {
    // The 16:9 view looks up or down with it too (present.rs).
    crate::present::LOOK_STICK.store(value(Axis::RightStickY).to_bits(), std::sync::atomic::Ordering::Relaxed);
    let (rx, ry) = square(value(Axis::RightStickX), value(Axis::RightStickY));
    let (lx, ly) = (value(Axis::LeftStickX), value(Axis::LeftStickY));
    TANK_SAMPLE.store(u32::from_le_bytes([axis_byte(lx, false), axis_byte(ly, true), 0, 0]), Ordering::Relaxed);
    let (lx, ly) = match left {
        Some((points, dead)) => points.apply(lx, ly, dead),
        None => square(lx, ly),
    };
    u32::from_le_bytes([axis_byte(rx, false), axis_byte(ry, true), axis_byte(lx, false), axis_byte(ly, true)])
}

/// How far L2 and R2 go before they count as pressed, in percent of their
/// travel, unless pe2.toml's [input] trigger_press says otherwise: a light
/// press, as the game was made for plain buttons (#48).
pub const TRIGGER_PRESS: i64 = 15;

/// An analog trigger (L2, R2) read as the button it is to the game. gilrs
/// calls it pressed from 0.75 of its travel, and that limit is left alone:
/// it holds for every axis mapped to a button, and some rest halfway (the
/// d-pads of many pads, the two triggers some share), where a lower one
/// would keep them pressed.
#[derive(Clone, Copy, Default)]
struct Trigger {
    /// Whether it rests at 0, by the first value it moved to: an axis that
    /// rests halfway starts there. None until it moves.
    rests_at_zero: Option<bool>,
    pressed: bool,
}

impl Trigger {
    /// One known to rest at 0 (XInput's).
    const AT_ZERO: Trigger = Trigger { rests_at_zero: Some(true), pressed: false };
    /// How far it goes back below the limit before it counts as released.
    const SLACK: f32 = 0.05;

    /// Takes how far it is pulled now (0.0..1.0), `limit` being where a
    /// press starts; returns known().
    fn update(&mut self, travel: f32, limit: f32) -> Option<bool> {
        if travel > 0.0 {
            self.rests_at_zero.get_or_insert(!(0.35..=0.65).contains(&travel));
        }
        self.pressed = travel >= if self.pressed { limit - Self::SLACK } else { limit };
        self.known()
    }

    /// Whether it is pressed. None for one not known to rest at 0: gilrs's
    /// own limit decides for it.
    fn known(&self) -> Option<bool> {
        (self.rests_at_zero == Some(true)).then_some(self.pressed)
    }
}

/// How far `b` of `pad` is pulled, with the dead zone gilrs took off put back.
fn travel(pad: &gilrs::Gamepad, b: Button) -> f32 {
    let value = pad.button_data(b).map_or(0.0, |d| d.value());
    let dead = pad.button_code(b).and_then(|code| pad.deadzone(code)).unwrap_or(0.0);
    if value > 0.0 { dead + value * (1.0 - dead) } else { 0.0 }
}

/// `b` by what its trigger says, when it is one and that is known.
fn by_trigger(b: Button, triggers: [Option<bool>; 2]) -> Option<bool> {
    match b {
        Button::LeftTrigger2 => triggers[0],
        Button::RightTrigger2 => triggers[1],
        _ => None,
    }
}

pub fn start() {
    std::thread::Builder::new().name("gamepad".into()).spawn(run).expect("spawn gamepad thread");
}

/// A connected controller, as the launcher lists it and pe2.toml names it.
#[derive(Clone, Debug, PartialEq)]
pub struct PadInfo {
    /// gilrs's id, or the XInput slot.
    pub id: usize,
    pub name: String,
    /// A DualSense, which dualsense.rs may be reading as well.
    pub dualsense: bool,
}

/// The native HID reader exposes one pad without a gilrs id. When two
/// Sony pads are connected, keep both numbered devices on the same backend.
pub fn separate_sony_pads(pads: &[PadInfo]) -> bool {
    pads.iter().filter(|p| p.dualsense).nth(1).is_some()
}

/// gilrs's connected controllers, those of the same name told apart. Asks
/// Windows about each one: for when they change, not for every frame.
pub fn connected_pads(gilrs: &Gilrs, extended_ds4: bool) -> Vec<PadInfo> {
    let mut ds4_ids = Vec::new();
    let mut pads: Vec<PadInfo> = gilrs
        .gamepads()
        .filter(|(id, g)| {
            if matches!((g.vendor_id(), g.product_id()), (Some(0x054c), Some(0x05c4 | 0x09cc))) {
                ds4_ids.push(usize::from(*id));
            }
            usable(g)
        })
        .map(|(id, g)| PadInfo {
            id: id.into(),
            name: g.name().to_string(),
            dualsense: matches!((g.vendor_id(), g.product_id()), (Some(0x054c), Some(0x0ce6 | 0x0df2)))
                || crate::dualsense::controller_name(g.name()) == crate::dualsense::NAME,
        })
        .collect();
    if extended_ds4 {
        bind_ds4(&mut pads, &ds4_ids);
    }
    number_names(&mut pads);
    pads
}

// Substitute the silent gilrs device in place so existing saved names
// still work. Never guess which of two controllers owns the HID report.
pub(crate) const DS4_ID: usize = usize::MAX;

fn bind_ds4(pads: &mut Vec<PadInfo>, ids: &[usize]) {
    if ids.len() > 1 {
        return;
    }
    if let Some(p) = pads.iter_mut().find(|p| ids.contains(&p.id)) {
        p.id = DS4_ID;
    } else {
        pads.push(PadInfo { id: DS4_ID, name: "DualShock 4".into(), dualsense: false });
    }
}

#[test]
fn extended_ds4_preserves_names_and_other_pads() {
    let pad = |id| PadInfo { id, name: format!("controller {id}"), dualsense: false };
    let mut pads = vec![pad(0), pad(1)];
    bind_ds4(&mut pads, &[0, 1]);
    assert_eq!(pads, [pad(0), pad(1)]);
    bind_ds4(&mut pads, &[1]);
    assert_eq!(pads.len(), 2);
    assert_eq!(pads[0], pad(0));
    assert_eq!(pads[1].name, "controller 1");
    assert_eq!(pads[1].id, DS4_ID);
    let mut picker = Picker::default();
    picker.used(Source::Pad(DS4_ID));
    assert_eq!(picker.pick(Some("controller 0"), NativeState::Off, &pads), Some(Source::Pad(0)));
    assert_eq!(picker.pick(Some("controller 1"), NativeState::Off, &pads), Some(Source::Pad(DS4_ID)));
    let mut empty = Vec::new();
    bind_ds4(&mut empty, &[]);
    assert_eq!(empty[0].name, "DualShock 4");
}

/// Whether it has what playing takes. Windows also lists devices that are no
/// controllers (some keyboards' and mice's extra interfaces).
fn usable(pad: &gilrs::Gamepad) -> bool {
    pad.button_code(Button::South).is_some()
        && (pad.button_code(Button::DPadUp).is_some()
            || [Axis::LeftStickX, Axis::DPadX].iter().any(|&a| pad.axis_code(a).is_some()))
}

/// The first of a name keeps it; the next ones become "name #2", "name #3".
fn number_names(pads: &mut [PadInfo]) {
    let raw: Vec<String> = pads.iter().map(|p| p.name.clone()).collect();
    for (i, pad) in pads.iter_mut().enumerate() {
        let before = raw[..i].iter().filter(|n| **n == raw[i]).count();
        if before > 0 {
            pad.name = format!("{} #{}", raw[i], before + 1);
        }
    }
}

/// What port 1 can read: the native DualSense, or a PadInfo's id.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Native,
    Pad(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum NativeState {
    /// Not in use, or silent for a while: a DualSense is read through gilrs.
    Off,
    Live,
    /// Its reports just stopped. gilrs may not know yet and still have
    /// buttons held, so the DualSense is not read there either.
    Lost,
}

/// Chooses the controller for port 1. A DualSense read natively shows up in
/// gilrs too: there it is the same controller, never a second one.
#[derive(Default)]
struct Picker {
    /// Those used since the start, the last one last.
    used: Vec<Source>,
    /// The name of the one last used before that (controller_history).
    before: Option<String>,
    active: Option<Source>,
}

impl Picker {
    fn used(&mut self, source: Source) {
        self.used.retain(|&s| s != source);
        self.used.push(source);
    }

    /// The chosen controller while connected, else the one last used of
    /// those connected, now or before the start, else the one already read,
    /// else the first.
    fn pick(&mut self, wanted: Option<&str>, native: NativeState, pads: &[PadInfo]) -> Option<Source> {
        let dualsense = |id: usize| pads.iter().any(|p| p.id == id && p.dualsense);
        // The DualSense keeps its place as its reading changes hands.
        let first = pads.iter().find(|p| p.dualsense).map(|p| Source::Pad(p.id));
        for s in self.used.iter_mut().chain(self.active.as_mut()) {
            match (*s, native, first) {
                (Source::Pad(id), NativeState::Live, _) if dualsense(id) => *s = Source::Native,
                (Source::Native, NativeState::Off, Some(pad)) => *s = pad,
                _ => {}
            }
        }
        let current = |p: &PadInfo| match native {
            _ if !p.dualsense => Some(Source::Pad(p.id)),
            NativeState::Off => Some(Source::Pad(p.id)),
            NativeState::Live => Some(Source::Native),
            NativeState::Lost => None,
        };
        let live = (native == NativeState::Live).then_some(Source::Native);
        let connected = |s: Source| s == Source::Native && live.is_some() || pads.iter().any(|p| current(p) == Some(s));
        let named = |name: &str| {
            if name == crate::dualsense::NAME {
                let any = |p: &&PadInfo| p.dualsense || crate::dualsense::controller_name(&p.name) == name;
                return live.or_else(|| pads.iter().find(any).and_then(current));
            }
            let pad = pads.iter().find(|p| p.name == name)?;
            // Of several DualSenses, the very one named.
            let several = pad.dualsense && separate_sony_pads(pads);
            if several { Some(Source::Pad(pad.id)) } else { current(pad) }
        };
        self.active = wanted
            .and_then(named)
            .or_else(|| self.used.iter().rev().copied().find(|&s| connected(s)))
            .or_else(|| self.before.as_deref().and_then(named))
            .or(self.active.filter(|&s| connected(s)))
            .or_else(|| pads.iter().find_map(current))
            .or(live);
        self.active
    }
}

const STICKS_READ: [Axis; 4] = [Axis::LeftStickX, Axis::LeftStickY, Axis::RightStickX, Axis::RightStickY];

/// Tells a stick being pushed from one that drifts or an axis that rests at
/// its end: each axis counts once it goes from near the centre to well off it.
#[derive(Clone, Copy, Default)]
pub(crate) struct StickUse([bool; 4]);

impl StickUse {
    /// Takes the axes (None: not known yet); returns whether one was pushed.
    pub(crate) fn update(&mut self, value: impl Fn(Axis) -> Option<f32>) -> bool {
        let mut pushed = false;
        for (centred, axis) in self.0.iter_mut().zip(STICKS_READ) {
            match value(axis).map(f32::abs) {
                Some(v) if v < 0.3 => *centred = true,
                Some(v) if v > 0.6 => pushed |= std::mem::take(centred),
                _ => {}
            }
        }
        pushed
    }
}

/// Decides when port 1's controller goes into controller_history: once used,
/// and port 1's for a second. A tool that shows one controller as two has
/// both used at once, which would have it written at every press.
struct History {
    active: Option<Source>,
    since: Instant,
    used: bool,
}

impl History {
    const SETTLED: Duration = Duration::from_secs(1);

    /// `used`: the active one was, since the last time. Returns whether to
    /// remember it now.
    fn update(&mut self, active: Option<Source>, used: bool, now: Instant) -> bool {
        if active != self.active {
            *self = History { active, since: now, used: false };
        }
        self.used |= used && active.is_some();
        let settled = now.duration_since(self.since) >= Self::SETTLED;
        settled && std::mem::take(&mut self.used)
    }
}

/// The DualSense's own reports (dualsense.rs). Its reader looks for one in
/// the background from the first time it is asked, so that waits until there
/// is a DualSense or one is chosen.
struct NativePad {
    on: bool,
    pad: Option<Pad>,
    seen: Option<Instant>,
    triggers: [Trigger; 2],
    sticks: StickUse,
}

impl NativePad {
    /// How long after its last report gilrs may read the DualSense.
    const LOST: Duration = Duration::from_secs(2);

    /// Takes the latest report; returns whether a button went down or a
    /// stick was pushed.
    fn poll(&mut self) -> bool {
        if !self.on {
            return false;
        }
        let now = crate::dualsense::sample();
        let pressed = now.is_some_and(|p| {
            self.sticks.update(|a| Some(p.value(a))) | p.pressed_since(self.pad).next().is_some()
        });
        if now.is_some() {
            self.seen = Some(Instant::now());
        }
        self.pad = now;
        pressed
    }

    fn state(&self) -> NativeState {
        match (self.pad, self.seen) {
            (Some(_), _) => NativeState::Live,
            (None, Some(at)) if at.elapsed() < Self::LOST => NativeState::Lost,
            _ => NativeState::Off,
        }
    }
}

/// gilrs, and what is kept of its controllers.
struct GilrsPads {
    gilrs: Gilrs,
    pads: Vec<PadInfo>,
    ds4: Option<Pad>,
    ds4_triggers: [Trigger; 2],
    ds4_sticks: StickUse,
    /// L2 and R2 of each controller, by id.
    triggers: Vec<[Trigger; 2]>,
    sticks: Vec<StickUse>,
    /// The vibration last set, and on which controller.
    rumble: (u32, Option<usize>),
    effect: Option<Effect>,
}

impl GilrsPads {
    fn new(gilrs: Gilrs) -> GilrsPads {
        let pads = connected_pads(&gilrs, false);
        for p in &pads {
            eprintln!("pe2: input: controller connected: {}", p.name);
        }
        GilrsPads { gilrs, pads, ds4: None, ds4_triggers: [Trigger::AT_ZERO; 2],
            ds4_sticks: StickUse::default(), triggers: Vec::new(), sticks: Vec::new(), rumble: (0, None), effect: None }
    }

    /// Takes the new events; `used` gets the controllers with a button
    /// pressed or a stick pushed.
    fn poll(&mut self, limit: f32, mut used: impl FnMut(&PadInfo)) {
        let mut changed = false;
        let mut pressed: Vec<usize> = Vec::new();
        while let Some(ev) = self.gilrs.next_event() {
            let id = usize::from(ev.id);
            match ev.event {
                EventType::Connected | EventType::Disconnected => {
                    changed = true;
                    if let Some(t) = self.triggers.get_mut(id) {
                        *t = Default::default();
                    }
                    // Back within one poll, it still needs its motors set.
                    if self.rumble.1 == Some(id) {
                        self.rumble = (0, None);
                        self.effect = None;
                    }
                }
                EventType::ButtonPressed(..) => pressed.push(id),
                _ => {}
            }
        }
        let ds4 = crate::dualsense::ds4::sample();
        if changed || ds4.is_some() != self.ds4.is_some() {
            let before = std::mem::replace(&mut self.pads, connected_pads(&self.gilrs, ds4.is_some()));
            for p in self.pads.iter().filter(|p| before.iter().all(|b| b.id != p.id)) {
                eprintln!("pe2: input: controller connected: {}", p.name);
            }
        }
        if let Some(pad) = ds4 {
            let pushed = self.ds4_sticks.update(|a| Some(pad.value(a)));
            if pushed || pad.pressed_since(self.ds4).next().is_some() {
                pressed.push(DS4_ID);
            }
            let (l2, r2) = pad.triggers();
            self.ds4_triggers[0].update(l2, limit);
            self.ds4_triggers[1].update(r2, limit);
        } else if self.ds4.is_some() {
            self.ds4_sticks = StickUse::default();
            self.ds4_triggers = [Trigger::AT_ZERO; 2];
        }
        self.ds4 = ds4;
        // All of them, for how a trigger rests to be known once it is read.
        for (id, pad) in self.gilrs.gamepads() {
            let id = usize::from(id);
            if self.triggers.len() <= id {
                self.triggers.resize(id + 1, Default::default());
                self.sticks.resize(id + 1, Default::default());
            }
            if self.sticks[id].update(|a| pad.axis_data(a).map(|d| d.value())) {
                pressed.push(id);
            }
            for (t, b) in self.triggers[id].iter_mut().zip([Button::LeftTrigger2, Button::RightTrigger2]) {
                t.update(travel(&pad, b), limit);
            }
        }
        for id in pressed {
            if let Some(p) = self.pads.iter().find(|p| p.id == id) {
                used(p);
            }
        }
    }

    fn publish(&self, id: usize, live: &mut menu::Live, points: Option<WalkRun>) {
        if id == DS4_ID {
            return publish_pad(self.ds4, self.ds4_triggers, live, points);
        }
        let pad = self.gilrs.gamepads().find(|(i, _)| usize::from(*i) == id).map(|(_, p)| p);
        let held = self.triggers.get(id).map_or([None; 2], |t| t.map(|t| t.known()));
        let dead = pad.and_then(|p| p.deadzone(p.axis_code(Axis::LeftStickX)?)).unwrap_or(0.0);
        publish(live, points.map(|w| (w, dead)), pad.map(|p| {
            (move |b| by_trigger(b, held).unwrap_or_else(|| p.is_pressed(b)), move |a| p.value(a))
        }));
    }

    /// Sets the vibration of controller `id`, stopping any other's.
    fn set_rumble(&mut self, want: u32, id: Option<usize>) {
        if self.rumble == (want, id) {
            return;
        }
        self.rumble = (want, id);
        self.effect = None;
        let pad = self.gilrs.gamepads().map(|(i, _)| i).find(|&i| Some(usize::from(i)) == id);
        self.effect = pad.and_then(|i| start_rumble(&mut self.gilrs, i, want));
    }
}

/// The same through XInput (see xinput.rs). Polled, with no events: a
/// controller is connected when its slot first reads, and used when one of
/// its buttons goes down or a stick is pushed.
struct XInputPads {
    x: XInput,
    last: [Option<Pad>; 4],
    pads: Vec<PadInfo>,
    triggers: [[Trigger; 2]; 4],
    sticks: [StickUse; 4],
    /// When the empty slots were last tried.
    tried: Option<Instant>,
    rumble: (u32, Option<usize>),
}

impl XInputPads {
    /// How often to try the empty slots: reading one is slow.
    const RETRY: Duration = Duration::from_secs(1);

    fn new(x: XInput) -> XInputPads {
        let triggers = [[Trigger::AT_ZERO; 2]; 4];
        XInputPads { x, last: [None; 4], pads: Vec::new(), triggers, sticks: Default::default(), tried: None, rumble: (0, None) }
    }

    fn poll(&mut self, limit: f32, mut used: impl FnMut(&PadInfo)) {
        let retry = self.tried.is_none_or(|t| t.elapsed() >= Self::RETRY);
        if retry {
            self.tried = Some(Instant::now());
        }
        let before = self.last;
        for slot in 0..4 {
            if before[slot].is_some() || retry {
                self.last[slot] = self.x.read(slot);
            }
        }
        if (0..4).any(|s| before[s].is_some() != self.last[s].is_some()) {
            self.pads = (0..4)
                .filter(|&s| self.last[s].is_some())
                .map(|s| PadInfo { id: s, name: crate::xinput::name(s), dualsense: false })
                .collect();
        }
        for p in &self.pads {
            let Some(pad) = self.last[p.id] else { continue };
            if before[p.id].is_none() {
                eprintln!("pe2: input: controller connected: {}", p.name);
            }
            let pushed = self.sticks[p.id].update(|a| Some(pad.value(a)));
            if pushed || pad.pressed_since(before[p.id]).next().is_some() {
                used(p);
            }
            let (l2, r2) = pad.triggers();
            self.triggers[p.id][0].update(l2, limit);
            self.triggers[p.id][1].update(r2, limit);
        }
    }

    fn set_rumble(&mut self, want: u32, id: Option<usize>) {
        if self.rumble == (want, id) {
            return;
        }
        if let Some(old) = self.rumble.1.filter(|&s| Some(s) != id) {
            self.x.rumble(old, 0, 0);
        }
        if let Some(slot) = id {
            let large = ((want >> 8) & 0xFF) as u16 * 257;
            let small = if want & 1 != 0 { u16::MAX } else { 0 };
            self.x.rumble(slot, large, small);
        }
        self.rumble = (want, id);
    }
}

enum Backend {
    Gilrs(GilrsPads),
    XInput(XInputPads),
    None,
}

impl Backend {
    fn open() -> Backend {
        match crate::xinput::open_controllers() {
            (Some(g), _) => Backend::Gilrs(GilrsPads::new(g)),
            (_, Some(x)) => Backend::XInput(XInputPads::new(x)),
            _ => {
                eprintln!("pe2: input: gilrs and XInput unavailable");
                Backend::None
            }
        }
    }

    fn pads(&self) -> &[PadInfo] {
        match self {
            Backend::Gilrs(g) => &g.pads,
            Backend::XInput(x) => &x.pads,
            Backend::None => &[],
        }
    }

    fn poll(&mut self, limit: f32, used: impl FnMut(&PadInfo)) {
        match self {
            Backend::Gilrs(g) => g.poll(limit, used),
            Backend::XInput(x) => x.poll(limit, used),
            Backend::None => {}
        }
    }

    fn set_rumble(&mut self, want: u32, id: Option<usize>) {
        match self {
            Backend::Gilrs(g) => g.set_rumble(want, id),
            Backend::XInput(x) => x.set_rumble(want, id),
            Backend::None => {}
        }
    }
}

/// Publishes a controller read whole (the native DualSense's, XInput's).
fn publish_pad(pad: Option<Pad>, triggers: [Trigger; 2], live: &mut menu::Live, points: Option<WalkRun>) {
    let held = triggers.map(|t| t.known());
    publish(live, points.map(|w| (w, 0.0)), pad.map(|p| {
        (move |b| by_trigger(b, held).unwrap_or_else(|| p.is_pressed(b)), move |a| p.value(a))
    }));
}

/// Hands the native DualSense's motors over as it starts or stops being
/// port 1's controller.
fn set_native_active(active: bool) {
    // Off first: a request already past the check only gets a short lease.
    if NATIVE_ACTIVE.swap(active, Ordering::SeqCst) && !active {
        crate::dualsense::rumble::game(0);
    }
}

fn run() {
    let use_native = menu::LIVE.lock().unwrap().wanted.as_deref() == Some(crate::dualsense::NAME);
    let mut native = NativePad {
        on: use_native,
        pad: None,
        seen: None,
        triggers: [Trigger::AT_ZERO; 2],
        sticks: StickUse::default(),
    };
    native.poll(); // starts its reader, if chosen, while gilrs loads
    let mut backend = Backend::open();
    if matches!(backend, Backend::None) && !native.on {
        eprintln!("pe2: no controller support; keyboard only");
        return;
    }
    let before = crate::controller_history::last().map(|n| crate::dualsense::controller_name(&n).to_string());
    let mut picker = Picker { before, ..Default::default() };
    let mut history = History { active: None, since: Instant::now(), used: false };
    loop {
        let mut any_used = false;
        native.on |= backend.pads().iter().any(|p| p.dualsense);
        let separate = separate_sony_pads(backend.pads());
        if native.poll() && !separate {
            any_used = true;
            picker.used(Source::Native);
        }
        let state = if separate { NativeState::Off } else { native.state() };
        let limit = menu::LIVE.lock().unwrap().limit();
        backend.poll(limit, |p| {
            if !p.dualsense || state == NativeState::Off {
                any_used = true;
                picker.used(Source::Pad(p.id));
            }
        });
        let (l2, r2) = native.pad.map_or((0.0, 0.0), |p| p.triggers());
        native.triggers[0].update(l2, limit);
        native.triggers[1].update(r2, limit);

        let mut live = menu::LIVE.lock().unwrap();
        let active = picker.pick(live.preference(), state, backend.pads());
        live.refresh(backend.pads(), state, active);
        let points = live.points();
        set_native_active(active == Some(Source::Native));
        let id = match active {
            Some(Source::Pad(id)) => Some(id),
            _ => None,
        };
        match (id, &backend) {
            (Some(id), Backend::Gilrs(g)) => g.publish(id, &mut live, points),
            (Some(id), Backend::XInput(x)) => publish_pad(x.last[id], x.triggers[id], &mut live, points),
            _ => {
                let pad = native.pad.filter(|_| active == Some(Source::Native));
                publish_pad(pad, native.triggers, &mut live, points);
            }
        }
        drop(live);
        let used = any_used && active == picker.used.last().copied();
        if history.update(active, used, Instant::now()) {
            let pad = id.and_then(|id| backend.pads().iter().find(|p| p.id == id));
            crate::controller_history::remember(pad.map_or(crate::dualsense::NAME, |p| p.name.as_str()));
        }
        backend.set_rumble(if id.is_some() { rumble_wanted() } else { 0 }, id);
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// The vibration asked for, unless the setting is off (it may change at
/// any time, from the Option menu).
fn rumble_wanted() -> u32 {
    let vibration = crate::settings::flag(crate::settings::Id::Vibration);
    if vibration { RUMBLE.load(Ordering::SeqCst) } else { 0 }
}

/// Port 1's controller, by its buttons and sticks, or none. `left` as in
/// stick_bytes, for modern movement (which may change at any time, from the
/// Option menu).
fn publish(
    live: &mut menu::Live,
    left: Option<(WalkRun, f32)>,
    pad: Option<(impl Fn(Button) -> bool, impl Fn(Axis) -> f32)>,
) {
    let left = left.filter(|_| crate::controls::modern_movement());
    match pad {
        Some((pressed, value)) => {
            let held = live.sample(pressed);
            let sticks = if held.is_some() { stick_bytes(value, left) } else { 0x8080_8080 };
            BUTTONS.store(held.unwrap_or(0), Ordering::SeqCst);
            STICKS.store(sticks, Ordering::SeqCst);
            CONNECTED.store(true, Ordering::SeqCst);
        }
        None => {
            BUTTONS.store(0, Ordering::SeqCst);
            STICKS.store(0x8080_8080, Ordering::SeqCst);
            CONNECTED.store(false, Ordering::SeqCst);
        }
    }
}

/// Starts a vibration effect for `want` (see RUMBLE); dropping it stops it.
fn start_rumble(gilrs: &mut Gilrs, id: GamepadId, want: u32) -> Option<Effect> {
    let large = ((want >> 8) & 0xFF) as u16;
    let small = want & 1 != 0;
    if large == 0 && !small {
        return None;
    }
    // Plays until replaced; the game turns the motors off itself.
    let scheduling = Replay { play_for: Ticks::from_ms(60_000), ..Default::default() };
    let mut builder = EffectBuilder::new();
    if large != 0 {
        builder.add_effect(BaseEffect {
            kind: BaseEffectType::Strong { magnitude: large * 257 },
            scheduling,
            envelope: Default::default(),
        });
    }
    if small {
        builder.add_effect(BaseEffect {
            kind: BaseEffectType::Weak { magnitude: u16::MAX },
            scheduling,
            envelope: Default::default(),
        });
    }
    let effect = builder.gamepads(&[id]).finish(gilrs).ok()?;
    effect.play().ok()?;
    Some(effect)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game's reading of a stick byte (gameflow.c: centre 0x80, dead
    /// zone 24 raw, then 12 fraction bits).
    fn game_axis(byte: u8) -> i32 {
        let delta = i32::from(byte) - 0x80;
        match delta {
            d if d.abs() <= 24 => 0,
            d if d < 0 => ((d + 24) << 12) / (0x80 - 24),
            d => ((d - 24) << 12) / ((0xFE - 24) - 0x80),
        }
    }

    /// What modern movement does with the left stick pushed `travel` (of
    /// 100) toward `deg`: 0 stands, 1 walks, 2 runs (the fork's pad_input.c).
    fn moves(points: WalkRun, travel: i32, deg: i32, dead: f32) -> i32 {
        let a = (deg as f32).to_radians();
        let r = ((travel as f32 / 100.0 - dead) / (1.0 - dead)).max(0.0);
        let bytes = stick_bytes(
            |axis| match axis {
                Axis::LeftStickX => r * a.cos(),
                Axis::LeftStickY => r * a.sin(),
                _ => 0.0,
            },
            Some((points, dead)),
        )
        .to_le_bytes();
        let (x, y) = (game_axis(bytes[2]), game_axis(bytes[3]));
        if x.abs() < 1024 && y.abs() < 1024 {
            0
        } else if ((x * x + y * y) as f64).sqrt() as i32 > 4096 * 29 / 32 {
            2
        } else {
            1
        }
    }

    /// The player walks and runs from where the settings say, in every
    /// direction, whatever dead zone was taken off.
    #[test]
    fn walks_and_runs_from_the_set_points() {
        for (walk, run) in [(15, 60), (20, 50), (40, 92), (50, 60), (10, 95)] {
            let points = WalkRun::new(Some(walk), Some(run)).unwrap();
            for (deg, dead) in (0..360).step_by(5).flat_map(|d| [(d, 0.0), (d, 0.1)]) {
                for travel in 0..=100 {
                    // Not on the points themselves, for the rounding.
                    if i64::from(travel) == walk || i64::from(travel) == run {
                        continue;
                    }
                    let want = i32::from(i64::from(travel) > walk) + i32::from(i64::from(travel) > run);
                    assert_eq!(moves(points, travel, deg, dead), want, "{points:?}: {travel}% at {deg}, {dead}");
                }
            }
        }
    }

    /// Nothing set leaves the stick alone; one set, or two too close, still
    /// leave room to walk.
    #[test]
    fn walk_and_run_points_are_kept_apart() {
        assert!(WalkRun::new(None, None).is_none() && WalkRun::new(Some(0), Some(0)).is_none());
        for (walk, run) in [(Some(60), Some(20)), (None, Some(30)), (Some(60), None), (Some(900), Some(-5))] {
            let w = WalkRun::new(walk, run).unwrap();
            assert!(w.run - w.walk > 0.09 && w.run <= 0.95, "{w:?}");
        }
    }

    fn presses(limit: f32, travel: &[f32]) -> Vec<Option<bool>> {
        let mut t = Trigger::default();
        travel.iter().map(|&v| t.update(v, limit)).collect()
    }

    /// A trigger is pressed from the limit on, and lets go once below it.
    #[test]
    fn triggers_press_at_the_limit() {
        let (no, yes) = (Some(false), Some(true));
        assert_eq!(presses(0.15, &[0.0, 0.11, 0.16, 0.5, 0.12, 0.0]), [None, no, yes, yes, yes, no]);
        // Later than gilrs's own limit.
        assert_eq!(presses(0.9, &[0.2, 0.8, 0.95, 0.86, 0.8]), [no, no, yes, yes, no]);
        // A digital one, or one pulled between two reads.
        assert_eq!(presses(0.15, &[0.0, 1.0, 0.0]), [None, yes, no]);
    }

    /// An axis that rests halfway is left to gilrs's limit.
    #[test]
    fn halfway_triggers_are_left_alone() {
        assert_eq!(presses(0.15, &[0.0, 0.5, 0.5, 1.0, 0.5, 0.0, 0.5]), [None; 7]);
    }

    /// A full push runs in every direction, diagonals included (the game
    /// runs above 29/32 of full scale), and a slight one stays a walk.
    #[test]
    fn full_diagonals_run() {
        let run = 4096 * 29 / 32;
        for deg in (0..360).step_by(15) {
            let a = (deg as f32).to_radians();
            let push = |r: f32| {
                let (x, y) = square(r * a.cos(), r * a.sin());
                let (gx, gy) = (game_axis(axis_byte(x, false)), game_axis(axis_byte(y, true)));
                ((gx * gx + gy * gy) as f64).sqrt() as i32
            };
            assert!(push(1.0) > run, "{deg} degrees: {}", push(1.0));
            assert!(push(0.6) < run, "{deg} degrees at 0.6: {}", push(0.6));
        }
        assert_eq!(square(0.0, 0.0), (0.0, 0.0));
        assert_eq!(square(0.5, 0.0), (0.5, 0.0));
    }
}

#[cfg(test)]
mod tank_trial {
    use super::*;
    #[test]
    fn tank_sweep_and_release() {
        let limits = (90, 85);
        for degree in 0..360 {
            let a = (degree as f32).to_radians();
            let (x, y) = square(a.sin(), a.cos());
            let norm = |b: u8| {
                let d = b as i32 - 128;
                if d.abs() <= 24 {
                    0
                } else if d < 0 {
                    (d + 24) * 4096 / 104
                } else {
                    (d - 24) * 4096 / 102
                }
            };
            let (x, y) = (norm(axis_byte(x, false)), norm(axis_byte(y, true)));
            assert_eq!(tank_decision(x, y, false, limits), y < -2048);
            assert_eq!(tank_decision(x, y, false, (0, 0)), y < -3712);
        }
        assert!(tank_decision(-3900, -2700, false, limits));
        assert!(!tank_decision(-3400, -2700, false, limits));
        assert!(tank_decision(-3400, -2700, true, limits));
        assert!(!tank_decision(-3150, -2700, true, limits));
        assert!(!tank_decision(-4096, 4096, true, limits));
        assert!(!tank_decision(0, -2500, true, limits));
        assert!(!tank_decision(0, 0, true, limits));
    }
}

#[cfg(test)]
mod picking {
    use super::*;
    use NativeState::{Live, Lost, Off};
    use Source::{Native, Pad};

    const NAME: Option<&str> = Some(crate::dualsense::NAME);

    fn pads(list: &[(usize, &str, bool)]) -> Vec<PadInfo> {
        let mut v: Vec<PadInfo> =
            list.iter().map(|&(id, name, dualsense)| PadInfo { id, name: name.into(), dualsense }).collect();
        number_names(&mut v);
        v
    }

    #[test]
    fn same_names_are_numbered() {
        let v = pads(&[(0, "Xbox", false), (2, "Other", false), (3, "Xbox", false), (5, "Xbox", false)]);
        assert_eq!(v.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Xbox", "Other", "Xbox #2", "Xbox #3"]);
    }

    #[test]
    fn one_controller_needs_no_choice() {
        let mut p = Picker::default();
        assert_eq!(p.pick(None, Off, &[]), None);
        assert_eq!(p.pick(None, Off, &pads(&[(3, "Xbox", false)])), Some(Pad(3)));
        assert_eq!(p.pick(None, Off, &[]), None);
        assert_eq!(p.pick(None, Live, &[]), Some(Native));
    }

    #[test]
    fn the_last_used_of_those_connected() {
        let (both, one) = (pads(&[(0, "A", false), (1, "B", false)]), pads(&[(0, "A", false)]));
        let mut p = Picker::default();
        assert_eq!(p.pick(None, Off, &both), Some(Pad(0)));
        p.used(Pad(1));
        assert_eq!(p.pick(None, Off, &both), Some(Pad(1)));
        // Unplugged and back, it is still the last used.
        assert_eq!(p.pick(None, Off, &one), Some(Pad(0)));
        assert_eq!(p.pick(None, Off, &both), Some(Pad(1)));
        p.used(Pad(0));
        assert_eq!(p.pick(None, Off, &both), Some(Pad(0)));
    }

    #[test]
    fn a_new_controller_does_not_take_over_unused() {
        let mut p = Picker::default();
        p.pick(None, Off, &pads(&[(1, "B", false)]));
        assert_eq!(p.pick(None, Off, &pads(&[(0, "A", false), (1, "B", false)])), Some(Pad(1)));
    }

    #[test]
    fn the_chosen_one_whenever_connected() {
        let both = pads(&[(0, "Xbox", false), (1, "Xbox", false)]);
        let mut p = Picker::default();
        p.used(Pad(0));
        assert_eq!(p.pick(Some("Xbox #2"), Off, &both), Some(Pad(1)));
        // Absent, it does not keep the others from playing.
        assert_eq!(p.pick(Some("Xbox #2"), Off, &both[..1]), Some(Pad(0)));
        assert_eq!(p.pick(Some("Xbox #2"), Off, &both), Some(Pad(1)));
        assert_eq!(p.pick(NAME, Off, &both), Some(Pad(0)));
        assert_eq!(p.pick(NAME, Live, &both), Some(Native));
    }

    #[test]
    fn starts_with_the_last_one_of_before() {
        let both = pads(&[(0, "A", false), (1, "B", false)]);
        let mut p = Picker { before: Some("B".into()), ..Default::default() };
        assert_eq!(p.pick(None, Off, &both[..1]), Some(Pad(0)));
        assert_eq!(p.pick(None, Off, &both), Some(Pad(1)));
        assert_eq!(p.pick(Some("A"), Off, &both), Some(Pad(0)));
        // Using another since then counts for more.
        p.used(Pad(0));
        assert_eq!(p.pick(None, Off, &both), Some(Pad(0)));
        assert_eq!(p.pick(None, Off, &both[1..]), Some(Pad(1)));
        let mut p = Picker { before: NAME.map(str::to_string), ..Default::default() };
        assert_eq!(p.pick(None, Off, &both), Some(Pad(0)));
        assert_eq!(p.pick(None, Live, &both), Some(Native));
    }

    #[test]
    fn a_stick_counts_when_pushed_from_the_centre() {
        let mut s = StickUse::default();
        // An axis resting at its end, or not known yet.
        assert!(!s.update(|_| None) && !s.update(|_| Some(-1.0)) && !s.update(|_| Some(-1.0)));
        assert!(!s.update(|_| Some(0.1)) && !s.update(|_| Some(0.5)));
        assert!(s.update(|_| Some(-0.7)));
        // Once per push.
        assert!(!s.update(|_| Some(0.9)) && !s.update(|_| Some(0.5)) && !s.update(|_| Some(0.9)));
        assert!(!s.update(|_| Some(0.0)) && s.update(|_| Some(0.9)));
    }

    #[test]
    fn remembers_a_used_controller_once_settled() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut h = History { active: None, since: start, used: false };
        assert!(!h.update(None, false, at(5000)));
        assert!(!h.update(Some(Pad(0)), true, at(5001)));
        assert!(!h.update(Some(Pad(1)), true, at(5002)));
        assert!(h.update(Some(Pad(1)), false, at(6002)));
        assert!(!h.update(Some(Pad(1)), false, at(9000)));
        assert!(h.update(Some(Pad(1)), true, at(9001)));
        // Only connected, not used.
        assert!(!h.update(Some(Pad(0)), false, at(9002)));
        assert!(!h.update(Some(Pad(0)), false, at(20000)));
    }

    #[test]
    fn a_native_dualsense_is_one_controller() {
        let list = pads(&[(0, "PS5 Controller", true), (1, "Xbox", false)]);
        for wanted in [None, NAME, Some("PS5 Controller").map(crate::dualsense::controller_name)] {
            let mut p = Picker::default();
            // Through gilrs until its own reports come, and after they stay away.
            assert_eq!(p.pick(wanted, Off, &list), Some(Pad(0)));
            p.used(Pad(1));
            p.used(Pad(0));
            assert_eq!(p.pick(wanted, Live, &list), Some(Native));
            assert_eq!(p.pick(wanted, Lost, &list), Some(Pad(1)));
            assert_eq!(p.pick(wanted, Live, &list), Some(Native));
            assert_eq!(p.pick(wanted, Off, &list), Some(Pad(0)));
        }
        let mut p = Picker::default();
        assert_eq!(p.pick(None, Lost, &list[..1]), None);
    }

    #[test]
    fn a_dualsense_chosen_by_its_gilrs_name() {
        let edge = "DualSense Edge";
        let one = pads(&[(0, "Xbox", false), (1, edge, true)]);
        let mut p = Picker::default();
        assert_eq!(p.pick(Some(edge), Off, &one), Some(Pad(1)));
        assert_eq!(p.pick(Some(edge), Live, &one), Some(Native));
        // Of two, the one named, as the native one may be the other.
        let two = pads(&[(0, edge, true), (1, edge, true)]);
        assert_eq!(p.pick(Some("DualSense Edge #2"), Live, &two), Some(Pad(1)));
        assert_eq!(p.pick(None, Live, &two), Some(Native));
    }

    #[test]
    fn the_native_one_is_kept_off_gilrs_while_just_lost() {
        let mut n = NativePad { on: false, pad: None, seen: None, triggers: Default::default(), sticks: Default::default() };
        assert!(!n.poll());
        assert_eq!(n.state(), Off);
        n.seen = Some(Instant::now());
        assert_eq!(n.state(), Lost);
        n.pad = Some(crate::xinput::Pad::from_sony([128; 4], [0; 2], 0));
        assert_eq!(n.state(), Live);
    }
}

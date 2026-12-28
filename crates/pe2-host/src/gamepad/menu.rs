//! Controller settings shared by the Option task and the input worker.
//! Keep polling on the existing thread. Opening a menu never opens a second device.
use super::{NativeState, PadInfo, Source, TRIGGER_PRESS, WalkRun};
use crate::{
    controls::{self, BUTTONS},
    dualsense::{self, rumble},
    settings::{self, Id, text},
};
use gilrs::Button;
use std::{
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

pub(super) static LIVE: LazyLock<Mutex<Live>> = LazyLock::new(|| Mutex::new(Live::new(&crate::config::get().input)));

#[derive(Clone, Copy)]
enum Capture {
    Idle,
    Release,
    Waiting { index: usize, armed: bool, start: Instant },
}

pub(super) struct Live {
    pub wanted: Option<String>,
    active: Option<Source>,
    devices: Vec<(Source, String)>,
    pads: Vec<PadInfo>,
    native: NativeState,
    travel: [i64; 3],
    bindings: [String; 16],
    map: Vec<(Button, u16)>,
    capture: Capture,
    device_changed: bool,
    tuning_changed: bool,
    bindings_changed: bool,
}

const WALK: &[i64] = &[0, 15, 20, 30, 40, 50, 60];
const RUN: &[i64] = &[0, 50, 60, 70, 80, 90, 95];
const TRIGGER: &[i64] = &[15, 30, 45, 60, 75, 90, 95];
const LABELS: [&str; 8] = [
    "Device", "Stick walk", "Stick run", "L2/R2 press", "Vibration", "Test vibration", "D-pad and face",
    "Other buttons",
];
const TITLES: [&str; 3] = ["Controller", "D-pad and face", "Other buttons"];
const HINTS: [&str; 8] = [
    "Select the pad to use.",
    "Walk threshold (Modern).",
    "Run threshold (Modern).",
    "Trigger press threshold.",
    "Toggle vibration.",
    "Confirm to test DualSense.",
    "Remap directions and face buttons.",
    "Remap shoulders, sticks and menu.",
];

fn step(values: &[i64], current: i64, delta: i32) -> i64 {
    if delta < 0 {
        values.iter().rev().copied().find(|&v| v < current)
    } else {
        values.iter().copied().find(|&v| v > current)
    }
    .unwrap_or(current)
}

impl Live {
    fn new(input: &crate::config::Input) -> Self {
        let bindings = std::array::from_fn(|i| {
            input.gamepad.get(BUTTONS[i].name).cloned().unwrap_or_else(|| BUTTONS[i].pad.into())
        });
        let mut state = Self {
            wanted: input
                .controller
                .as_deref()
                .filter(|n| !n.is_empty() && *n != "auto")
                .map(|n| dualsense::controller_name(n).to_owned()),
            active: None,
            devices: vec![],
            pads: vec![],
            native: NativeState::Off,
            travel: [
                input.stick_walk.unwrap_or(0).clamp(0, 60),
                input.stick_run.unwrap_or(0).clamp(0, 95),
                input.trigger_press.unwrap_or(TRIGGER_PRESS).clamp(15, 95),
            ],
            bindings,
            map: vec![],
            capture: Capture::Idle,
            device_changed: false,
            tuning_changed: false,
            bindings_changed: false,
        };
        state.rebuild();
        state
    }

    pub fn limit(&self) -> f32 {
        self.travel[2] as f32 / 100.
    }
    pub fn points(&self) -> Option<WalkRun> {
        WalkRun::new(Some(self.travel[0]), Some(self.travel[1]))
    }

    fn rebuild(&mut self) {
        self.map = BUTTONS
            .iter()
            .zip(&self.bindings)
            .filter_map(|(b, n)| controls::pad_button(n).map(|p| (p, b.bit)))
            .collect();
    }

    pub fn refresh(&mut self, pads: &[PadInfo], native: NativeState, active: Option<Source>) {
        if self.active != active {
            if !matches!(self.capture, Capture::Idle) {
                self.capture = Capture::Release;
            }
            if self.active == Some(Source::Native) {
                rumble::cancel_test();
            }
            self.active = active;
        }
        if self.pads == pads && self.native == native {
            return;
        }
        self.pads = pads.to_vec();
        self.native = native;
        self.devices.clear();
        for pad in pads {
            if !pad.dualsense || native == NativeState::Off {
                self.devices.push((Source::Pad(pad.id), pad.name.clone()));
            }
        }
        if native == NativeState::Live {
            self.devices.push((Source::Native, dualsense::NAME.into()));
        }
    }

    // A button on another pad must not steal capture in automatic mode.
    pub fn preference(&self) -> Option<&str> {
        if self.waiting() {
            if let Some(i) = self.selected() {
                return Some(&self.devices[i].1);
            }
        }
        self.wanted.as_deref()
    }

    fn selected(&self) -> Option<usize> {
        self.devices.iter().position(|(s, _)| Some(*s) == self.active)
    }

    fn device_label(&self) -> String {
        let Some(i) = self.selected() else { return "None connected".into() };
        let raw = &self.devices[i].1;
        let label = if raw == dualsense::NAME {
            "DualSense".to_owned()
        } else {
            raw.replace("XInput controller ", "XInput ")
                .replace("Controller (", "")
                .replace("Xbox 360 Controller", "Xbox 360")
                .trim_end_matches(')')
                .to_owned()
        };
        // The original font reads some bytes as control codes. Never pass
        // an arbitrary HID product string through as game text.
        let name: String = label.chars().filter(|c| c.is_ascii_alphanumeric() || " -#.".contains(*c)).collect();
        let name = if name.trim().is_empty() { "Controller" } else { name.trim() };
        if self.devices.len() > 1 { format!("{}: {:.12}", i + 1, name) } else { format!("{name:.15}") }
    }

    fn choose(&mut self, delta: i32) {
        if self.devices.len() < 2 {
            return;
        }
        let i = (self.selected().unwrap_or(0) as i32 + delta).rem_euclid(self.devices.len() as i32);
        let name = self.devices[i as usize].1.clone();
        self.wanted = Some(name);
        self.device_changed = true;
        self.capture = Capture::Release;
        rumble::cancel_test();
    }

    fn tune(&mut self, i: usize, delta: i32) {
        let values = [WALK, RUN, TRIGGER][i];
        let next = step(values, self.travel[i], delta);
        // Stepping left from the minimum run point returns to Original.
        self.travel[i] = if i == 1 && delta < 0 && next < self.travel[0] + 10 { 0 } else { next };
        // Match WalkRun's minimum gap, including the default 40% walk point.
        if i < 2 && self.travel[1] != 0 {
            self.travel[1] = self.travel[1].max(if self.travel[0] == 0 { 50 } else { self.travel[0] + 10 });
        }
        self.tuning_changed = true;
    }

    fn bind(&mut self, i: usize, name: &str) {
        if self.bindings[i] == name {
            return;
        }
        if let Some(j) = self.bindings.iter().position(|n| n == name) {
            self.bindings.swap(i, j);
        } else {
            self.bindings[i] = name.into();
        }
        self.bindings_changed = true;
        self.rebuild();
    }

    fn cycle(&mut self, i: usize, delta: i32) {
        let at = BUTTONS.iter().position(|b| self.bindings[i] == b.pad).unwrap_or(i);
        let next = (at as i32 + delta).rem_euclid(BUTTONS.len() as i32) as usize;
        self.bind(i, BUTTONS[next].pad);
        self.capture = Capture::Release;
    }

    fn waiting(&self) -> bool {
        matches!(self.capture, Capture::Waiting { .. })
    }

    // Consume the initiating press and the new physical button until it is
    // released. Otherwise binding Start or Cancel could close the menu.
    pub fn sample(&mut self, pressed: impl Fn(Button) -> bool) -> Option<u16> {
        if matches!(self.capture, Capture::Idle) {
            return Some(self.map.iter().filter(|(b, _)| pressed(*b)).fold(0, |a, (_, bit)| a | bit));
        }
        let button = controls::PAD_BUTTONS.into_iter().find(|&b| pressed(b));
        match self.capture {
            Capture::Waiting { index, armed, start } => {
                if start.elapsed() >= Duration::from_secs(10) {
                    self.capture = Capture::Release;
                } else if let Some(button) = button {
                    if armed {
                        self.bind(index, &format!("{button:?}"));
                        self.capture = Capture::Release;
                    }
                } else {
                    self.capture = Capture::Waiting { index, armed: true, start };
                }
            }
            Capture::Release if button.is_none() => self.capture = Capture::Idle,
            _ => {}
        }
        None
    }

    fn defaults(&mut self) {
        self.travel = [0, 0, TRIGGER_PRESS];
        self.bindings = BUTTONS.map(|b| b.pad.into());
        self.rebuild();
        self.capture = Capture::Release;
        self.wanted = None;
        self.device_changed = true;
        self.bindings_changed = true;
        self.tuning_changed = true;
        settings::set_flag(Id::Vibration, true);
    }

    pub fn store(&self, doc: &mut toml_edit::DocumentMut) {
        use toml_edit::value;
        if self.device_changed {
            doc["input"]["controller"] = value(self.wanted.as_deref().unwrap_or("auto"));
        }
        if self.tuning_changed {
            for (key, n) in ["stick_walk", "stick_run", "trigger_press"].into_iter().zip(self.travel) {
                doc["input"][key] = value(n);
            }
        }
        if self.bindings_changed {
            for (b, name) in BUTTONS.iter().zip(&self.bindings) {
                doc["input"]["gamepad"][b.name] = value(name.as_str());
            }
        }
    }
}

pub(crate) fn store(doc: &mut toml_edit::DocumentMut) {
    LIVE.lock().unwrap().store(doc);
}

fn mapping_label(name: &str) -> String {
    match name {
        "South" => "A / Cross".into(),
        "East" => "B / Circle".into(),
        "West" => "X / Square".into(),
        "North" => "Y / Triangle".into(),
        "LeftThumb" => "LS / L3".into(),
        "RightThumb" => "RS / R3".into(),
        _ if controls::pad_button(name).is_some() => controls::pad_label(name),
        _ => "-".into(),
    }
}

fn index(page: i32, row: usize) -> usize {
    (page as usize - 1) * 8 + row
}

fn test_status(live: &Live) -> &'static str {
    if live.active != Some(Source::Native) {
        return "DualSense only";
    }
    if !settings::flag(Id::Vibration) {
        return "Off";
    }
    match rumble::status() {
        rumble::Status::Ready => "Test",
        rumble::Status::Testing => "Testing...",
        rumble::Status::Sent => "Sent",
        rumble::Status::Failed(_) => "Failed",
    }
}

// The three native pages have eight rows each. Page zero is the controller
// setup page, pages one and two cover the two halves of controls::BUTTONS.
#[unsafe(no_mangle)]
pub extern "C" fn pc_pad_text(page: i32, row: i32, part: i32) -> *const u8 {
    let _guard = crate::runtime::irq::guard();
    if !(0..3).contains(&page) || !(0..8).contains(&row) {
        return text("");
    }
    let row = row as usize;
    if part == 0 {
        return text(TITLES[page as usize]);
    }
    let live = LIVE.lock().unwrap();
    if page > 0 {
        let i = index(page, row);
        let waiting = matches!(live.capture, Capture::Waiting { index, .. } if index == i);
        return match part {
            1 => text(BUTTONS[i].label),
            2 if waiting => text("Press pad..."),
            2 => text(&mapping_label(&live.bindings[i])),
            _ if waiting => text("Esc cancels. Wait 10s to stop."),
            _ if live.active.is_none() => text("Left or Right swaps buttons."),
            _ => text("Confirm to bind. Left/Right swaps."),
        };
    }
    match part {
        1 => text(LABELS[row]),
        2 => match row {
            0 => text(&live.device_label()),
            1..=3 => {
                let n = live.travel[row - 1];
                if n == 0 { text("Original") } else { text(&format!("{n}%")) }
            }
            4 => text(if settings::flag(Id::Vibration) { "On" } else { "Off" }),
            5 => text(test_status(&live)),
            _ => text("Open"),
        },
        _ if row == 0 && live.devices.is_empty() => text("No controller connected."),
        _ => text(HINTS[row]),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_pad_change(page: i32, row: i32, delta: i32) {
    let _guard = crate::runtime::irq::guard();
    if !(0..3).contains(&page) || !(0..8).contains(&row) || !(-1..=1).contains(&delta) {
        return;
    }
    let mut live = LIVE.lock().unwrap();
    let row = row as usize;
    if page > 0 {
        let i = index(page, row);
        if delta != 0 {
            live.cycle(i, delta);
        } else if live.active.is_some() {
            live.capture = Capture::Waiting { index: i, armed: false, start: Instant::now() };
        }
        return;
    }
    match row {
        0 if delta != 0 && live.devices.len() > 1 => {
            live.choose(delta);
            let chosen = live.wanted.clone();
            drop(live);
            if let Some(name) = chosen {
                crate::controller_history::remember(&name);
            }
        }
        1..=3 if delta != 0 => live.tune(row - 1, delta),
        4 => {
            rumble::cancel_test();
            settings::set_flag(Id::Vibration, !settings::flag(Id::Vibration));
        }
        5 if delta == 0
            && live.active == Some(Source::Native)
            && settings::flag(Id::Vibration)
            && rumble::status() != rumble::Status::Testing =>
        {
            rumble::test()
        }
        _ => {}
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_pad_can_switch() -> i32 {
    let _guard = crate::runtime::irq::guard();
    i32::from(LIVE.lock().unwrap().devices.len() > 1)
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_pad_waiting(cancel: i32) -> i32 {
    let _guard = crate::runtime::irq::guard();
    let mut live = LIVE.lock().unwrap();
    let waiting = live.waiting();
    if cancel != 0 && waiting {
        live.capture = Capture::Release;
    }
    i32::from(waiting)
}

#[unsafe(no_mangle)]
pub extern "C" fn pc_pad_leave(reset: i32) {
    let _guard = crate::runtime::irq::guard();
    rumble::cancel_test();
    let mut live = LIVE.lock().unwrap();
    if reset != 0 {
        live.defaults();
    }
    if live.waiting() {
        live.capture = Capture::Release;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> Live {
        Live::new(&crate::config::Input::default())
    }

    #[test]
    fn switching_prefers_the_chosen_pad_and_preserves_it_on_disconnect() {
        let mut state = live();
        let mut picker = super::super::Picker::default();
        let xbox = PadInfo { id: 1, name: "XInput controller 1".into(), dualsense: false };
        let sony = PadInfo { id: 2, name: "PS5 Controller".into(), dualsense: true };
        let pads = [xbox, sony];
        state.refresh(&pads, NativeState::Live, Some(Source::Pad(1)));
        assert_eq!(state.devices.len(), 2);
        state.choose(1);
        assert_eq!(state.wanted.as_deref(), Some(dualsense::NAME));
        picker.used(Source::Pad(1));
        assert_eq!(picker.pick(state.wanted.as_deref(), NativeState::Live, &pads), Some(Source::Native));
        assert_eq!(picker.pick(state.wanted.as_deref(), NativeState::Off, &pads[..1]), Some(Source::Pad(1)));
        state.refresh(&[], NativeState::Off, None);
        assert_eq!(state.device_label(), "None connected");
        state.choose(-1);
        let mut doc = toml_edit::DocumentMut::new();
        state.store(&mut doc);
        assert_eq!(doc["input"]["controller"].as_str(), Some(dualsense::NAME));
        assert_eq!(picker.pick(state.wanted.as_deref(), NativeState::Live, &pads), Some(Source::Native));
    }

    #[test]
    fn captured_button_cannot_confirm_or_cancel_the_menu() {
        let mut s = live();
        s.capture = Capture::Waiting { index: 4, armed: false, start: Instant::now() };
        assert_eq!(s.sample(|b| b == Button::South), None);
        assert!(s.waiting());
        assert_eq!(s.sample(|_| false), None);
        assert_eq!(s.sample(|b| b == Button::East), None);
        assert_eq!(s.bindings[4], "East");
        assert_eq!(s.bindings[5], "South");
        assert_eq!(s.sample(|b| b == Button::East), None);
        assert_eq!(s.sample(|_| false), None);
        assert_eq!(s.sample(|b| b == Button::East), Some(BUTTONS[4].bit));
        assert_eq!(s.sample(|b| b == Button::South), Some(BUTTONS[5].bit));
    }

    #[test]
    fn disconnect_or_timeout_cancels_capture() {
        let mut s = live();
        s.active = Some(Source::Native);
        s.capture = Capture::Waiting { index: 0, armed: true, start: Instant::now() };
        s.refresh(&[], NativeState::Lost, None);
        assert!(!s.waiting());
        s.capture = Capture::Waiting { index: 0, armed: true, start: Instant::now() - Duration::from_secs(11) };
        s.sample(|_| true);
        assert!(!s.waiting());
        assert!(!s.bindings_changed);
    }

    #[test]
    fn tuning_keeps_a_usable_gap_and_can_return_to_original() {
        let mut s = live();
        for _ in 0..8 {
            s.tune(0, 1);
        }
        s.tune(1, 1);
        assert_eq!(s.travel[..2], [60, 70]);
        s.tune(1, -1);
        assert_eq!(s.travel[1], 0);
        for _ in 0..8 {
            s.tune(0, -1);
        }
        assert!(s.points().is_none());
    }

    #[test]
    fn capture_ignores_activity_on_a_second_controller() {
        let mut s = live();
        let mut picker = super::super::Picker::default();
        let pads = [PadInfo { id: 1, name: "XInput controller 1".into(), dualsense: false }];
        s.refresh(&pads, NativeState::Live, Some(Source::Pad(1)));
        s.capture = Capture::Waiting { index: 5, armed: true, start: Instant::now() };
        picker.used(Source::Native);
        assert_eq!(picker.pick(s.preference(), NativeState::Live, &pads), Some(Source::Pad(1)));
    }

    #[test]
    fn edits_round_trip_and_leave_keyboard_and_launch_override_alone() {
        let mut doc =
            "[input]\ncontroller='auto'\n[input.keyboard]\ncross='KeyT'\n".parse::<toml_edit::DocumentMut>().unwrap();
        let mut s = live();
        s.wanted = Some("Session only".into());
        s.tune(0, 1);
        s.tune(1, 1);
        s.tune(2, 1);
        for i in 0..16 {
            s.cycle(i, 1);
        }
        s.store(&mut doc);
        let cfg: crate::config::Config = toml::from_str(&doc.to_string()).unwrap();
        assert_eq!(cfg.input.keyboard["cross"], "KeyT");
        assert_eq!(cfg.input.controller.as_deref(), Some("auto"));
        assert_eq!(cfg.input.gamepad.len(), 16);
        assert_eq!(s.bindings.iter().collect::<std::collections::HashSet<_>>().len(), 16);
        let restored = Live::new(&cfg.input);
        assert_eq!(restored.bindings, s.bindings);
        assert_eq!(restored.travel, [15, 50, 30]);
        assert_eq!(restored.limit(), 0.30);
        assert_eq!(restored.points().unwrap().run, 0.50);
    }
}

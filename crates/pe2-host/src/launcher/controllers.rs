//! Present one entry per connected device. Keep the saved preference separate
//! from the temporary fallback so a slow Bluetooth connection can still win.
use crate::{
    controller_history, dualsense,
    gamepad::{self, PadInfo},
    xinput::{self, Pad},
};
use gilrs::{Axis, Button, EventType, Gilrs};

#[derive(Default)]
struct Reading {
    pressed: Vec<Button>,
    stick: [f32; 2],
    moved: bool,
}

impl Reading {
    fn sample(now: Pad, before: Option<Pad>) -> Self {
        let stick = [Axis::LeftStickX, Axis::LeftStickY].map(|a| now.value(a));
        let moved = [Axis::LeftStickX, Axis::LeftStickY]
            .into_iter()
            .any(|a| now.value(a).abs() > 0.6 && before.is_none_or(|p| p.value(a).abs() <= 0.6));
        Self { pressed: now.pressed_since(before).collect(), stick, moved }
    }
}

pub(super) struct Controllers {
    gilrs: Option<Gilrs>,
    pads: Vec<PadInfo>,
    xinput: Option<xinput::XInput>,
    slots: [Option<Pad>; 4],
    native: Option<Pad>,
    ds4: Option<Pad>,
    recent: Option<String>,
    // A manual switch remains stable through navigation and Save. On the
    // next startup it is a remembered choice, so either pad can take over.
    manual: Option<String>,
    pub pending: Option<String>,
    sticks: Vec<gamepad::StickUse>,
    pub options: Vec<(String, String)>,
    pub active: String,
}

fn options(pads: &[PadInfo], native: bool) -> Vec<(String, String)> {
    let mut items = Vec::new();
    for pad in pads {
        if native && pad.dualsense {
            continue;
        }
        items.push((pad.name.clone(), pad.name.clone()));
    }
    if native {
        items.push((dualsense::NAME.into(), "DualSense".into()));
    }
    items
}

fn selected<'a>(items: &'a [(String, String)], preferred: &str, recent: Option<&str>, current: &str) -> &'a str {
    for name in [Some(preferred), recent, Some(current)].into_iter().flatten() {
        if let Some((id, _)) =
            items.iter().find(|(id, _)| dualsense::controller_name(id) == dualsense::controller_name(name))
        {
            return id;
        }
    }
    items.first().map_or("", |(id, _)| id)
}

impl Controllers {
    pub fn new(saved: &str) -> Self {
        let (gilrs, xinput) = xinput::open_controllers();
        let pads = gilrs.as_ref().map(|g| gamepad::connected_pads(g, false)).unwrap_or_default();
        Self {
            gilrs,
            pads,
            xinput,
            slots: [None; 4],
            native: None,
            ds4: None,
            recent: controller_history::last().or_else(|| (!saved.is_empty()).then(|| saved.to_owned())),
            manual: None,
            pending: None,
            sticks: Vec::new(),
            options: Vec::new(),
            active: String::new(),
        }
    }

    pub fn commit(&mut self) {
        if let Some(name) = self.pending.take() {
            controller_history::remember(&name);
            self.recent = Some(name.clone());
            self.manual = Some(name);
        }
    }

    pub fn native_selected(&self) -> bool {
        self.native.is_some() && self.active == dualsense::NAME
    }

    /// Poll every backend even if a different pad is selected. Drain duplicate
    /// Sony events but handle them only through the native reader when live.
    pub fn poll(&mut self, capturing: bool, active: bool) -> (Vec<Button>, [f32; 2]) {
        let mut native = dualsense::sample();
        let mut readings = Vec::new();
        if let Some(g) = &mut self.gilrs {
            let mut changed = false;
            let mut events = Vec::new();
            while let Some(e) = g.next_event() {
                match e.event {
                    EventType::Connected | EventType::Disconnected => {
                        changed = true;
                        if let Some(stick) = self.sticks.get_mut(usize::from(e.id)) {
                            *stick = Default::default();
                        }
                    }
                    EventType::ButtonPressed(..) => events.push(e),
                    _ => {}
                }
            }
            let ds4 = dualsense::ds4::sample();
            if changed || ds4.is_some() != self.ds4.is_some() {
                self.pads = gamepad::connected_pads(g, ds4.is_some());
            }
            if let Some(pad) = ds4
                && let Some(info) = self.pads.iter().find(|p| p.id == gamepad::DS4_ID)
            {
                readings.push((info.name.as_str(), Reading::sample(pad, self.ds4)));
            }
            self.ds4 = ds4;
            if gamepad::separate_sony_pads(&self.pads) {
                native = None;
            }
            for (id, pad) in g.gamepads() {
                let Some(info) = self.pads.iter().find(|p| p.id == usize::from(id)) else { continue };
                if info.dualsense && native.is_some() {
                    continue;
                }
                let mut input =
                    Reading { stick: [Axis::LeftStickX, Axis::LeftStickY].map(|a| pad.value(a)), ..Default::default() };
                if self.sticks.len() <= info.id {
                    self.sticks.resize(info.id + 1, Default::default());
                }
                input.moved = self.sticks[info.id].update(|a| Some(pad.value(a)));
                for event in events.iter().filter(|e| e.id == id) {
                    if let EventType::ButtonPressed(b, _) = event.event {
                        input.pressed.push(b);
                    }
                }
                readings.push((info.name.as_str(), input));
            }
        } else if let Some(x) = &self.xinput {
            let now = x.read_all();
            if (0..4).any(|i| now[i].is_some() != self.slots[i].is_some()) {
                self.pads = (0..4)
                    .filter(|&i| now[i].is_some())
                    .map(|id| PadInfo { id, name: xinput::name(id), dualsense: false })
                    .collect();
            }
            for info in &self.pads {
                if let Some(p) = now[info.id] {
                    readings.push((info.name.as_str(), Reading::sample(p, self.slots[info.id])));
                }
            }
            self.slots = now;
        }
        if let Some(p) = native {
            readings.push((dualsense::NAME, Reading::sample(p, self.native)));
        }
        self.native = native;
        self.options = options(&self.pads, native.is_some());
        if !active {
            return (Vec::new(), [0.0; 2]);
        }
        let connected = |name: &str| {
            self.options.iter().any(|(id, _)| dualsense::controller_name(id) == dualsense::controller_name(name))
        };
        let preferred = self.pending.as_deref().or(self.manual.as_deref()).unwrap_or("");
        if !capturing
            && !connected(preferred)
            && let Some((name, _)) = readings.iter().rev().find(|(_, r)| !r.pressed.is_empty() || r.moved)
        {
            self.recent = Some(name.to_string());
            controller_history::remember(name);
        }
        let id = selected(&self.options, preferred, self.recent.as_deref(), &self.active);
        self.active = id.to_owned();
        let mut buttons = Vec::new();
        let mut stick = [0.0; 2];
        for (name, reading) in readings {
            if name == id {
                stick = reading.stick;
            }
            // The pad used to change the selection can still navigate to Save.
            // Only the selected device may supply a new binding.
            if name == id || !capturing {
                buttons.extend(reading.pressed);
            }
        }
        (buttons, stick)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(id: usize, name: &str, dualsense: bool) -> PadInfo {
        PadInfo { id, name: name.to_owned(), dualsense }
    }

    #[test]
    fn no_phantoms_even_with_a_saved_device() {
        let empty = options(&[], false);
        assert!(empty.is_empty());
        assert_eq!(selected(&empty, dualsense::NAME, Some("Old"), "X"), "");
        let one = options(&[pad(0, "Xbox 360 Controller", false)], false);
        assert_eq!(selected(&one, dualsense::NAME, None, ""), "Xbox 360 Controller");
    }

    #[test]
    fn native_reports_replace_the_sony_alias_and_can_arrive_late() {
        let pads = [pad(0, "PS5 Controller", true), pad(1, "Xbox", false)];
        let pending = options(&pads, false);
        assert_eq!(selected(&pending, dualsense::NAME, Some("Xbox"), ""), "PS5 Controller");
        let ready = options(&pads, true);
        assert_eq!(ready.len(), 2);
        assert_eq!(selected(&ready, "", Some("PS5 Controller"), "Xbox"), dualsense::NAME);
        assert_eq!(selected(&ready, "", Some("Xbox"), dualsense::NAME), "Xbox");
        assert_eq!(selected(&ready, dualsense::NAME, Some("Xbox"), "Xbox"), dualsense::NAME);
        assert_eq!(options(&[], true).len(), 1);
    }

    #[test]
    fn two_sony_pads_keep_distinct_choices() {
        let pads = [pad(0, "PS5 Controller", true), pad(1, "PS5 Controller #2", true)];
        let choices = options(&pads, !gamepad::separate_sony_pads(&pads));
        assert_eq!(choices.len(), 2);
        assert_eq!(selected(&choices, "PS5 Controller #2", None, ""), "PS5 Controller #2");
    }

    #[test]
    fn switching_and_hotplug_keep_only_live_choices() {
        let a = xinput::name(0);
        let b = xinput::name(2);
        let both = options(&[pad(0, &a, false), pad(2, &b, false)], false);
        assert_eq!(selected(&both, "", Some(&b), &a), b);
        assert_eq!(selected(&both, &a, Some(&b), &b), a);
        assert_eq!(selected(&both[1..], &a, None, &a), b);
        assert_eq!(selected(&both, "", None, &b), b);
    }
}

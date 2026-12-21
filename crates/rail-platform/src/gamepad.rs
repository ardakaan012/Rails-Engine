//! Gamepads (feature `gamepad`, through gilrs): the first connected pad's
//! buttons become `Key::Pad*` keys and its sticks and triggers
//! `RawInput::pad_axes`. A machine without gamepad support just has none.

use gilrs::{Axis, Button, Gilrs};
use rail_input::{pad_axis, Key, RawInput};

/// Sticks closer to the middle than this read as 0.
const DEAD_ZONE: f32 = 0.15;

pub struct Gamepads {
    gilrs: Option<Gilrs>,
}

impl Default for Gamepads {
    fn default() -> Self {
        Self::new()
    }
}

impl Gamepads {
    pub fn new() -> Gamepads {
        let gilrs = match Gilrs::new() {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("WARNING: gamepads are not available: {e}");
                None
            }
        };
        Gamepads { gilrs }
    }

    /// Read the first connected gamepad into `raw` (call once per frame).
    pub fn poll(&mut self, raw: &mut RawInput) {
        let Some(g) = self.gilrs.as_mut() else { return };
        // Drain events: gilrs updates its state from them.
        while g.next_event().is_some() {}
        let pad = g.gamepads().find(|(_, p)| p.is_connected()).map(|(id, _)| id);
        raw.pad_connected = pad.is_some();
        let Some(id) = pad else {
            raw.pad_axes = [0.0; 6];
            for k in PAD_KEYS {
                raw.set(k.0, false);
            }
            for k in [Key::PadStickUp, Key::PadStickDown, Key::PadStickLeft, Key::PadStickRight] {
                raw.set(k, false);
            }
            return;
        };
        let p = g.gamepad(id);
        for (k, b) in PAD_KEYS {
            raw.set(k, p.is_pressed(b));
        }
        let dz = |v: f32| if v.abs() < DEAD_ZONE { 0.0 } else { v };
        let axis = |a: Axis| p.axis_data(a).map_or(0.0, |d| d.value());
        let trig = |b: Button| p.button_data(b).map_or(0.0, |d| d.value());
        // gilrs: stick y is up = +; ours is down = + (like the screen).
        raw.pad_axes[pad_axis::LEFT_X] = dz(axis(Axis::LeftStickX));
        raw.pad_axes[pad_axis::LEFT_Y] = dz(-axis(Axis::LeftStickY));
        raw.pad_axes[pad_axis::RIGHT_X] = dz(axis(Axis::RightStickX));
        raw.pad_axes[pad_axis::RIGHT_Y] = dz(-axis(Axis::RightStickY));
        raw.pad_axes[pad_axis::TRIGGER_LEFT] = trig(Button::LeftTrigger2);
        raw.pad_axes[pad_axis::TRIGGER_RIGHT] = trig(Button::RightTrigger2);
        let (x, y) = (raw.pad_axes[pad_axis::LEFT_X], raw.pad_axes[pad_axis::LEFT_Y]);
        raw.set(Key::PadStickLeft, x < -0.5);
        raw.set(Key::PadStickRight, x > 0.5);
        raw.set(Key::PadStickUp, y < -0.5);
        raw.set(Key::PadStickDown, y > 0.5);
    }
}

const PAD_KEYS: [(Key, Button); 16] = [
    (Key::PadA, Button::South),
    (Key::PadB, Button::East),
    (Key::PadX, Button::West),
    (Key::PadY, Button::North),
    (Key::PadLB, Button::LeftTrigger),
    (Key::PadRB, Button::RightTrigger),
    (Key::PadLT, Button::LeftTrigger2),
    (Key::PadRT, Button::RightTrigger2),
    (Key::PadBack, Button::Select),
    (Key::PadStart, Button::Start),
    (Key::PadL3, Button::LeftThumb),
    (Key::PadR3, Button::RightThumb),
    (Key::PadUp, Button::DPadUp),
    (Key::PadDown, Button::DPadDown),
    (Key::PadLeft, Button::DPadLeft),
    (Key::PadRight, Button::DPadRight),
];

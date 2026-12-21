//! rail-input: platform-agnostic input. Raw device state in, named actions out.
//! Platforms fill `RawInput`; gameplay reads `ActionState` through an `InputMap`.
#![forbid(unsafe_code)]

/// Physical keys/buttons the engine knows about. Platforms map to these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Key {
    W,
    A,
    S,
    D,
    Q,
    E,
    R,
    F,
    G,
    C,
    V,
    Space,
    Shift,
    Ctrl,
    Tab,
    Escape,
    Enter,
    Up,
    Down,
    Left,
    Right,
    Num1,
    Num2,
    Num3,
    Num4,
    F1,
    F2,
    F3,
    F4,
    F5,
    F12,
    // Editing keys (tools, text fields).
    X,
    Y,
    Z,
    N,
    T,
    // The other letters and digits.
    B,
    H,
    I,
    J,
    K,
    L,
    M,
    O,
    P,
    U,
    Num5,
    Num6,
    Num7,
    Num8,
    Num9,
    Num0,
    Backspace,
    Delete,
    Home,
    End,
    Alt,
    MouseLeft,
    MouseRight,
    // Gamepad (Xbox names; other pads map to the same places).
    PadA,
    PadB,
    PadX,
    PadY,
    PadLB,
    PadRB,
    PadLT,
    PadRT,
    PadBack,
    PadStart,
    PadL3,
    PadR3,
    PadUp,
    PadDown,
    PadLeft,
    PadRight,
    /// The left stick pushed past half way (so actions can use it).
    PadStickUp,
    PadStickDown,
    PadStickLeft,
    PadStickRight,
}

impl Key {
    /// Every key, for key pickers in tools.
    pub const ALL: [Key; 79] = [
        Key::W, Key::A, Key::S, Key::D, Key::Q, Key::E, Key::R, Key::F, Key::G, Key::C, Key::V, Key::X, Key::Y, Key::Z, Key::N, Key::T, Key::B, Key::H, Key::I, Key::J, Key::K, Key::L, Key::M, Key::O, Key::P, Key::U, Key::Space, Key::Shift, Key::Ctrl, Key::Alt, Key::Tab, Key::Escape, Key::Enter,
        Key::Backspace, Key::Delete, Key::Home, Key::End, Key::Up, Key::Down, Key::Left, Key::Right, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9, Key::Num0, Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F12, Key::MouseLeft, Key::MouseRight,
        Key::PadA, Key::PadB, Key::PadX, Key::PadY, Key::PadLB, Key::PadRB, Key::PadLT, Key::PadRT, Key::PadBack, Key::PadStart, Key::PadL3, Key::PadR3, Key::PadUp, Key::PadDown, Key::PadLeft, Key::PadRight,
        Key::PadStickUp, Key::PadStickDown, Key::PadStickLeft, Key::PadStickRight,
    ];

    /// Name used in project files ("Space", "W", "MouseLeft").
    pub fn name(self) -> String {
        format!("{self:?}")
    }

    pub fn from_name(n: &str) -> Option<Key> {
        Key::ALL.into_iter().find(|k| k.name().eq_ignore_ascii_case(n.trim()))
    }
}

pub const KEY_COUNT: usize = Key::PadStickRight as usize + 1;
const _: () = assert!(KEY_COUNT <= 128, "keys are stored in a u128");

/// Characters of text input kept per frame.
pub const TEXT_MAX: usize = 16;

/// Raw per-frame device state.
#[derive(Clone, Copy, Debug, Default)]
pub struct RawInput {
    keys: u128,
    /// Text typed this frame (printable characters, keyboard-layout aware).
    text: [char; TEXT_MAX],
    text_len: u8,
    /// Cursor position normalized to 0..1 over the output image.
    pub mouse_x: f32,
    pub mouse_y: f32,
    /// Relative motion since last frame, in reference pixels (640 across
    /// the window, whatever its resolution).
    pub mouse_dx: f32,
    pub mouse_dy: f32,
    /// Mouse wheel this frame, in notches (+ = away from the user).
    pub wheel: f32,
    pub quit: bool,
    /// The first gamepad's sticks and triggers: left x, left y, right x,
    /// right y (-1..1, y down = +), left trigger, right trigger (0..1).
    pub pad_axes: [f32; 6],
    /// A gamepad is connected.
    pub pad_connected: bool,
}

/// Gamepad axes in `RawInput::pad_axes`.
pub mod pad_axis {
    pub const LEFT_X: usize = 0;
    pub const LEFT_Y: usize = 1;
    pub const RIGHT_X: usize = 2;
    pub const RIGHT_Y: usize = 3;
    pub const TRIGGER_LEFT: usize = 4;
    pub const TRIGGER_RIGHT: usize = 5;
}

impl RawInput {
    #[inline]
    pub fn set(&mut self, k: Key, down: bool) {
        let bit = 1u128 << k as u8;
        if down {
            self.keys |= bit;
        } else {
            self.keys &= !bit;
        }
    }
    #[inline]
    pub fn is_down(&self, k: Key) -> bool {
        self.keys & (1u128 << k as u8) != 0
    }
    pub fn clear_keys(&mut self) {
        self.keys = 0;
    }
    /// Append typed text (extra characters beyond `TEXT_MAX` are dropped).
    pub fn push_text(&mut self, c: char) {
        if (self.text_len as usize) < TEXT_MAX && !c.is_control() {
            self.text[self.text_len as usize] = c;
            self.text_len += 1;
        }
    }
    pub fn text(&self) -> &[char] {
        &self.text[..self.text_len as usize]
    }
    pub fn clear_text(&mut self) {
        self.text_len = 0;
    }
}

/// A logical action. The engine predefines the standard actions below
/// (movement, look, camera, app keys); games register their own by name
/// with `InputMap::register` (e.g. "interact", "use_item").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Action(pub u8);

impl Action {
    pub const MOVE_FORWARD: Action = Action(0);
    pub const MOVE_BACK: Action = Action(1);
    pub const MOVE_LEFT: Action = Action(2);
    pub const MOVE_RIGHT: Action = Action(3);
    pub const JUMP: Action = Action(4);
    pub const CROUCH: Action = Action(5);
    pub const SPRINT: Action = Action(6);
    pub const TURN_LEFT: Action = Action(7);
    pub const TURN_RIGHT: Action = Action(8);
    pub const LOOK_UP: Action = Action(9);
    pub const LOOK_DOWN: Action = Action(10);
    pub const TOGGLE_CAMERA: Action = Action(11);
    pub const QUALITY_DOWN: Action = Action(12);
    pub const QUALITY_UP: Action = Action(13);
    pub const TOGGLE_STATS: Action = Action(14);
    pub const TOGGLE_PALETTE: Action = Action(15);
    pub const SCREENSHOT: Action = Action(16);
    pub const PAUSE: Action = Action(17);
}

/// Number of engine-defined actions; registered actions start here.
pub const STD_ACTIONS: usize = 18;
/// Hard cap on actions (one bit each in `ActionState`).
pub const MAX_ACTIONS: usize = 64;

const STD_NAMES: [&str; STD_ACTIONS] = [
    "move_forward",
    "move_back",
    "move_left",
    "move_right",
    "jump",
    "crouch",
    "sprint",
    "turn_left",
    "turn_right",
    "look_up",
    "look_down",
    "toggle_camera",
    "quality_down",
    "quality_up",
    "toggle_stats",
    "toggle_palette",
    "screenshot",
    "pause",
];

/// Action names and up to two keys per action. Fixed-size, no allocation.
#[derive(Clone, Copy, Debug)]
pub struct InputMap {
    bindings: [[Option<Key>; 2]; MAX_ACTIONS],
    names: [&'static str; MAX_ACTIONS],
    count: usize,
}

impl InputMap {
    /// Standard actions registered, nothing bound.
    pub fn empty() -> Self {
        let mut names = [""; MAX_ACTIONS];
        names[..STD_ACTIONS].copy_from_slice(&STD_NAMES);
        Self { bindings: [[None; 2]; MAX_ACTIONS], names, count: STD_ACTIONS }
    }

    /// Register a game action by name (returns the existing one if already
    /// registered). Panics past `MAX_ACTIONS`: that is a setup bug.
    pub fn register(&mut self, name: &'static str) -> Action {
        if let Some(a) = self.find(name) {
            return a;
        }
        assert!(self.count < MAX_ACTIONS, "too many input actions (max {MAX_ACTIONS})");
        self.names[self.count] = name;
        self.count += 1;
        Action((self.count - 1) as u8)
    }

    pub fn find(&self, name: &str) -> Option<Action> {
        self.names[..self.count].iter().position(|n| *n == name).map(|i| Action(i as u8))
    }

    pub fn name(&self, a: Action) -> &'static str {
        self.names.get(a.0 as usize).copied().unwrap_or("")
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn bind(&mut self, a: Action, k: Key) -> &mut Self {
        let slot = &mut self.bindings[a.0 as usize];
        if slot[0].is_none() {
            slot[0] = Some(k);
        } else {
            slot[1] = Some(k);
        }
        self
    }

    /// Remove all keys from an action.
    pub fn unbind(&mut self, a: Action) -> &mut Self {
        self.bindings[a.0 as usize] = [None; 2];
        self
    }

    /// Default PC layout for the standard actions.
    pub fn default_pc() -> Self {
        let mut m = Self::empty();
        m.bind(Action::MOVE_FORWARD, Key::W)
            .bind(Action::MOVE_BACK, Key::S)
            .bind(Action::MOVE_LEFT, Key::A)
            .bind(Action::MOVE_RIGHT, Key::D)
            .bind(Action::JUMP, Key::Space)
            .bind(Action::CROUCH, Key::Ctrl)
            .bind(Action::CROUCH, Key::C)
            .bind(Action::SPRINT, Key::Shift)
            .bind(Action::TOGGLE_CAMERA, Key::V)
            .bind(Action::TOGGLE_CAMERA, Key::Tab)
            .bind(Action::TURN_LEFT, Key::Left)
            .bind(Action::TURN_LEFT, Key::Q)
            .bind(Action::TURN_RIGHT, Key::Right)
            .bind(Action::TURN_RIGHT, Key::G)
            .bind(Action::LOOK_UP, Key::Up)
            .bind(Action::LOOK_DOWN, Key::Down)
            .bind(Action::QUALITY_DOWN, Key::F1)
            .bind(Action::QUALITY_UP, Key::F2)
            .bind(Action::TOGGLE_STATS, Key::F3)
            .bind(Action::TOGGLE_PALETTE, Key::F4)
            .bind(Action::SCREENSHOT, Key::F12)
            .bind(Action::PAUSE, Key::Escape);
        m
    }

    #[inline]
    pub fn is_down(&self, raw: &RawInput, a: Action) -> bool {
        self.bindings[a.0 as usize].iter().flatten().any(|&k| raw.is_down(k))
    }
}

/// Held / pressed / released state per action, updated once per frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct ActionState {
    held: u64,
    prev: u64,
    /// Presses latched until consumed by a fixed-timestep tick.
    latched: u64,
    pub mouse_x: f32,
    pub mouse_y: f32,
    pub mouse_dx: f32,
    pub mouse_dy: f32,
    /// Mouse wheel this frame, in notches (+ = away from the user).
    pub wheel: f32,
    /// The gamepad's sticks and triggers (see `pad_axis`).
    pub pad_axes: [f32; 6],
    pub pad_connected: bool,
}

impl ActionState {
    pub fn update(&mut self, map: &InputMap, raw: &RawInput) {
        self.prev = self.held;
        let mut h = 0u64;
        for i in 0..map.count {
            if map.bindings[i].iter().flatten().any(|&k| raw.is_down(k)) {
                h |= 1 << i;
            }
        }
        self.held = h;
        self.latched |= self.held & !self.prev;
        self.mouse_x = raw.mouse_x;
        self.mouse_y = raw.mouse_y;
        self.mouse_dx = raw.mouse_dx;
        self.mouse_dy = raw.mouse_dy;
        self.wheel = raw.wheel;
        self.pad_axes = raw.pad_axes;
        self.pad_connected = raw.pad_connected;
    }

    #[inline]
    pub fn held(&self, a: Action) -> bool {
        self.held & (1u64 << a.0) != 0
    }

    /// Edge-triggered this frame.
    #[inline]
    pub fn pressed(&self, a: Action) -> bool {
        (self.held & !self.prev) & (1u64 << a.0) != 0
    }

    /// Released this frame.
    #[inline]
    pub fn released(&self, a: Action) -> bool {
        (self.prev & !self.held) & (1u64 << a.0) != 0
    }

    /// Edge-triggered since the last call (survives frames with zero physics ticks).
    #[inline]
    pub fn take_pressed(&mut self, a: Action) -> bool {
        let bit = 1u64 << a.0;
        let p = self.latched & bit != 0;
        self.latched &= !bit;
        p
    }

    /// Drop all latched presses (e.g. at the end of a fixed-step batch).
    pub fn clear_latched(&mut self) {
        self.latched = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_edges_and_latching() {
        let map = InputMap::default_pc();
        let mut raw = RawInput::default();
        let mut st = ActionState::default();
        raw.set(Key::V, true);
        st.update(&map, &raw);
        assert!(st.pressed(Action::TOGGLE_CAMERA));
        st.update(&map, &raw);
        assert!(!st.pressed(Action::TOGGLE_CAMERA));
        assert!(st.held(Action::TOGGLE_CAMERA));
        assert!(st.take_pressed(Action::TOGGLE_CAMERA));
        assert!(!st.take_pressed(Action::TOGGLE_CAMERA));
        raw.set(Key::V, false);
        raw.set(Key::Tab, true); // second binding
        st.update(&map, &raw);
        assert!(st.held(Action::TOGGLE_CAMERA));
    }

    #[test]
    fn every_key_has_a_name_that_reads_back() {
        for k in Key::ALL {
            assert_eq!(Key::from_name(&k.name()), Some(k));
        }
        assert_eq!(Key::from_name("t"), Some(Key::T));
        assert_eq!(Key::ALL.len(), KEY_COUNT, "every key is in ALL");
    }

    #[test]
    fn games_register_their_own_actions() {
        let mut map = InputMap::default_pc();
        let fire = map.register("fire");
        assert_eq!(map.register("fire"), fire, "idempotent");
        assert_eq!(fire.0 as usize, STD_ACTIONS);
        assert_eq!(map.name(fire), "fire");
        map.bind(fire, Key::MouseLeft);
        let mut raw = RawInput::default();
        let mut st = ActionState::default();
        raw.set(Key::MouseLeft, true);
        st.update(&map, &raw);
        assert!(st.pressed(fire));
        assert!(!st.held(Action::JUMP));
    }
}

#[cfg(test)]
mod pad_tests {
    use super::*;

    #[test]
    fn gamepad_keys_have_names_and_drive_actions() {
        assert_eq!(Key::from_name("PadA"), Some(Key::PadA));
        assert_eq!(Key::from_name("padstickleft"), Some(Key::PadStickLeft));
        assert_eq!(Key::ALL.len(), KEY_COUNT);
        let mut map = InputMap::default_pc();
        let jump = map.register("pad_jump");
        map.bind(jump, Key::PadA);
        let mut raw = RawInput::default();
        raw.set(Key::PadA, true);
        raw.pad_axes[pad_axis::LEFT_X] = -0.8;
        raw.pad_connected = true;
        let mut st = ActionState::default();
        st.update(&map, &raw);
        assert!(st.pressed(jump));
        assert_eq!(st.pad_axes[pad_axis::LEFT_X], -0.8);
        assert!(st.pad_connected);
    }
}

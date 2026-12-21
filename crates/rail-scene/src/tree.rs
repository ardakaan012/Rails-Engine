//! Scene tree: a Godot-style node hierarchy.
//!
//! - Nodes live in a fixed-capacity generational pool (`NodeId` is a handle;
//!   stale ids are rejected).
//! - Children are intrusive sibling links: no per-node allocation.
//! - Global transforms are recomputed in one pass in parent-first order;
//!   only nodes whose local transform changed (or whose parent changed) are
//!   recomputed. Effective visibility is inherited the same way.
//! - Built-in node kinds cover the engine's systems; `Custom(u32)` lets a
//!   game attach its own data (an index into its own tables).

use crate::signals::Signals;
use rail_core::{Handle, Pool};
use rail_math::{Mat4, Quat, Vec2, Vec3, Vec4};
use rail_render::{MaterialHandle, MeshHandle, Shading};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(pub Handle);

/// Local transform: translation, rotation, scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub pos: Vec3,
    pub rot: Quat,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Transform = Transform { pos: Vec3::ZERO, rot: Quat::IDENTITY, scale: Vec3::ONE };

    pub fn from_pos(pos: Vec3) -> Self {
        Self { pos, ..Self::IDENTITY }
    }

    pub fn new(pos: Vec3, rot: Quat, scale: Vec3) -> Self {
        Self { pos, rot, scale }
    }

    /// 2D transform on the XY plane: position, angle (radians, CCW), scale.
    pub fn from_2d(pos: Vec2, angle: f32, scale: Vec2) -> Self {
        Self {
            pos: Vec3::new(pos.x, pos.y, 0.0),
            rot: Quat::from_axis_angle(Vec3::Z, angle),
            scale: Vec3::new(scale.x, scale.y, 1.0),
        }
    }

    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from_trs(self.pos, self.rot, self.scale)
    }

    /// The transform of an affine matrix (no shear).
    pub fn from_mat4(m: &Mat4) -> Transform {
        let (pos, rot, scale) = m.to_trs();
        Transform { pos, rot, scale }
    }
}

/// A WorldEnvironment's sky.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sky {
    /// Colors from straight up to the horizon and below it; the sun
    /// (the scene's DirectionalLight3D) as a disk of `sun_size` degrees (0: none).
    Gradient { top: Vec3, horizon: Vec3, ground: Vec3, sun_size: f32 },
    /// An image (equirectangular, 2:1) all around; a texture handle.
    Panorama { texture: u32 },
}

impl Sky {
    pub const DEFAULT: Sky = Sky::Gradient { top: Vec3::new(0.22, 0.42, 0.75), horizon: Vec3::new(0.70, 0.78, 0.86), ground: Vec3::new(0.30, 0.28, 0.25), sun_size: 2.0 };
}

/// Where an AudioSource is heard from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioSpace {
    /// Everywhere the same (music, UI sounds): AudioSource.
    Flat,
    /// At its 2D position (pixels): AudioSource2D.
    TwoD,
    /// At its 3D position: AudioSource3D.
    ThreeD,
}

impl AudioSpace {
    pub fn type_name(self) -> &'static str {
        match self {
            AudioSpace::Flat => "AudioSource",
            AudioSpace::TwoD => "AudioSource2D",
            AudioSpace::ThreeD => "AudioSource3D",
        }
    }

    pub fn of_type(name: &str) -> Option<AudioSpace> {
        Some(match name {
            "AudioSource" => AudioSpace::Flat,
            "AudioSource2D" => AudioSpace::TwoD,
            "AudioSource3D" => AudioSpace::ThreeD,
            _ => return None,
        })
    }

    /// A new source of this kind: Master bus, 2D distances in pixels.
    pub fn new_source(self) -> NodeKind {
        let (unit_size, max_distance) = match self {
            AudioSpace::TwoD => (200.0, 2000.0),
            _ => (10.0, 0.0),
        };
        NodeKind::AudioSource { stream: u32::MAX, space: self, volume_db: 0.0, pitch: 1.0, autoplay: false, looping: false, bus: Name::new("Master"), unit_size, max_distance }
    }
}

/// Root motion of an Animator or AnimationTree: `bone`'s horizontal
/// movement and turn come out of the animation and (with `apply`) move the
/// character: the nearest KinematicBody above the animated model (with
/// collisions), else the model itself. Empty `bone`: off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RootMotionSetting {
    pub bone: Name,
    pub apply: bool,
}

impl RootMotionSetting {
    pub fn off() -> Self {
        Self { bone: Name::new(""), apply: true }
    }

    /// The bone, when root motion is on.
    pub fn bone(&self) -> Option<&str> {
        Some(self.bone.as_str()).filter(|b| !b.is_empty())
    }
}

impl Default for RootMotionSetting {
    fn default() -> Self {
        Self::off()
    }
}

/// Fixed-size node name (no allocation). Longer names are truncated.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name {
    bytes: [u8; 32],
    len: u8,
}

impl Name {
    pub const EMPTY: Name = Name { bytes: [0; 32], len: 0 };

    pub fn new(s: &str) -> Self {
        let mut n = Self { bytes: [0; 32], len: 0 };
        let mut end = s.len().min(32);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        n.bytes[..end].copy_from_slice(&s.as_bytes()[..end]);
        n.len = end as u8;
        n
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }
}

impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

/// Physics settings of a body node (StaticBody, RigidBody, KinematicBody).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    /// Collision layers the body is on (bit 0 = layer 1).
    pub layer: u32,
    /// Collision layers the body collides with.
    pub mask: u32,
    /// Surface friction: 0 = ice, 1 = rubber.
    pub friction: f32,
    /// Bounciness: 0 = no bounce, 1 = bounces back fully.
    pub bounce: f32,
    /// Mass in kg (RigidBody).
    pub mass: f32,
    /// Multiplier of gravity (RigidBody): 0 = floats, 1 = normal.
    pub gravity_scale: f32,
    /// A 2D body (XY plane, pixels) instead of a 3D one.
    pub flat: bool,
}

impl Body {
    /// Godot's defaults: layer 1, collides with layer 1, friction 1, no bounce, 1 kg.
    pub const DEFAULT: Body = Body { layer: 1, mask: 1, friction: 1.0, bounce: 0.0, mass: 1.0, gravity_scale: 1.0, flat: false };
    pub const DEFAULT_2D: Body = Body { flat: true, ..Body::DEFAULT };
}

/// What a Joint node does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JointType {
    Pin,
    Distance,
    /// HingeJoint3D: turns only around the joint node's Z axis (a door);
    /// `min..max` limit the angle in degrees (both 0: no limit).
    Hinge,
    /// SliderJoint3D: B slides along the joint node's X axis without
    /// turning (a drawer, a lift); `min..max` limit how far, in meters
    /// (both 0: no limit).
    Slider,
}

/// A collision shape. In 2D, `Box` is a rectangle (x, y), `Sphere` a circle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Box { half: Vec3 },
    Sphere { radius: f32 },
    /// Along the local Y axis; `height` includes the round ends.
    Capsule { radius: f32, height: f32 },
    /// The triangles of the body's MeshInstance3D children (static bodies).
    Mesh,
}

impl Shape {
    /// Local bounds (min, max) of the shape. `Mesh` has none of its own.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        match *self {
            Shape::Box { half } => Some((-half, half)),
            Shape::Sphere { radius } => Some((Vec3::splat(-radius), Vec3::splat(radius))),
            Shape::Capsule { radius, height } => {
                let h = (height * 0.5).max(radius);
                Some((Vec3::new(-radius, -h, -radius), Vec3::new(radius, h, radius)))
            }
            Shape::Mesh => None,
        }
    }
}

/// Where a UI control sits in its parent (the screen, or a parent
/// control): `anchor` (left, top, right, bottom) as 0..1 of the parent's
/// size, `offset` in pixels from those anchor lines. Godot-style: anchors
/// (0, 0, 0, 0) with offsets (10, 10, 110, 40) is a 100×30 box 10 px from
/// the top-left; anchors (0, 0, 1, 1) with zero offsets fills the parent.
/// Inside a container the container places the control instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiRect {
    pub anchor: [f32; 4],
    pub offset: [f32; 4],
    /// The control is never smaller than this.
    pub min_size: Vec2,
    /// In a VBox/HBox: take a share of the spare room.
    pub expand: bool,
    /// Theme for this control and the ones inside it (an index into the
    /// scene's themes, u32::MAX = the one from above, or the built-in one).
    pub theme: u32,
    /// Style fields this control sets itself (bit i = `style_fields()[i]`);
    /// the others come from the theme.
    pub overrides: u8,
}

impl UiRect {
    /// 100×40 at the top-left (a new control's default).
    pub const DEFAULT: UiRect = UiRect { anchor: [0.0; 4], offset: [0.0, 0.0, 100.0, 40.0], min_size: Vec2 { x: 0.0, y: 0.0 }, expand: false, theme: u32::MAX, overrides: 0 };
    /// Fills the parent.
    pub const FULL: UiRect = UiRect { anchor: [0.0, 0.0, 1.0, 1.0], offset: [0.0; 4], min_size: Vec2 { x: 0.0, y: 0.0 }, expand: false, theme: u32::MAX, overrides: 0 };
}

/// Alignment of text, or of children in a box container.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAlign {
    Start,
    Center,
    End,
}

/// How a TextureRect fits its image into its box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stretch {
    /// Fill the box (may distort).
    Scale,
    /// Whole image, keeping its shape, centred.
    Keep,
    /// Cover the box, keeping its shape (edges cut).
    Cover,
    /// Repeat at its own size.
    Tile,
}

/// What a UI control draws or how it arranges its children. Colors are
/// RGBA 0..1. Text (Label, Button) is the node's text (`SceneTree::text`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Widget {
    /// Nothing drawn: a box to anchor other controls in.
    Control,
    Panel { color: Vec4, border: Vec4, border_width: f32, radius: f32 },
    Label { color: Vec4, size: f32, align: UiAlign, valign: UiAlign, wrap: bool },
    Button { color: Vec4, text_color: Vec4, size: f32, radius: f32, disabled: bool },
    ProgressBar { value: f32, max: f32, fill: Vec4, back: Vec4, radius: f32, show_text: bool },
    /// `texture` indexes the scene's textures (u32::MAX = none).
    TextureRect { texture: u32, tint: Vec4, stretch: Stretch },
    VBox { separation: f32, align: UiAlign },
    HBox { separation: f32, align: UiAlign },
    Grid { columns: u32, separation: Vec2 },
    /// Insets its children by (left, top, right, bottom).
    Margin { margin: [f32; 4] },
    Center,
    /// A one-line text field; its text is the node's text. `secret` shows
    /// dots (passwords); `max_length` 0 = no limit.
    LineEdit { color: Vec4, text_color: Vec4, size: f32, radius: f32, max_length: u32, secret: bool, editable: bool },
    /// HSlider / VSlider: a bar with a knob for `value` in `min..=max`,
    /// in steps of `step` (0: any value).
    Slider { value: f32, min: f32, max: f32, step: f32, vertical: bool, fill: Vec4, back: Vec4 },
    /// A box to tick, with the node's text beside it.
    CheckBox { checked: bool, color: Vec4, text_color: Vec4, size: f32, disabled: bool },
    /// Shows its children in one column, clipped to its box; the wheel or
    /// its bar scrolls them (`scroll`: pixels from the top).
    ScrollContainer { scroll: f32, bar: Vec4 },
    /// A button that opens a list: one item per line of the node's text;
    /// `selected` is the chosen line (-1: none).
    OptionButton { selected: i32, color: Vec4, text_color: Vec4, size: f32, radius: f32 },
}

impl Widget {
    /// The default control of a Godot type name ("Label", "VBoxContainer", ...).
    pub fn default_of(type_name: &str) -> Option<Widget> {
        let white = Vec4::new(1.0, 1.0, 1.0, 1.0);
        Some(match type_name {
            "Control" => Widget::Control,
            "Panel" => Widget::Panel { color: Vec4::new(0.12, 0.13, 0.16, 0.92), border: Vec4::new(1.0, 1.0, 1.0, 0.12), border_width: 1.0, radius: 6.0 },
            "Label" => Widget::Label { color: white, size: 20.0, align: UiAlign::Start, valign: UiAlign::Center, wrap: false },
            "Button" => Widget::Button { color: Vec4::new(0.25, 0.45, 0.9, 1.0), text_color: white, size: 20.0, radius: 6.0, disabled: false },
            "ProgressBar" => Widget::ProgressBar { value: 50.0, max: 100.0, fill: Vec4::new(0.3, 0.8, 0.4, 1.0), back: Vec4::new(0.1, 0.1, 0.12, 0.9), radius: 4.0, show_text: true },
            "TextureRect" => Widget::TextureRect { texture: u32::MAX, tint: white, stretch: Stretch::Keep },
            "VBoxContainer" => Widget::VBox { separation: 8.0, align: UiAlign::Start },
            "HBoxContainer" => Widget::HBox { separation: 8.0, align: UiAlign::Start },
            "GridContainer" => Widget::Grid { columns: 2, separation: Vec2::new(8.0, 8.0) },
            "MarginContainer" => Widget::Margin { margin: [16.0; 4] },
            "CenterContainer" => Widget::Center,
            "LineEdit" => Widget::LineEdit { color: Vec4::new(0.08, 0.09, 0.11, 0.95), text_color: white, size: 20.0, radius: 4.0, max_length: 0, secret: false, editable: true },
            "HSlider" | "VSlider" => Widget::Slider { value: 50.0, min: 0.0, max: 100.0, step: 1.0, vertical: type_name == "VSlider", fill: Vec4::new(0.25, 0.45, 0.9, 1.0), back: Vec4::new(0.1, 0.1, 0.12, 0.9) },
            "CheckBox" => Widget::CheckBox { checked: false, color: Vec4::new(0.25, 0.45, 0.9, 1.0), text_color: white, size: 20.0, disabled: false },
            "ScrollContainer" => Widget::ScrollContainer { scroll: 0.0, bar: Vec4::new(1.0, 1.0, 1.0, 0.35) },
            "OptionButton" => Widget::OptionButton { selected: 0, color: Vec4::new(0.2, 0.22, 0.27, 1.0), text_color: white, size: 20.0, radius: 6.0 },
            _ => return None,
        })
    }

    /// Fields a theme styles for this type (file and Inspector names).
    pub fn style_fields(&self) -> &'static [&'static str] {
        match self {
            Widget::Panel { .. } => &["color", "border", "border_width", "radius"],
            Widget::Label { .. } => &["color", "size"],
            Widget::Button { .. } => &["color", "text_color", "size", "radius"],
            Widget::ProgressBar { .. } => &["fill", "back", "radius"],
            _ => &[],
        }
    }

    /// This control's look: its own values for the style fields in
    /// `overrides`, the theme's (`style`, same type) for the others.
    pub fn styled(&self, style: &Widget, overrides: u8) -> Widget {
        let o = |i: u8| overrides & (1 << i) != 0;
        match (*self, *style) {
            (Widget::Panel { color, border, border_width, radius }, Widget::Panel { color: c, border: b, border_width: bw, radius: r }) => Widget::Panel {
                color: if o(0) { color } else { c },
                border: if o(1) { border } else { b },
                border_width: if o(2) { border_width } else { bw },
                radius: if o(3) { radius } else { r },
            },
            (Widget::Label { color, size, align, valign, wrap }, Widget::Label { color: c, size: sz, .. }) => Widget::Label { color: if o(0) { color } else { c }, size: if o(1) { size } else { sz }, align, valign, wrap },
            (Widget::Button { color, text_color, size, radius, disabled }, Widget::Button { color: c, text_color: tc, size: sz, radius: r, .. }) => Widget::Button {
                color: if o(0) { color } else { c },
                text_color: if o(1) { text_color } else { tc },
                size: if o(2) { size } else { sz },
                radius: if o(3) { radius } else { r },
                disabled,
            },
            (Widget::ProgressBar { value, max, fill, back, radius, show_text }, Widget::ProgressBar { fill: f, back: b, radius: r, .. }) => Widget::ProgressBar {
                value,
                max,
                fill: if o(0) { fill } else { f },
                back: if o(1) { back } else { b },
                radius: if o(2) { radius } else { r },
                show_text,
            },
            (w, _) => w,
        }
    }

    pub fn is_container(&self) -> bool {
        matches!(self, Widget::VBox { .. } | Widget::HBox { .. } | Widget::Grid { .. } | Widget::Margin { .. } | Widget::Center | Widget::ScrollContainer { .. })
    }

    /// Godot's name for the control type.
    pub fn type_name(&self) -> &'static str {
        match self {
            Widget::Control => "Control",
            Widget::Panel { .. } => "Panel",
            Widget::Label { .. } => "Label",
            Widget::Button { .. } => "Button",
            Widget::ProgressBar { .. } => "ProgressBar",
            Widget::TextureRect { .. } => "TextureRect",
            Widget::VBox { .. } => "VBoxContainer",
            Widget::HBox { .. } => "HBoxContainer",
            Widget::Grid { .. } => "GridContainer",
            Widget::Margin { .. } => "MarginContainer",
            Widget::Center => "CenterContainer",
            Widget::LineEdit { .. } => "LineEdit",
            Widget::Slider { vertical: false, .. } => "HSlider",
            Widget::Slider { vertical: true, .. } => "VSlider",
            Widget::CheckBox { .. } => "CheckBox",
            Widget::ScrollContainer { .. } => "ScrollContainer",
            Widget::OptionButton { .. } => "OptionButton",
        }
    }
}

/// How a Sprite2D shows its image: a grid of `hframes` × `vframes`
/// frames (a sprite sheet, read left to right, top to bottom), the
/// `frame` shown, mirrored by `flip_h` / `flip_v`, and its `opacity`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteSheet {
    pub hframes: u16,
    pub vframes: u16,
    pub frame: u16,
    pub flip_h: bool,
    pub flip_v: bool,
    pub opacity: f32,
}

impl SpriteSheet {
    pub const DEFAULT: SpriteSheet = SpriteSheet { hframes: 1, vframes: 1, frame: 0, flip_h: false, flip_v: false, opacity: 1.0 };

    pub fn frames(&self) -> u16 {
        self.hframes.max(1).saturating_mul(self.vframes.max(1))
    }

    /// The shown frame's rectangle (x, y, w, h) in an image of `w` × `h`
    /// texels. A frame past the last shows the last.
    pub fn frame_rect(&self, w: u32, h: u32) -> [u16; 4] {
        let (hf, vf) = (self.hframes.max(1) as u32, self.vframes.max(1) as u32);
        let f = (self.frame.min(self.frames() - 1)) as u32;
        let (fw, fh) = ((w / hf).max(1), (h / vf).max(1));
        let c = |v: u32| v.min(u16::MAX as u32) as u16;
        [c((f % hf) * fw), c((f / hf) * fh), c(fw), c(fh)]
    }
}

impl Default for SpriteSheet {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A SkeletonIK3D: which bone reaches for which node.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IkSettings {
    /// The bone that reaches (its parent and grandparent bones turn).
    pub tip: Name,
    /// Path of the node to reach, from the IK node ("../Rifle/Grip").
    pub target: Name,
    /// Path of a node the middle joint bends toward ("" = as it bends now).
    pub pole: Name,
    /// 0 = the animation as it is, 1 = fully on the target.
    pub influence: f32,
    /// The tip bone also takes the target node's rotation.
    pub use_target_rotation: bool,
}

impl IkSettings {
    pub const DEFAULT: IkSettings = IkSettings { tip: Name::EMPTY, target: Name::EMPTY, pole: Name::EMPTY, influence: 1.0, use_target_rotation: false };
}

/// What a node is. Engine systems read the kinds they own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NodeKind {
    /// Plain grouping node.
    Node,
    Node3D,
    Node2D,
    /// A mesh; `material` (from a `.rmat` file) sets its surface.
    MeshInstance { mesh: MeshHandle, tint: Vec3, shading: Shading, material: Option<MaterialHandle> },
    Camera { fov: f32, near: f32, far: f32, current: bool },
    /// Directional when `range == 0`, otherwise a point light.
    /// `range > 0`: an omni light; else the sun (DirectionalLight3D), which
    /// can cast `shadow`s.
    Light { color: Vec3, intensity: f32, range: f32, shadow: bool },
    /// SpotLight3D: a cone of light along the node's -Z axis; `angle` is
    /// the cone's half angle in degrees; it fades out at `range` meters.
    /// `shadow`: it casts shadows (GPU renderer; up to 4 spots).
    SpotLight { color: Vec3, intensity: f32, range: f32, angle: f32, shadow: bool },
    /// The sky (and its brightness `energy`) drawn where nothing else is.
    /// `look`: tone mapping, sky ambient, soft shadows, SSAO, bloom, FXAA.
    WorldEnvironment { sky: Sky, energy: f32, look: rail_render::Look },
    /// A body that never moves (floors, walls). Its shapes are the
    /// `CollisionShape` children.
    StaticBody { body: Body },
    /// A body moved by the physics simulation (gravity, pushes, impulses).
    RigidBody { body: Body },
    /// A body moved by code (`move_and_collide`), stopped by other bodies.
    KinematicBody { body: Body },
    /// The shape of the body it is a child of (in the node's transform).
    CollisionShape { shape: Shape, flat: bool, disabled: bool },
    /// Holds its parent body (A) to another body (B, at path `other` from
    /// this node, like get_node; empty = a fixed point in the world).
    /// Pin: A and B swing around the joint's position, keeping their
    /// distance (on the current solver bodies do not turn). Distance: the
    /// joint's position (on A) stays `min..=max` away from B's center;
    /// `max <= 0` keeps the distance they start at (a rod).
    Joint { joint: JointType, other: Name, min: f32, max: f32, flat: bool },
    /// Trigger volume (box half extents, layer mask).
    Area { half: Vec3, mask: u32 },
    /// 2D trigger volume (rectangle half size in pixels, layer mask).
    Area2D { half: Vec2, mask: u32 },
    /// A 2D picture. Without an image (`texture` u32::MAX) a `size` rectangle
    /// in `color`; with one, a frame of the image (see `SpriteSheet`) at the
    /// frame's size in pixels, tinted by `color`.
    Sprite2D { texture: u32, size: Vec2, color: Vec3, sheet: SpriteSheet },
    /// A grid of tiles from a tileset image (`tile_size` px squares); the
    /// cells are in the library (see `tilemap`). Solid tiles collide on
    /// `collision_layer`.
    TileMap2D { texture: u32, tile_size: u16, cells: crate::tilemap::TileCellsHandle, collision_layer: u32 },
    /// 2D particles (CPUParticles2D): the same emitter as Particles3D, in
    /// scene pixels (y down).
    Particles2D { params: rail_fx::EmitterParams },
    /// Two-bone IK on the skinned model of its parent MeshInstance3D: the
    /// bone `tip` (a hand) reaches the node `target` (SkeletonIK3D).
    BoneIK { ik: IkSettings },
    /// The view of a 2D game: what is on screen follows this node.
    Camera2D { cam: crate::camera2d::Cam2D },
    /// A Sprite2D that plays named animations of its sprite sheet, kept in
    /// a `.rframes` file (see `sprite_anim`); `playback` is its playback.
    AnimatedSprite2D { texture: u32, size: Vec2, color: Vec3, sheet: SpriteSheet, frames: crate::sprite_anim::SpriteFramesHandle, playback: crate::sprite_anim::SpritePlayback },
    /// Plays a sound file (`.wav`, `.ogg`; see `AudioSpace` for where it is
    /// heard from). `stream` is an audio handle of the library (u32::MAX:
    /// none). Volume in dB, `pitch` scales speed and pitch, `bus` is the
    /// mixer bus it goes to. 2D/3D: full volume within `unit_size`, quieter
    /// further away, silent past `max_distance` (0: no limit).
    AudioSource { stream: u32, space: AudioSpace, volume_db: f32, pitch: f32, autoplay: bool, looping: bool, bus: Name, unit_size: f32, max_distance: f32 },
    /// Plays animations (`.ranim` files and glTF clips) on the nodes around
    /// it; track paths start at its parent. `autoplay` starts when the
    /// scene starts (empty = none); `speed` scales time.
    /// Runs an animation tree (`.rtree`: blend spaces, additive layers,
    /// state machines) on the nodes around it, like an Animator; scripts
    /// steer it with parameters and `travel`. Off when `active` is false.
    AnimationTree { graph: crate::library::AnimGraphHandle, active: bool, root_motion: RootMotionSetting },
    Animator { library: crate::library::AnimLibHandle, autoplay: Name, speed: f32, root_motion: RootMotionSetting },
    /// Follows a bone of the skinned model its parent MeshInstance3D shows
    /// (a sword in a hand, a hat on a head): every frame its transform is
    /// the bone's, so its children move with the animation.
    BoneAttachment { bone: Name },
    /// Sends out particles (sparks, smoke, dust): camera-facing squares
    /// that fly, fall, shrink and change color. See `rail_fx::EmitterParams`;
    /// the running emitters are `crate::particles::SceneParticles`.
    Particles3D { params: rail_fx::EmitterParams },
    /// NavigationRegion3D: bakes where agents can walk inside its box,
    /// from the static bodies (see `crate::navigation`).
    NavRegion { nav: crate::navigation::NavSettings },
    /// NavigationAgent3D: finds and follows paths for its parent (scripts
    /// set `target_position` and ask `get_next_path_position()`).
    NavAgent { agent: crate::navigation::AgentSettings },
    /// A UI control drawn over the game (screen space, see `UiRect`).
    Control { rect: UiRect, widget: Widget },
    /// Sprite3D: an image on a card in the 3D world, `pixel_size` meters
    /// per image pixel; `billboard` turns it to the camera. Lit like a mesh.
    Sprite3D { texture: u32, pixel_size: f32, color: Vec3, billboard: bool, sheet: SpriteSheet },
    /// Label3D: the node's text in the 3D world, `font_size` px tall at
    /// `pixel_size` meters per px, in `color` (not lit); `billboard` turns
    /// it to the camera.
    Label3D { font_size: f32, pixel_size: f32, color: Vec3, billboard: bool },
    /// Counts down `wait_time` seconds and then says timeout() (again and
    /// again unless `one_shot`); starts by itself when `autostart`.
    Timer { wait_time: f32, one_shot: bool, autostart: bool },
    /// Ragdoll3D, under a skinned MeshInstance3D: `start_simulation()`
    /// puts a capsule on each bone (joined at the joints, `mass` kg in all,
    /// `thickness` scales the capsules) and physics moves the bones.
    Ragdoll { mass: f32, thickness: f32 },
    /// Decal: an image laid flat on the node's ground (its XZ plane, facing
    /// +Y), `size` meters, for marks on floors and walls: put the node on
    /// the surface. Lit like the surface; transparent pixels cut out.
    /// The sheet picks a frame of a sprite sheet and sets the opacity.
    Decal { texture: u32, size: rail_math::Vec2, color: Vec3, sheet: SpriteSheet },
    /// MultiMeshInstance3D: draws each MeshInstance child `count` times,
    /// scattered in a box of half-size `extent` around the node (grass,
    /// trees, rocks). The same `seed` gives the same places; each copy is
    /// scaled `scale_min..scale_max` and turned round Y when `random_yaw`.
    /// The children are the template: not drawn where they stand.
    /// With `thin_end` > 0, copies thin out from `thin_start` to `thin_end`
    /// meters from the camera (none past it): grass and bushes cost little
    /// far away.
    MultiMesh { count: u32, extent: Vec3, seed: u32, scale_min: f32, scale_max: f32, random_yaw: bool, thin_start: f32, thin_end: f32 },
    /// Path3D: a smooth line through the points in the node's text (one
    /// `x y z` per line, node space); `closed` joins the end to the start.
    Path3D { closed: bool },
    /// PathFollow3D: a child of a Path3D placed `progress` meters along it
    /// (wraps when `looping`; turned along the path when `rotate`).
    PathFollow3D { progress: f32, looping: bool, rotate: bool },
    /// LightmapGI: bakes the light of the scene's static meshes into
    /// textures (Bake in its Inspector); the game draws them with it.
    Lightmap { settings: crate::lightmap::LightmapSettings },
    /// Game data: an index into the game's own tables.
    Custom(u32),
}

impl NodeKind {
    /// The picture of a Sprite2D or AnimatedSprite2D: image, size without
    /// an image, color and sheet.
    pub fn sprite(&self) -> Option<(u32, Vec2, Vec3, SpriteSheet)> {
        match *self {
            NodeKind::Sprite2D { texture, size, color, sheet } | NodeKind::AnimatedSprite2D { texture, size, color, sheet, .. } => Some((texture, size, color, sheet)),
            _ => None,
        }
    }

    /// The same, to change.
    pub fn sprite_mut(&mut self) -> Option<(&mut u32, &mut Vec2, &mut Vec3, &mut SpriteSheet)> {
        match self {
            NodeKind::Sprite2D { texture, size, color, sheet } | NodeKind::AnimatedSprite2D { texture, size, color, sheet, .. } => Some((texture, size, color, sheet)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Node {
    pub name: Name,
    pub kind: NodeKind,
    /// Own visibility (effective visibility also requires visible parents).
    pub visible: bool,
    local: Transform,
    global: Mat4,
    parent: Option<NodeId>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    next_sibling: Option<NodeId>,
    prev_sibling: Option<NodeId>,
    dirty: bool,
    changed: bool,
    vis_global: bool,
}

impl Node {
    pub fn local(&self) -> &Transform {
        &self.local
    }
    /// Global transform as of the last `update_transforms`.
    pub fn global(&self) -> &Mat4 {
        &self.global
    }
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }
    /// Visible itself and through all ancestors (as of the last update).
    pub fn visible_in_tree(&self) -> bool {
        self.vis_global
    }
}

pub struct SceneTree {
    /// Text of nodes that have some (Label, Button), by node slot.
    texts: Vec<Option<String>>,
    nodes: Pool<Node>,
    root: NodeId,
    /// Parent-before-child order for the transform pass.
    order: Vec<NodeId>,
    order_dirty: bool,
    stack: Vec<NodeId>,
    pub(crate) scratch: Vec<NodeId>,
    pub signals: Signals,
}

impl SceneTree {
    /// Tree with room for `capacity` nodes (including the root). Fixed.
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        let mut nodes = Pool::with_capacity(cap);
        let root = NodeId(nodes.insert(Self::make_node("root", NodeKind::Node, Transform::IDENTITY, None)).expect("capacity >= 1"));
        let mut order = Vec::with_capacity(cap);
        order.push(root);
        Self {
            texts: Vec::new(),
            nodes,
            root,
            order,
            order_dirty: false,
            stack: Vec::with_capacity(cap),
            scratch: Vec::with_capacity(cap),
            signals: Signals::new(256, 1024),
        }
    }

    fn make_node(name: &str, kind: NodeKind, local: Transform, parent: Option<NodeId>) -> Node {
        Node {
            name: Name::new(name),
            kind,
            visible: true,
            local,
            global: local.to_mat4(),
            parent,
            first_child: None,
            last_child: None,
            next_sibling: None,
            prev_sibling: None,
            dirty: true,
            changed: true,
            vis_global: true,
        }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    pub fn capacity(&self) -> usize {
        self.nodes.capacity()
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.nodes.get(id.0).is_some()
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0)
    }

    /// Mutable access to name, kind and visibility. Use `set_local` for transforms.
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.0)
    }

    /// Add a child at the end of `parent`'s children. `None` when full or
    /// `parent` is stale.
    pub fn add(&mut self, parent: NodeId, name: &str, kind: NodeKind, local: Transform) -> Option<NodeId> {
        self.nodes.get(parent.0)?;
        let id = NodeId(self.nodes.insert(Self::make_node(name, kind, local, Some(parent)))?);
        self.link_last(parent, id);
        if !self.order_dirty {
            self.order.push(id); // parent is already earlier in the order
        }
        Some(id)
    }

    fn link_last(&mut self, parent: NodeId, id: NodeId) {
        let last = self.nodes.get(parent.0).and_then(|p| p.last_child);
        if let Some(n) = self.nodes.get_mut(id.0) {
            n.parent = Some(parent);
            n.prev_sibling = last;
            n.next_sibling = None;
        }
        match last {
            Some(l) => {
                if let Some(ln) = self.nodes.get_mut(l.0) {
                    ln.next_sibling = Some(id);
                }
            }
            None => {
                if let Some(p) = self.nodes.get_mut(parent.0) {
                    p.first_child = Some(id);
                }
            }
        }
        if let Some(p) = self.nodes.get_mut(parent.0) {
            p.last_child = Some(id);
        }
    }

    fn unlink(&mut self, id: NodeId) {
        let Some(n) = self.nodes.get(id.0).copied() else { return };
        let Some(parent) = n.parent else { return };
        match n.prev_sibling {
            Some(p) => {
                if let Some(pn) = self.nodes.get_mut(p.0) {
                    pn.next_sibling = n.next_sibling;
                }
            }
            None => {
                if let Some(pp) = self.nodes.get_mut(parent.0) {
                    pp.first_child = n.next_sibling;
                }
            }
        }
        match n.next_sibling {
            Some(nx) => {
                if let Some(nn) = self.nodes.get_mut(nx.0) {
                    nn.prev_sibling = n.prev_sibling;
                }
            }
            None => {
                if let Some(pp) = self.nodes.get_mut(parent.0) {
                    pp.last_child = n.prev_sibling;
                }
            }
        }
    }

    /// Collect `id` and its descendants (pre-order) into `self.scratch`.
    pub(crate) fn collect_subtree(&mut self, id: NodeId) {
        self.scratch.clear();
        self.stack.clear();
        self.stack.push(id);
        while let Some(n) = self.stack.pop() {
            self.scratch.push(n);
            let mut c = self.nodes.get(n.0).and_then(|x| x.last_child);
            while let Some(ch) = c {
                self.stack.push(ch);
                c = self.nodes.get(ch.0).and_then(|x| x.prev_sibling);
            }
        }
    }

    /// Remove a node and its whole subtree. The root cannot be removed.
    pub fn remove(&mut self, id: NodeId) -> bool {
        if id == self.root || !self.contains(id) {
            return false;
        }
        self.unlink(id);
        self.collect_subtree(id);
        for i in 0..self.scratch.len() {
            let n = self.scratch[i];
            self.nodes.remove(n.0);
        }
        self.order_dirty = true;
        true
    }

    /// Move `id` under `new_parent` (keeps its local transform). Refuses cycles.
    pub fn reparent(&mut self, id: NodeId, new_parent: NodeId) -> bool {
        if id == self.root || !self.contains(id) || !self.contains(new_parent) {
            return false;
        }
        let mut a = Some(new_parent);
        while let Some(x) = a {
            if x == id {
                return false;
            }
            a = self.nodes.get(x.0).and_then(|n| n.parent);
        }
        self.unlink(id);
        self.link_last(new_parent, id);
        if let Some(n) = self.nodes.get_mut(id.0) {
            n.dirty = true;
        }
        self.order_dirty = true;
        true
    }

    pub fn set_local(&mut self, id: NodeId, t: Transform) {
        if let Some(n) = self.nodes.get_mut(id.0) {
            n.local = t;
            n.dirty = true;
        }
    }

    pub fn set_visible(&mut self, id: NodeId, v: bool) {
        if let Some(n) = self.nodes.get_mut(id.0) {
            if n.visible != v {
                n.visible = v;
                n.dirty = true;
            }
        }
    }

    pub fn local(&self, id: NodeId) -> Option<Transform> {
        self.nodes.get(id.0).map(|n| n.local)
    }

    /// Global transform (as of the last `update_transforms`).
    pub fn global(&self, id: NodeId) -> Option<Mat4> {
        self.nodes.get(id.0).map(|n| n.global)
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children { tree: self, cur: self.nodes.get(id.0).and_then(|n| n.first_child) }
    }

    pub fn find_child(&self, parent: NodeId, name: &str) -> Option<NodeId> {
        self.children(parent).find(|&c| self.nodes.get(c.0).is_some_and(|n| n.name.as_str() == name))
    }

    /// Find a node by path from `from`, like a script's get_node: names
    /// separated by `/`, `..` for the parent, a leading `/` for the root.
    pub fn get_node(&self, from: NodeId, path: &str) -> Option<NodeId> {
        let mut cur = if path.starts_with('/') { self.root } else { from };
        for part in path.split('/').filter(|p| !p.is_empty()) {
            cur = match part {
                "." => cur,
                ".." => self.nodes.get(cur.0)?.parent?,
                name => self.find_child(cur, name)?,
            };
        }
        Some(cur)
    }

    /// Find by slash-separated path from the root, e.g. `"level/doors/door1"`.
    pub fn find_path(&self, path: &str) -> Option<NodeId> {
        let mut cur = self.root;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            cur = self.find_child(cur, part)?;
        }
        Some(cur)
    }

    /// Nodes in parent-first order (valid after `update_transforms`).
    pub fn ordered(&self) -> &[NodeId] {
        &self.order
    }

    fn rebuild_order(&mut self) {
        self.order.clear();
        self.stack.clear();
        self.stack.push(self.root);
        while let Some(n) = self.stack.pop() {
            self.order.push(n);
            let mut c = self.nodes.get(n.0).and_then(|x| x.last_child);
            while let Some(ch) = c {
                self.stack.push(ch);
                c = self.nodes.get(ch.0).and_then(|x| x.prev_sibling);
            }
        }
        self.order_dirty = false;
    }

    /// Recompute global transforms and inherited visibility where needed.
    /// Returns how many nodes were recomputed. No allocation.
    pub fn update_transforms(&mut self) -> usize {
        if self.order_dirty {
            self.rebuild_order();
        }
        let mut n_updated = 0;
        for i in 0..self.order.len() {
            let id = self.order[i];
            let parent = match self.nodes.get(id.0) {
                Some(n) => n.parent,
                None => continue,
            };
            let (pg, pchanged, pvis) = match parent.and_then(|p| self.nodes.get(p.0)) {
                Some(p) => (p.global, p.changed, p.vis_global),
                None => (Mat4::IDENTITY, false, true),
            };
            let Some(n) = self.nodes.get_mut(id.0) else { continue };
            if n.dirty || pchanged {
                n.global = pg * n.local.to_mat4();
                n.vis_global = pvis && n.visible;
                n.dirty = false;
                n.changed = true;
                n_updated += 1;
            } else {
                n.changed = false;
            }
        }
        n_updated
    }

    /// All live nodes (pool order).
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &Node)> {
        self.nodes.iter().map(|(h, n)| (NodeId(h), n))
    }

    /// Insert a node without linking (used by prefab instancing).
    /// A node's text ("" when it has none).
    pub fn text(&self, id: NodeId) -> &str {
        if !self.contains(id) {
            return "";
        }
        self.texts.get(id.0.index as usize).and_then(|t| t.as_deref()).unwrap_or("")
    }

    /// Set a node's text (empty removes it).
    pub fn set_text(&mut self, id: NodeId, text: &str) {
        if !self.contains(id) {
            return;
        }
        let i = id.0.index as usize;
        if self.texts.len() <= i {
            self.texts.resize(i + 1, None);
        }
        self.texts[i] = (!text.is_empty()).then(|| text.to_string());
    }

    pub(crate) fn insert_raw(&mut self, parent: NodeId, node: Node) -> Option<NodeId> {
        let id = NodeId(self.nodes.insert(node)?);
        // A reused slot starts without text.
        if let Some(t) = self.texts.get_mut(id.0.index as usize) {
            *t = None;
        }
        self.link_last(parent, id);
        if !self.order_dirty {
            self.order.push(id);
        }
        Some(id)
    }

    pub(crate) fn fresh_node(name: Name, kind: NodeKind, local: Transform, visible: bool) -> Node {
        let mut n = Self::make_node("", kind, local, None);
        n.name = name;
        n.visible = visible;
        n
    }

    pub(crate) fn free_slots(&self) -> usize {
        self.nodes.capacity() - self.nodes.len()
    }

    /// Debug/test helper: capacities of all internal buffers.
    pub fn buffer_capacities(&self) -> [usize; 4] {
        [self.order.capacity(), self.stack.capacity(), self.scratch.capacity(), self.signals.capacities()]
    }
}

pub struct Children<'a> {
    tree: &'a SceneTree,
    cur: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let c = self.cur?;
        self.cur = self.tree.nodes.get(c.0).and_then(|n| n.next_sibling);
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_math::PI;

    fn approx(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn globals_compose_parent_first() {
        let mut t = SceneTree::new(16);
        let a = t.add(t.root(), "a", NodeKind::Node3D, Transform::from_pos(Vec3::new(10.0, 0.0, 0.0))).unwrap();
        let rot = Transform::new(Vec3::ZERO, Quat::from_axis_angle(Vec3::Y, PI * 0.5), Vec3::ONE);
        let b = t.add(a, "b", NodeKind::Node3D, rot).unwrap();
        let c = t.add(b, "c", NodeKind::Node3D, Transform::from_pos(Vec3::new(1.0, 0.0, 0.0))).unwrap();
        assert_eq!(t.update_transforms(), 4);
        let p = t.global(c).unwrap().transform_point(Vec3::ZERO);
        assert!(approx(p, Vec3::new(10.0, 0.0, -1.0)), "{p:?}");
        assert_eq!(t.update_transforms(), 0, "nothing dirty");
        t.set_local(b, Transform::IDENTITY);
        assert_eq!(t.update_transforms(), 2, "only b and its child");
        assert!(approx(t.global(c).unwrap().transform_point(Vec3::ZERO), Vec3::new(11.0, 0.0, 0.0)));
    }

    #[test]
    fn children_paths_remove_and_stale_ids() {
        let mut t = SceneTree::new(8);
        let lvl = t.add(t.root(), "level", NodeKind::Node, Transform::IDENTITY).unwrap();
        let d1 = t.add(lvl, "door1", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        let d2 = t.add(lvl, "door2", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        let knob = t.add(d1, "knob", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        assert_eq!(t.children(lvl).collect::<Vec<_>>(), vec![d1, d2]);
        assert_eq!(t.find_path("level/door1/knob"), Some(knob));
        assert!(t.remove(d1));
        assert!(!t.contains(knob), "subtree removed");
        assert_eq!(t.children(lvl).collect::<Vec<_>>(), vec![d2]);
        assert!(t.get(d1).is_none(), "stale id rejected");
        let d3 = t.add(lvl, "door3", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        assert_ne!(d3, d1, "slot reused with a new generation");
        t.update_transforms();
        assert_eq!(t.ordered().len(), t.len());
        assert!(!t.remove(t.root()));
    }

    #[test]
    fn capacity_is_a_hard_cap() {
        let mut t = SceneTree::new(3);
        let r = t.root();
        assert!(t.add(r, "a", NodeKind::Node, Transform::IDENTITY).is_some());
        assert!(t.add(r, "b", NodeKind::Node, Transform::IDENTITY).is_some());
        assert!(t.add(r, "c", NodeKind::Node, Transform::IDENTITY).is_none());
    }

    #[test]
    fn reparent_refuses_cycles_and_keeps_local() {
        let mut t = SceneTree::new(8);
        let a = t.add(t.root(), "a", NodeKind::Node3D, Transform::from_pos(Vec3::new(5.0, 0.0, 0.0))).unwrap();
        let b = t.add(a, "b", NodeKind::Node3D, Transform::from_pos(Vec3::new(1.0, 0.0, 0.0))).unwrap();
        assert!(!t.reparent(a, b), "cycle");
        assert!(t.reparent(b, t.root()));
        t.update_transforms();
        assert!(approx(t.global(b).unwrap().transform_point(Vec3::ZERO), Vec3::new(1.0, 0.0, 0.0)));
        assert_eq!(t.get(b).unwrap().parent(), Some(t.root()));
    }

    #[test]
    fn visibility_is_inherited() {
        let mut t = SceneTree::new(8);
        let a = t.add(t.root(), "a", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        let b = t.add(a, "b", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        t.set_visible(a, false);
        t.update_transforms();
        assert!(!t.get(b).unwrap().visible_in_tree());
        t.set_visible(a, true);
        t.update_transforms();
        assert!(t.get(b).unwrap().visible_in_tree());
    }

    #[test]
    fn churn_never_grows_buffers() {
        let mut t = SceneTree::new(64);
        let caps = t.buffer_capacities();
        let r = t.root();
        for i in 0..2000 {
            let a = t.add(r, "a", NodeKind::Node3D, Transform::from_pos(Vec3::new(i as f32, 0.0, 0.0))).unwrap();
            let b = t.add(a, "b", NodeKind::Custom(i), Transform::IDENTITY).unwrap();
            t.update_transforms();
            if i % 3 == 0 {
                t.reparent(b, r);
            }
            t.remove(a);
            if i % 3 == 0 {
                t.remove(b);
            }
            t.update_transforms();
        }
        assert_eq!(t.len(), 1);
        assert_eq!(caps, t.buffer_capacities());
    }

    #[test]
    fn transform_2d() {
        let tr = Transform::from_2d(Vec2::new(3.0, 4.0), PI * 0.5, Vec2::new(2.0, 2.0));
        let p = tr.to_mat4().transform_point(Vec3::new(1.0, 0.0, 0.0));
        assert!(approx(p, Vec3::new(3.0, 6.0, 0.0)), "{p:?}");
    }
}

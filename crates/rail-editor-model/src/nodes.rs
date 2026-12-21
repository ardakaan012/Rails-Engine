//! Node types the editor can create, with Godot's names.
//!
//! The engine stores a node as a `NodeKind`. The editor shows and creates
//! them under the names Godot users know: `MeshInstance3D`, `Camera3D`,
//! `DirectionalLight3D`, `Sprite2D`, ...

use rail_assets::Value;
use rail_math::{Vec2, Vec3};
use rail_render::Shading;
use rail_scene::{Body, JointType, Name, NodeKind, Shape};

/// Built-in meshes a `MeshInstance3D` can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive {
    Box,
    Sphere,
    Plane,
    Prism,
}

impl Primitive {
    pub const ALL: [Primitive; 4] = [Primitive::Box, Primitive::Sphere, Primitive::Plane, Primitive::Prism];

    /// What the user sees in menus.
    pub fn label(self) -> &'static str {
        match self {
            Primitive::Box => "Cube",
            Primitive::Sphere => "Sphere",
            Primitive::Plane => "Plane",
            Primitive::Prism => "Ramp",
        }
    }

    /// Resource name used in scene files (Godot's mesh class names).
    pub fn resource_name(self) -> &'static str {
        match self {
            Primitive::Box => "BoxMesh",
            Primitive::Sphere => "SphereMesh",
            Primitive::Plane => "PlaneMesh",
            Primitive::Prism => "PrismMesh",
        }
    }

    /// White mesh description: the node's color (tint) gives the color.
    pub fn desc(self) -> Value {
        let white = Value::tup(&[1.0, 1.0, 1.0]);
        match self {
            Primitive::Box => Value::st("Cuboid", vec![("half", Value::tup(&[0.5, 0.5, 0.5])), ("color", white)]),
            Primitive::Sphere => Value::st("Sphere", vec![("radius", Value::num(0.5)), ("rings", Value::num(12)), ("segments", Value::num(16)), ("color", white)]),
            Primitive::Plane => Value::st("Grid", vec![("size", Value::tup(&[2.0, 2.0])), ("div", Value::tup(&[2.0, 2.0])), ("color", white)]),
            Primitive::Prism => Value::st("Wedge", vec![("lo", Value::tup(&[-0.5, -0.5, -0.5])), ("hi", Value::tup(&[0.5, 0.5, 0.5])), ("color", white)]),
        }
    }

    pub fn from_resource_name(name: &str) -> Option<Primitive> {
        Primitive::ALL.into_iter().find(|p| p.resource_name() == name)
    }
}

/// A node the "Add Child Node" dialog can create.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewNode {
    Node,
    Node3D,
    MeshInstance3D(Primitive),
    Camera3D,
    DirectionalLight3D,
    OmniLight3D,
    SpotLight3D,
    Area3D,
    StaticBody3D,
    RigidBody3D,
    KinematicBody3D,
    CollisionShape3D,
    PinJoint3D,
    DistanceJoint3D,
    HingeJoint3D,
    SliderJoint3D,
    Node2D,
    Sprite2D,
    Sprite3D,
    Path3D,
    Ragdoll3D,
    Decal,
    MultiMesh,
    PathFollow3D,
    Label3D,
    AnimatedSprite2D,
    Camera2D,
    TileMap2D,
    Particles2D,
    SkeletonIK3D,
    StaticBody2D,
    RigidBody2D,
    KinematicBody2D,
    CollisionShape2D,
    Area2D,
    PinJoint2D,
    DistanceJoint2D,
    WorldEnvironment,
    /// AudioSource, AudioSource2D, AudioSource3D.
    Audio(rail_scene::AudioSpace),
    Animator,
    Timer,
    AnimationTree,
    BoneAttachment3D,
    /// Particles3D (shown as CPUParticles3D, Godot's name).
    Particles3D,
    NavigationRegion3D,
    LightmapGI,
    NavigationAgent3D,
    /// A UI control, by Godot type name ("Label", "VBoxContainer", ...).
    Control(&'static str),
}

impl NewNode {
    /// Bodies get a CollisionShape child when they are added.
    pub fn is_body(self) -> bool {
        matches!(self, NewNode::StaticBody3D | NewNode::RigidBody3D | NewNode::KinematicBody3D | NewNode::StaticBody2D | NewNode::RigidBody2D | NewNode::KinematicBody2D)
    }

    /// The shape node that goes with a body (3D or 2D).
    pub fn shape_for_body(self) -> NewNode {
        match self {
            NewNode::StaticBody2D | NewNode::RigidBody2D | NewNode::KinematicBody2D | NewNode::Area2D => NewNode::CollisionShape2D,
            _ => NewNode::CollisionShape3D,
        }
    }
}

/// Shape kinds a CollisionShape can have, as the Inspector lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeType {
    Box,
    Sphere,
    Capsule,
    Mesh,
}

impl ShapeType {
    pub const ALL: [ShapeType; 4] = [ShapeType::Box, ShapeType::Sphere, ShapeType::Capsule, ShapeType::Mesh];
    pub const ALL_2D: [ShapeType; 3] = [ShapeType::Box, ShapeType::Sphere, ShapeType::Capsule];

    pub fn of(s: &Shape) -> ShapeType {
        match s {
            Shape::Box { .. } => ShapeType::Box,
            Shape::Sphere { .. } => ShapeType::Sphere,
            Shape::Capsule { .. } => ShapeType::Capsule,
            Shape::Mesh => ShapeType::Mesh,
        }
    }

    /// Godot's shape resource names (2D: rectangle and circle).
    pub fn label(self, flat: bool) -> &'static str {
        match (self, flat) {
            (ShapeType::Box, false) => "Box",
            (ShapeType::Box, true) => "Rectangle",
            (ShapeType::Sphere, false) => "Sphere",
            (ShapeType::Sphere, true) => "Circle",
            (ShapeType::Capsule, _) => "Capsule",
            (ShapeType::Mesh, _) => "Mesh (from the body's meshes)",
        }
    }

    /// A fresh shape of this type: 1 m in 3D, 64 px in 2D.
    pub fn make(self, flat: bool) -> Shape {
        let u = if flat { 32.0 } else { 0.5 };
        match self {
            ShapeType::Box => Shape::Box { half: if flat { Vec3::new(u, u, 0.0) } else { Vec3::splat(u) } },
            ShapeType::Sphere => Shape::Sphere { radius: u },
            ShapeType::Capsule => Shape::Capsule { radius: u, height: u * 4.0 },
            ShapeType::Mesh => Shape::Mesh,
        }
    }
}

/// Where a node type belongs in the "Add Child Node" dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    ThreeD,
    TwoD,
    Ui,
    Other,
}

pub struct NodeTypeInfo {
    pub node: NewNode,
    /// Godot type name.
    pub type_name: &'static str,
    pub category: Category,
    pub description: &'static str,
}

/// Everything "Add Child Node" offers, in display order. `MeshInstance3D`
/// appears once; the dialog lets the user pick its mesh (Cube, Sphere, ...).
pub const ADD_NODE_TYPES: &[NodeTypeInfo] = &[
    NodeTypeInfo { node: NewNode::Node3D, type_name: "Node3D", category: Category::ThreeD, description: "An empty 3D node with a position, rotation and scale. Use it to group other 3D nodes." },
    NodeTypeInfo { node: NewNode::MeshInstance3D(Primitive::Box), type_name: "MeshInstance3D", category: Category::ThreeD, description: "Shows a 3D shape: cube, sphere, plane or ramp." },
    NodeTypeInfo { node: NewNode::Camera3D, type_name: "Camera3D", category: Category::ThreeD, description: "The camera the game is seen through when it runs." },
    NodeTypeInfo { node: NewNode::DirectionalLight3D, type_name: "DirectionalLight3D", category: Category::ThreeD, description: "Light from far away, like the sun. Its rotation sets the light direction." },
    NodeTypeInfo { node: NewNode::MultiMesh, type_name: "MultiMeshInstance3D", category: Category::ThreeD, description: "Draws its MeshInstance3D children many times, scattered in a box: grass, trees, rocks. Count, area, size and seed in the Inspector." },
    NodeTypeInfo { node: NewNode::Decal, type_name: "Decal", category: Category::ThreeD, description: "An image (PNG) laid flat on a floor or wall: marks, stains, signs on the ground. Put it on the surface; it faces the node's +Y." },
    NodeTypeInfo { node: NewNode::Ragdoll3D, type_name: "Ragdoll3D", category: Category::ThreeD, description: "Under an animated model: start_simulation() makes it fall limp (a capsule on each bone, joined at the joints); stop_simulation() gives it back to the animation." },
    NodeTypeInfo { node: NewNode::Path3D, type_name: "Path3D", category: Category::ThreeD, description: "A smooth line through points: rails, patrol routes, camera moves. Put a PathFollow3D under it to ride along." },
    NodeTypeInfo { node: NewNode::PathFollow3D, type_name: "PathFollow3D", category: Category::ThreeD, description: "Child of a Path3D: sits Progress meters along the path (scripts: progress, progress_ratio). Put what should move under it." },
    NodeTypeInfo { node: NewNode::Sprite3D, type_name: "Sprite3D", category: Category::ThreeD, description: "An image (PNG) on a flat card in the 3D world: trees far away, signs, pickups. Billboard turns it to the camera." },
    NodeTypeInfo { node: NewNode::Label3D, type_name: "Label3D", category: Category::ThreeD, description: "Text in the 3D world: names over heads, damage numbers, signs. Billboard turns it to the camera." },
    NodeTypeInfo { node: NewNode::OmniLight3D, type_name: "OmniLight3D", category: Category::ThreeD, description: "A light bulb: shines in all directions up to a range." },
    NodeTypeInfo { node: NewNode::SpotLight3D, type_name: "SpotLight3D", category: Category::ThreeD, description: "A flashlight or stage light: a cone of light along its -Z axis, up to a range." },
    NodeTypeInfo { node: NewNode::Area3D, type_name: "Area3D", category: Category::ThreeD, description: "An invisible box that notices when things enter or leave it." },
    NodeTypeInfo { node: NewNode::StaticBody3D, type_name: "StaticBody3D", category: Category::ThreeD, description: "A solid thing that never moves: floors, walls. Comes with a CollisionShape3D." },
    NodeTypeInfo { node: NewNode::RigidBody3D, type_name: "RigidBody3D", category: Category::ThreeD, description: "A solid thing moved by physics: it falls, bounces and gets pushed. Comes with a CollisionShape3D." },
    NodeTypeInfo { node: NewNode::KinematicBody3D, type_name: "KinematicBody3D", category: Category::ThreeD, description: "A solid thing your script moves (move_and_collide), like a character. Comes with a CollisionShape3D." },
    NodeTypeInfo { node: NewNode::CollisionShape3D, type_name: "CollisionShape3D", category: Category::ThreeD, description: "The solid shape of the body it is under: box, sphere, capsule or mesh." },
    NodeTypeInfo { node: NewNode::PinJoint3D, type_name: "PinJoint3D", category: Category::ThreeD, description: "Put it under a body: holds that body to another one (Node B) or to the world, turning around the joint's position. A door hinge, a hanging lamp." },
    NodeTypeInfo { node: NewNode::HingeJoint3D, type_name: "HingeJoint3D", category: Category::ThreeD, description: "Put it under a body: it turns only around the joint's Z axis (blue arrow), held to another body (Node B) or the world. A door, a lever, a wheel. Min/Max limit the angle in degrees." },
    NodeTypeInfo { node: NewNode::SliderJoint3D, type_name: "SliderJoint3D", category: Category::ThreeD, description: "Put it under a body: it slides only along the joint's X axis (red arrow) and does not turn. A drawer, a lift, a piston. Min/Max limit how far, in meters." },
    NodeTypeInfo { node: NewNode::DistanceJoint3D, type_name: "DistanceJoint3D", category: Category::ThreeD, description: "Put it under a body: keeps that body within a distance of another one (Node B) or of the world. A rope or a rod." },
    NodeTypeInfo { node: NewNode::Particles3D, type_name: "CPUParticles3D", category: Category::ThreeD, description: "Sends out particles: sparks, smoke, dust, fire, magic. Set how many, how long they live, how they fly and fall, their size and color. Scripts start them (emitting = true), restart() or emit_burst(20)." },
    NodeTypeInfo { node: NewNode::LightmapGI, type_name: "LightmapGI", category: Category::ThreeD, description: "Baked light: press Bake in its Inspector and the light on the meshes that never move (sun and lamp shadows, sky light in corners, light bounced off walls) is worked out once and kept in textures. Moving things stay lit as before." },
    NodeTypeInfo { node: NewNode::NavigationRegion3D, type_name: "NavigationRegion3D", category: Category::ThreeD, description: "Where characters can walk: a box that works out the walkable floor inside it from the static bodies (around walls, up steps and ramps). The 3D view shows it in green when the region is selected." },
    NodeTypeInfo { node: NewNode::NavigationAgent3D, type_name: "NavigationAgent3D", category: Category::ThreeD, description: "Put it under a character: finds the way to a target over the NavigationRegion3D's floor. Scripts set target_position and move toward get_next_path_position()." },
    NodeTypeInfo { node: NewNode::WorldEnvironment, type_name: "WorldEnvironment", category: Category::ThreeD, description: "The sky: a gradient with the sun, or a panorama image, drawn where nothing else is. One per scene." },
    NodeTypeInfo { node: NewNode::Node2D, type_name: "Node2D", category: Category::TwoD, description: "An empty 2D node with a position, rotation and scale. Use it to group other 2D nodes." },
    NodeTypeInfo { node: NewNode::Sprite2D, type_name: "Sprite2D", category: Category::TwoD, description: "A 2D picture: an image (or one frame of a sprite sheet), or a colored rectangle." },
    NodeTypeInfo { node: NewNode::SkeletonIK3D, type_name: "SkeletonIK3D", category: Category::ThreeD, description: "IK: a bone of the animated model above it (a hand) reaches a node (a rifle's grip), its arm bending to fit." },
    NodeTypeInfo { node: NewNode::Particles2D, type_name: "CPUParticles2D", category: Category::TwoD, description: "2D particles: sparks, dust, smoke, rain, confetti (an emitter of small dots or squares)." },
    NodeTypeInfo { node: NewNode::TileMap2D, type_name: "TileMap2D", category: Category::TwoD, description: "A grid of tiles from a tileset image: paint levels, walls and floors (solid tiles collide)." },
    NodeTypeInfo { node: NewNode::Camera2D, type_name: "Camera2D", category: Category::TwoD, description: "The view of a 2D game: put it under the character to follow it (zoom, limits, smoothing)." },
    NodeTypeInfo { node: NewNode::AnimatedSprite2D, type_name: "AnimatedSprite2D", category: Category::TwoD, description: "A 2D picture that plays named animations (walk, idle...) from a sprite sheet." },
    NodeTypeInfo { node: NewNode::StaticBody2D, type_name: "StaticBody2D", category: Category::TwoD, description: "A solid 2D thing that never moves: ground, walls. Comes with a CollisionShape2D." },
    NodeTypeInfo { node: NewNode::RigidBody2D, type_name: "RigidBody2D", category: Category::TwoD, description: "A solid 2D thing moved by physics: it falls and bounces. Comes with a CollisionShape2D." },
    NodeTypeInfo { node: NewNode::KinematicBody2D, type_name: "KinematicBody2D", category: Category::TwoD, description: "A solid 2D thing your script moves (move_and_collide), like a character. Comes with a CollisionShape2D." },
    NodeTypeInfo { node: NewNode::CollisionShape2D, type_name: "CollisionShape2D", category: Category::TwoD, description: "The solid shape of the 2D body it is under: rectangle, circle or capsule." },
    NodeTypeInfo { node: NewNode::Area2D, type_name: "Area2D", category: Category::TwoD, description: "An invisible 2D rectangle that notices when things enter or leave it." },
    NodeTypeInfo { node: NewNode::PinJoint2D, type_name: "PinJoint2D", category: Category::TwoD, description: "Put it under a 2D body: keeps it at its distance from another body (Node B) or from the joint's position." },
    NodeTypeInfo { node: NewNode::DistanceJoint2D, type_name: "DistanceJoint2D", category: Category::TwoD, description: "Put it under a 2D body: keeps it within a distance of another body (Node B) or of the joint's position. A rope." },
    NodeTypeInfo { node: NewNode::Node, type_name: "Node", category: Category::Other, description: "The most basic node, without a position. Useful for scripts that only run logic." },
    NodeTypeInfo { node: NewNode::Audio(rail_scene::AudioSpace::Flat), type_name: "AudioSource", category: Category::Other, description: "Plays a sound file (.wav, .ogg) the same everywhere: music, menu sounds. Scripts call play() and stop(); it says finished() at the end." },
    NodeTypeInfo { node: NewNode::Audio(rail_scene::AudioSpace::TwoD), type_name: "AudioSource2D", category: Category::TwoD, description: "Plays a sound at its 2D position: louder near the camera, from the left or right." },
    NodeTypeInfo { node: NewNode::Audio(rail_scene::AudioSpace::ThreeD), type_name: "AudioSource3D", category: Category::ThreeD, description: "Plays a sound at its 3D position: louder near the camera, from the side it is on." },
    NodeTypeInfo { node: NewNode::Control("Control"), type_name: "Control", category: Category::Ui, description: "A box on the screen, drawn over the game. Anchors it to an edge or corner; other controls go inside." },
    NodeTypeInfo { node: NewNode::Control("Panel"), type_name: "Panel", category: Category::Ui, description: "A colored box with rounded corners and a border: a background for menus and HUDs." },
    NodeTypeInfo { node: NewNode::Control("Label"), type_name: "Label", category: Category::Ui, description: "Text on the screen. Scripts change it: $Label.text = \"Score: 10\"." },
    NodeTypeInfo { node: NewNode::Control("Button"), type_name: "Button", category: Category::Ui, description: "A button with text. Scripts hear pressed() when it is clicked." },
    NodeTypeInfo { node: NewNode::Control("ProgressBar"), type_name: "ProgressBar", category: Category::Ui, description: "A bar that fills up: health, loading, cooldowns. Set value and max." },
    NodeTypeInfo { node: NewNode::Control("LineEdit"), type_name: "LineEdit", category: Category::Ui, description: "A box to type a line of text into (a name, a password). Scripts hear text_changed(text) and text_submitted(text) (Enter)." },
    NodeTypeInfo { node: NewNode::Control("HSlider"), type_name: "HSlider", category: Category::Ui, description: "A bar with a knob to drag left and right: volume, sensitivity. Scripts hear value_changed(value)." },
    NodeTypeInfo { node: NewNode::Control("VSlider"), type_name: "VSlider", category: Category::Ui, description: "A slider that goes up and down. Scripts hear value_changed(value)." },
    NodeTypeInfo { node: NewNode::Control("CheckBox"), type_name: "CheckBox", category: Category::Ui, description: "A box to tick with text beside it: options like Fullscreen. Scripts hear toggled(on)." },
    NodeTypeInfo { node: NewNode::Control("OptionButton"), type_name: "OptionButton", category: Category::Ui, description: "A button that opens a list to pick from (one item per line of its text): quality, language. Scripts hear item_selected(index)." },
    NodeTypeInfo { node: NewNode::Control("ScrollContainer"), type_name: "ScrollContainer", category: Category::Ui, description: "Shows the controls inside it in a column you can scroll with the wheel: long lists, inventories, settings." },
    NodeTypeInfo { node: NewNode::Control("TextureRect"), type_name: "TextureRect", category: Category::Ui, description: "An image on the screen (an icon, a logo, a picture)." },
    NodeTypeInfo { node: NewNode::Control("VBoxContainer"), type_name: "VBoxContainer", category: Category::Ui, description: "Stacks the controls inside it from top to bottom." },
    NodeTypeInfo { node: NewNode::Control("HBoxContainer"), type_name: "HBoxContainer", category: Category::Ui, description: "Lines up the controls inside it from left to right." },
    NodeTypeInfo { node: NewNode::Control("GridContainer"), type_name: "GridContainer", category: Category::Ui, description: "Puts the controls inside it in a grid with a number of columns." },
    NodeTypeInfo { node: NewNode::Control("MarginContainer"), type_name: "MarginContainer", category: Category::Ui, description: "Keeps the controls inside it away from its edges by a margin." },
    NodeTypeInfo { node: NewNode::Control("CenterContainer"), type_name: "CenterContainer", category: Category::Ui, description: "Puts the controls inside it in its middle." },
    NodeTypeInfo { node: NewNode::AnimationTree, type_name: "AnimationTree", category: Category::Other, description: "Runs an animation tree (.rtree): blend spaces (idle/walk/run by speed), additive layers and state machines. Scripts steer it: set_param(\"speed\", 3), travel(\"jump\")." },
    NodeTypeInfo { node: NewNode::BoneAttachment3D, type_name: "BoneAttachment3D", category: Category::ThreeD, description: "Follows a bone of the animated model above it (put it under the MeshInstance3D): a sword in a hand, a hat on a head. Its children move with the animation." },
    NodeTypeInfo { node: NewNode::Timer, type_name: "Timer", category: Category::Other, description: "Counts down Wait Time seconds, then says timeout() (again and again, or once with One Shot). Scripts: start(), stop(), time_left." },
    NodeTypeInfo { node: NewNode::Animator, type_name: "Animator", category: Category::Other, description: "Plays animations (.ranim files, glTF clips) on the nodes next to it: moves, turns, shows/hides, colors them, poses bones and calls script functions." },
];

/// Default name for a new node.
pub fn default_name(n: NewNode) -> &'static str {
    match n {
        NewNode::Node => "Node",
        NewNode::Node3D => "Node3D",
        NewNode::MeshInstance3D(p) => p.label(),
        NewNode::Camera3D => "Camera3D",
        NewNode::DirectionalLight3D => "DirectionalLight3D",
        NewNode::OmniLight3D => "OmniLight3D",
        NewNode::SpotLight3D => "SpotLight3D",
        NewNode::Area3D => "Area3D",
        NewNode::StaticBody3D => "StaticBody3D",
        NewNode::RigidBody3D => "RigidBody3D",
        NewNode::KinematicBody3D => "KinematicBody3D",
        NewNode::CollisionShape3D => "CollisionShape3D",
        NewNode::Node2D => "Node2D",
        NewNode::Sprite2D => "Sprite2D",
        NewNode::Sprite3D => "Sprite3D",
        NewNode::Path3D => "Path3D",
        NewNode::Ragdoll3D => "Ragdoll3D",
        NewNode::Decal => "Decal",
        NewNode::MultiMesh => "MultiMeshInstance3D",
        NewNode::PathFollow3D => "PathFollow3D",
        NewNode::Label3D => "Label3D",
        NewNode::AnimatedSprite2D => "AnimatedSprite2D",
        NewNode::Camera2D => "Camera2D",
        NewNode::TileMap2D => "TileMap2D",
        NewNode::Particles2D => "CPUParticles2D",
        NewNode::SkeletonIK3D => "SkeletonIK3D",
        NewNode::StaticBody2D => "StaticBody2D",
        NewNode::RigidBody2D => "RigidBody2D",
        NewNode::KinematicBody2D => "KinematicBody2D",
        NewNode::CollisionShape2D => "CollisionShape2D",
        NewNode::Area2D => "Area2D",
        NewNode::PinJoint3D => "PinJoint3D",
        NewNode::DistanceJoint3D => "DistanceJoint3D",
        NewNode::HingeJoint3D => "HingeJoint3D",
        NewNode::SliderJoint3D => "SliderJoint3D",
        NewNode::PinJoint2D => "PinJoint2D",
        NewNode::DistanceJoint2D => "DistanceJoint2D",
        NewNode::Audio(s) => s.type_name(),
        NewNode::WorldEnvironment => "WorldEnvironment",
        NewNode::Animator => "Animator",
        NewNode::Timer => "Timer",
        NewNode::AnimationTree => "AnimationTree",
        NewNode::BoneAttachment3D => "BoneAttachment3D",
        NewNode::Particles3D => "CPUParticles3D",
        NewNode::NavigationRegion3D => "NavigationRegion3D",
        NewNode::LightmapGI => "LightmapGI",
        NewNode::NavigationAgent3D => "NavigationAgent3D",
        NewNode::Control(t) => t,
    }
}

/// The engine node kind for a new node (meshes are filled in by the scene).
pub fn initial_kind(n: NewNode) -> NodeKind {
    match n {
        NewNode::Node => NodeKind::Node,
        NewNode::Audio(s) => s.new_source(),
        // New environments get the modern look (filmic, sky light, SSAO, bloom, FXAA).
        NewNode::WorldEnvironment => NodeKind::WorldEnvironment { sky: rail_scene::Sky::DEFAULT, energy: 1.0, look: rail_render::Look::MODERN },
        NewNode::Control(t) => {
            let rect = match t {
                "Control" | "MarginContainer" | "CenterContainer" => rail_scene::UiRect::FULL,
                "Panel" => rail_scene::UiRect { offset: [20.0, 20.0, 320.0, 220.0], ..rail_scene::UiRect::DEFAULT },
                "Label" => rail_scene::UiRect { offset: [20.0, 20.0, 220.0, 50.0], ..rail_scene::UiRect::DEFAULT },
                "Button" => rail_scene::UiRect { offset: [20.0, 20.0, 180.0, 64.0], ..rail_scene::UiRect::DEFAULT },
                "ProgressBar" => rail_scene::UiRect { offset: [20.0, 20.0, 260.0, 44.0], ..rail_scene::UiRect::DEFAULT },
                "TextureRect" => rail_scene::UiRect { offset: [20.0, 20.0, 148.0, 148.0], ..rail_scene::UiRect::DEFAULT },
                "LineEdit" => rail_scene::UiRect { offset: [20.0, 20.0, 280.0, 60.0], ..rail_scene::UiRect::DEFAULT },
                "HSlider" => rail_scene::UiRect { offset: [20.0, 20.0, 260.0, 44.0], ..rail_scene::UiRect::DEFAULT },
                "VSlider" => rail_scene::UiRect { offset: [20.0, 20.0, 44.0, 220.0], ..rail_scene::UiRect::DEFAULT },
                "CheckBox" => rail_scene::UiRect { offset: [20.0, 20.0, 240.0, 56.0], ..rail_scene::UiRect::DEFAULT },
                "OptionButton" => rail_scene::UiRect { offset: [20.0, 20.0, 220.0, 64.0], ..rail_scene::UiRect::DEFAULT },
                _ => rail_scene::UiRect { offset: [20.0, 20.0, 320.0, 320.0], ..rail_scene::UiRect::DEFAULT },
            };
            NodeKind::Control { rect, widget: rail_scene::Widget::default_of(t).unwrap_or(rail_scene::Widget::Control) }
        }
        NewNode::AnimationTree => NodeKind::AnimationTree { graph: rail_scene::AnimGraphHandle::default(), active: true, root_motion: Default::default() },
        NewNode::Timer => NodeKind::Timer { wait_time: 1.0, one_shot: false, autostart: true },
        NewNode::Animator => NodeKind::Animator { library: rail_scene::AnimLibHandle::default(), autoplay: rail_scene::Name::new(""), speed: 1.0, root_motion: Default::default() },
        NewNode::Node3D => NodeKind::Node3D,
        NewNode::BoneAttachment3D => NodeKind::BoneAttachment { bone: Name::new("") },
        NewNode::Particles3D => NodeKind::Particles3D { params: rail_scene::EmitterParams::default() },
        NewNode::LightmapGI => NodeKind::Lightmap { settings: rail_scene::lightmap::LightmapSettings::DEFAULT },
        NewNode::NavigationRegion3D => NodeKind::NavRegion { nav: rail_scene::NavSettings::default() },
        NewNode::NavigationAgent3D => NodeKind::NavAgent { agent: rail_scene::AgentSettings::default() },
        NewNode::MeshInstance3D(_) => NodeKind::MeshInstance { mesh: rail_render::MeshHandle(0), tint: Vec3::splat(0.85), shading: Shading::Flat, material: None },
        NewNode::Camera3D => NodeKind::Camera { fov: 1.2, near: 0.05, far: 500.0, current: true },
        NewNode::DirectionalLight3D => NodeKind::Light { color: Vec3::ONE, intensity: 1.0, range: 0.0, shadow: false },
        NewNode::OmniLight3D => NodeKind::Light { color: Vec3::ONE, intensity: 1.0, range: 5.0, shadow: false },
        NewNode::SpotLight3D => NodeKind::SpotLight { color: Vec3::ONE, intensity: 1.0, range: 8.0, angle: 30.0, shadow: false },
        NewNode::Area3D => NodeKind::Area { half: Vec3::splat(1.0), mask: u32::MAX },
        NewNode::StaticBody3D => NodeKind::StaticBody { body: Body::DEFAULT },
        NewNode::RigidBody3D => NodeKind::RigidBody { body: Body::DEFAULT },
        NewNode::KinematicBody3D => NodeKind::KinematicBody { body: Body::DEFAULT },
        NewNode::CollisionShape3D => NodeKind::CollisionShape { shape: ShapeType::Box.make(false), flat: false, disabled: false },
        NewNode::StaticBody2D => NodeKind::StaticBody { body: Body::DEFAULT_2D },
        NewNode::RigidBody2D => NodeKind::RigidBody { body: Body::DEFAULT_2D },
        NewNode::KinematicBody2D => NodeKind::KinematicBody { body: Body::DEFAULT_2D },
        NewNode::CollisionShape2D => NodeKind::CollisionShape { shape: ShapeType::Box.make(true), flat: true, disabled: false },
        NewNode::Area2D => NodeKind::Area2D { half: Vec2::new(32.0, 32.0), mask: u32::MAX },
        NewNode::PinJoint3D => NodeKind::Joint { joint: JointType::Pin, other: Name::new(""), min: 0.0, max: 0.0, flat: false },
        NewNode::HingeJoint3D => NodeKind::Joint { joint: JointType::Hinge, other: Name::new(""), min: 0.0, max: 0.0, flat: false },
        NewNode::SliderJoint3D => NodeKind::Joint { joint: JointType::Slider, other: Name::new(""), min: 0.0, max: 0.0, flat: false },
        NewNode::DistanceJoint3D => NodeKind::Joint { joint: JointType::Distance, other: Name::new(""), min: 0.0, max: 0.0, flat: false },
        NewNode::PinJoint2D => NodeKind::Joint { joint: JointType::Pin, other: Name::new(""), min: 0.0, max: 0.0, flat: true },
        NewNode::DistanceJoint2D => NodeKind::Joint { joint: JointType::Distance, other: Name::new(""), min: 0.0, max: 0.0, flat: true },
        NewNode::Node2D => NodeKind::Node2D,
        NewNode::Path3D => NodeKind::Path3D { closed: false },
        NewNode::Ragdoll3D => NodeKind::Ragdoll { mass: 70.0, thickness: 1.0 },
        NewNode::Decal => NodeKind::Decal { texture: u32::MAX, size: rail_math::Vec2::new(1.0, 1.0), color: Vec3::ONE, sheet: rail_scene::SpriteSheet::DEFAULT },
        NewNode::MultiMesh => NodeKind::MultiMesh { count: 100, extent: Vec3::new(10.0, 0.0, 10.0), seed: 1, scale_min: 0.8, scale_max: 1.2, random_yaw: true, thin_start: 0.0, thin_end: 0.0 },
        NewNode::PathFollow3D => NodeKind::PathFollow3D { progress: 0.0, looping: true, rotate: true },
        NewNode::Sprite3D => NodeKind::Sprite3D { texture: u32::MAX, pixel_size: 0.01, color: Vec3::ONE, billboard: false, sheet: rail_scene::SpriteSheet::DEFAULT },
        NewNode::Label3D => NodeKind::Label3D { font_size: 32.0, pixel_size: 0.005, color: Vec3::ONE, billboard: true },
        NewNode::Sprite2D => NodeKind::Sprite2D { texture: u32::MAX, size: Vec2::new(64.0, 64.0), color: Vec3::new(0.35, 0.65, 1.0), sheet: rail_scene::SpriteSheet::DEFAULT },
        NewNode::Camera2D => NodeKind::Camera2D { cam: rail_scene::Cam2D::DEFAULT },
        NewNode::SkeletonIK3D => NodeKind::BoneIK { ik: rail_scene::IkSettings::DEFAULT },
        NewNode::Particles2D => NodeKind::Particles2D { params: rail_scene::particles::default_params_2d() },
        NewNode::TileMap2D => NodeKind::TileMap2D { texture: u32::MAX, tile_size: 16, cells: rail_scene::TileCellsHandle::default(), collision_layer: 1 },
        NewNode::AnimatedSprite2D => NodeKind::AnimatedSprite2D { texture: u32::MAX, size: Vec2::new(64.0, 64.0), color: Vec3::ONE, sheet: rail_scene::SpriteSheet::DEFAULT, frames: rail_scene::SpriteFramesHandle::default(), playback: rail_scene::SpritePlayback::DEFAULT },
    }
}

/// Godot type name of a node, as shown in the Scene tree and Inspector.
/// `custom` names game-defined node types (e.g. "GridMap").
pub fn type_name(kind: &NodeKind, custom: Option<&str>) -> String {
    match kind {
        NodeKind::Node => "Node".into(),
        NodeKind::Node3D => "Node3D".into(),
        NodeKind::Node2D => "Node2D".into(),
        NodeKind::MeshInstance { .. } => "MeshInstance3D".into(),
        NodeKind::Camera { .. } => "Camera3D".into(),
        NodeKind::Light { range, .. } => if *range > 0.0 { "OmniLight3D" } else { "DirectionalLight3D" }.into(),
        NodeKind::SpotLight { .. } => "SpotLight3D".into(),
        NodeKind::StaticBody { body } => if body.flat { "StaticBody2D" } else { "StaticBody3D" }.into(),
        NodeKind::RigidBody { body } => if body.flat { "RigidBody2D" } else { "RigidBody3D" }.into(),
        NodeKind::KinematicBody { body } => if body.flat { "KinematicBody2D" } else { "KinematicBody3D" }.into(),
        NodeKind::CollisionShape { flat, .. } => if *flat { "CollisionShape2D" } else { "CollisionShape3D" }.into(),
        NodeKind::Area { .. } => "Area3D".into(),
        NodeKind::Area2D { .. } => "Area2D".into(),
        NodeKind::Joint { joint, flat, .. } => {
            let j = match joint {
                JointType::Pin => "Pin",
                JointType::Distance => "Distance",
                JointType::Hinge => "Hinge",
                JointType::Slider => "Slider",
            };
            format!("{j}Joint{}", if *flat { "2D" } else { "3D" })
        }
        NodeKind::Sprite2D { .. } => "Sprite2D".into(),
        NodeKind::Sprite3D { .. } => "Sprite3D".into(),
        NodeKind::Path3D { .. } => "Path3D".into(),
        NodeKind::Ragdoll { .. } => "Ragdoll3D".into(),
        NodeKind::Decal { .. } => "Decal".into(),
        NodeKind::MultiMesh { .. } => "MultiMeshInstance3D".into(),
        NodeKind::PathFollow3D { .. } => "PathFollow3D".into(),
        NodeKind::Label3D { .. } => "Label3D".into(),
        NodeKind::AnimatedSprite2D { .. } => "AnimatedSprite2D".into(),
        NodeKind::Camera2D { .. } => "Camera2D".into(),
        NodeKind::TileMap2D { .. } => "TileMap2D".into(),
        NodeKind::Particles2D { .. } => "CPUParticles2D".into(),
        NodeKind::BoneIK { .. } => "SkeletonIK3D".into(),
        NodeKind::AudioSource { space, .. } => space.type_name().into(),
        NodeKind::WorldEnvironment { .. } => "WorldEnvironment".into(),
        NodeKind::Animator { .. } => "Animator".into(),
        NodeKind::Timer { .. } => "Timer".into(),
        NodeKind::AnimationTree { .. } => "AnimationTree".into(),
        NodeKind::BoneAttachment { .. } => "BoneAttachment3D".into(),
        NodeKind::Particles3D { .. } => "CPUParticles3D".into(),
        NodeKind::NavRegion { .. } => "NavigationRegion3D".into(),
        NodeKind::Lightmap { .. } => "LightmapGI".into(),
        NodeKind::NavAgent { .. } => "NavigationAgent3D".into(),
        NodeKind::Control { widget, .. } => widget.type_name().into(),
        NodeKind::Custom(_) => custom.unwrap_or("Custom").to_string(),
    }
}

/// True for node kinds that live in 2D (their transform is shown as 2D).
pub fn is_2d(kind: &NodeKind) -> bool {
    match kind {
        NodeKind::Node2D | NodeKind::Sprite2D { .. } | NodeKind::AnimatedSprite2D { .. } | NodeKind::Camera2D { .. } | NodeKind::TileMap2D { .. } | NodeKind::Particles2D { .. } | NodeKind::Area2D { .. } => true,
        NodeKind::AudioSource { space, .. } => *space == rail_scene::AudioSpace::TwoD,
        NodeKind::StaticBody { body } | NodeKind::RigidBody { body } | NodeKind::KinematicBody { body } => body.flat,
        NodeKind::CollisionShape { flat, .. } | NodeKind::Joint { flat, .. } => *flat,
        _ => false,
    }
}

/// True for the body kinds (things a CollisionShape gives a shape to).
pub fn is_body(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::StaticBody { .. } | NodeKind::RigidBody { .. } | NodeKind::KinematicBody { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_godot() {
        assert_eq!(type_name(&initial_kind(NewNode::MeshInstance3D(Primitive::Box)), None), "MeshInstance3D");
        assert_eq!(type_name(&initial_kind(NewNode::DirectionalLight3D), None), "DirectionalLight3D");
        assert_eq!(type_name(&initial_kind(NewNode::OmniLight3D), None), "OmniLight3D");
        assert_eq!(type_name(&initial_kind(NewNode::Node), None), "Node");
        assert_eq!(type_name(&initial_kind(NewNode::Audio(rail_scene::AudioSpace::TwoD)), None), "AudioSource2D");
        assert_eq!(type_name(&NodeKind::Custom(3), Some("GridMap")), "GridMap");
        assert_eq!(default_name(NewNode::MeshInstance3D(Primitive::Box)), "Cube");
        for t in ADD_NODE_TYPES {
            assert!(!t.description.is_empty());
            // The dialog's name is the name the tree shows for that node.
            if !matches!(t.node, NewNode::MeshInstance3D(_)) {
                assert_eq!(type_name(&initial_kind(t.node), None), t.type_name);
                assert_eq!(is_2d(&initial_kind(t.node)), t.category == Category::TwoD, "{}", t.type_name);
            }
        }
        assert!(NewNode::RigidBody2D.is_body() && !NewNode::Area2D.is_body());
        assert_eq!(NewNode::KinematicBody2D.shape_for_body(), NewNode::CollisionShape2D);
        for t in ShapeType::ALL {
            assert_eq!(ShapeType::of(&t.make(false)), t);
        }
        for p in Primitive::ALL {
            assert_eq!(Primitive::from_resource_name(p.resource_name()), Some(p));
        }
    }
}

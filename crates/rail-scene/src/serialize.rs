//! Scene files: a node tree saved as human-readable RON.
//!
//! ```text
//! Scene(
//!     name: "Yard",
//!     resources: {
//!         "crate": Cuboid(half: (0.5, 0.5, 0.5), color: (0.6, 0.45, 0.25)),
//!         "statue": Obj("models/statue.obj"),
//!     },
//!     nodes: [
//!         (name: "Yard", kind: Node3D),
//!         (name: "Props", kind: Node3D),
//!         (name: "Crate", parent: "Props", pos: (2, 0.5, 0),
//!          kind: MeshInstance(mesh: "crate", tint: (1, 1, 1), shading: Flat)),
//!         (name: "Grid", kind: Custom("GridMap"), data: GridMap(cell: 2, rows: ["#.#"])),
//!     ],
//! )
//! ```
//!
//! The first node is the scene root; every other node names its parent by a
//! path relative to the root (`"."` = root, the default) or by index. Fields
//! at their defaults are omitted when saving. `data:` holds free-form game
//! data for a node (Godot's exported properties); the engine keeps it next
//! to the tree and hands it to the game. A scene file is also a prefab:
//! instance it any number of times.

use crate::render::MAX_MULTIMESH;
use crate::prefab::{Prefab, PrefabNode};
use crate::tree::{Body, JointType, Name, NodeId, NodeKind, RootMotionSetting, SceneTree, Shape, Stretch, Transform, UiAlign, UiRect, Widget};
use rail_assets::{parse_ron, to_ron, Value};
use rail_math::{Quat, Vec2, Vec3, Vec4};
use rail_render::{MaterialHandle, MeshHandle, Shading};

/// The fields Sprite2D and AnimatedSprite2D share (defaults left out).
fn sprite_fields(res: &dyn SceneResources, texture: u32, size: Vec2, color: Vec3, sheet: crate::tree::SpriteSheet) -> Vec<(&'static str, Value)> {
    let mut f = Vec::new();
    if let Some(p) = res.texture_path(texture).filter(|_| texture != u32::MAX) {
        f.push(("texture", Value::str(&p)));
    }
    f.push(("size", Value::tup(&[size.x, size.y])));
    f.push(("color", v3(color)));
    let d = crate::tree::SpriteSheet::DEFAULT;
    if sheet.hframes != d.hframes {
        f.push(("hframes", Value::num(sheet.hframes)));
    }
    if sheet.vframes != d.vframes {
        f.push(("vframes", Value::num(sheet.vframes)));
    }
    if sheet.frame != d.frame {
        f.push(("frame", Value::num(sheet.frame)));
    }
    if sheet.flip_h {
        f.push(("flip_h", Value::Bool(true)));
    }
    if sheet.flip_v {
        f.push(("flip_v", Value::Bool(true)));
    }
    if sheet.opacity != d.opacity {
        f.push(("opacity", Value::num(sheet.opacity)));
    }
    f
}

/// Read the fields Sprite2D and AnimatedSprite2D share.
fn read_sprite(v: &Value, res: &mut dyn SceneResources) -> Result<(u32, Vec2, Vec3, crate::tree::SpriteSheet), String> {
    let f = |k: &str| v.get(k);
    let size = match f("size") {
        Some(s) => s.floats::<2>().map(|a| Vec2::new(a[0], a[1])).ok_or("size must be (w, h)")?,
        None => Vec2::new(1.0, 1.0),
    };
    // An image file; older files wrote a number here (none).
    let texture = match f("texture").and_then(|t| t.as_str()) {
        Some(p) if !p.is_empty() => res.texture(p)?,
        _ => u32::MAX,
    };
    let d = crate::tree::SpriteSheet::DEFAULT;
    let count = |k: &str, def: u16| -> Result<u16, String> { Ok(int(f(k), def as u32)?.clamp(1, 256) as u16) };
    let hframes = count("hframes", d.hframes)?;
    let vframes = count("vframes", d.vframes)?;
    let flag = |k: &str| -> Result<bool, String> {
        match f(k) {
            None => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => Err(format!("{k} must be true or false")),
        }
    };
    let sheet = crate::tree::SpriteSheet {
        hframes,
        vframes,
        frame: (int(f("frame"), 0)?.min(u16::MAX as u32) as u16).min(hframes * vframes - 1),
        flip_h: flag("flip_h")?,
        flip_v: flag("flip_v")?,
        opacity: num(f("opacity"), 1.0)?.clamp(0.0, 1.0),
    };
    Ok((texture, size, read_v3(f("color"), Vec3::ONE)?, sheet))
}

/// Name ↔ handle mapping for things a scene refers to.
pub trait SceneResources {
    /// An AnimatedSprite2D's animations file (`.rframes`).
    fn sprite_frames(&mut self, path: &str) -> Result<u32, String> {
        Err(format!("cannot load animations '{path}' here"))
    }
    fn sprite_frames_path(&self, _h: u32) -> Option<String> {
        None
    }
    /// Keep a TileMap2D's cells (read from the scene) and name them.
    fn tile_cells_add(&mut self, _cells: crate::tilemap::TileCells) -> Result<u32, String> {
        Err("tile maps are not supported here".into())
    }
    /// A TileMap2D's cells, to save.
    fn tile_cells(&self, _h: u32) -> Option<crate::tilemap::TileCells> {
        None
    }

    /// Resolve (and if needed create) the mesh `name`; `desc` is its entry in
    /// the file's `resources` table, if any.
    fn mesh(&mut self, name: &str, desc: Option<&Value>) -> Result<MeshHandle, String>;
    fn mesh_name(&self, h: MeshHandle) -> Option<String>;
    /// Description to write into `resources` when saving (None = omit).
    fn mesh_desc(&self, h: MeshHandle) -> Option<Value>;
    /// Stable id for a custom node type name.
    fn custom_id(&mut self, name: &str) -> u32;
    fn custom_name(&self, id: u32) -> Option<String>;
    /// Resolve a material file path (relative to the project).
    fn material(&mut self, path: &str) -> Result<MaterialHandle, String> {
        Err(format!("material \"{path}\": materials cannot be loaded here"))
    }
    fn material_path(&self, _h: MaterialHandle) -> Option<String> {
        None
    }
    /// Resolve an Animator's animation files.
    fn anim_library(&mut self, paths: &[String]) -> Result<crate::library::AnimLibHandle, String> {
        if paths.is_empty() {
            return Ok(crate::library::AnimLibHandle::default());
        }
        Err("animations cannot be loaded here".into())
    }
    fn anim_paths(&self, _h: crate::library::AnimLibHandle) -> Vec<String> {
        Vec::new()
    }
    /// Text of a scene file instanced by another scene (`instance: "x.rscn"`).
    fn scene_file(&mut self, path: &str) -> Result<String, String> {
        Err(format!("scene \"{path}\": instanced scenes cannot be loaded here"))
    }
    /// An instanced scene could not be loaded: `true` keeps the instance as
    /// an empty node (the editor, so the scene still opens), `false` makes
    /// it an error (the game).
    fn instance_placeholder(&mut self, _path: &str, _error: &str) -> bool {
        false
    }
    /// Resolve an AnimationTree's tree file.
    fn anim_graph(&mut self, path: &str) -> Result<crate::library::AnimGraphHandle, String> {
        if path.is_empty() {
            return Ok(crate::library::AnimGraphHandle::default());
        }
        Err("animation trees cannot be loaded here".into())
    }
    fn anim_graph_path(&self, _h: crate::library::AnimGraphHandle) -> Option<String> {
        None
    }
    /// Resolve an image file (a TextureRect's).
    fn texture(&mut self, path: &str) -> Result<u32, String> {
        Err(format!("image \"{path}\": images cannot be loaded here"))
    }
    fn texture_path(&self, _h: u32) -> Option<String> {
        None
    }
    /// Resolve a UI theme file (`.rtheme`).
    fn theme(&mut self, path: &str) -> Result<u32, String> {
        Err(format!("theme \"{path}\": themes cannot be loaded here"))
    }
    fn audio(&mut self, path: &str) -> Result<u32, String> {
        Err(format!("sound \"{path}\": sounds cannot be loaded here"))
    }
    fn audio_path(&self, _h: u32) -> Option<String> {
        None
    }
    fn theme_path(&self, _h: u32) -> Option<String> {
        None
    }
}

fn rgba(c: Vec4) -> Value {
    Value::tup(&[c.x, c.y, c.z, c.w])
}

fn read_rgba(v: Option<&Value>, def: Vec4) -> Result<Vec4, String> {
    match v {
        None => Ok(def),
        Some(v) => {
            let it = v.items();
            let n: Result<Vec<f32>, _> = it.iter().map(|x| x.as_f32().ok_or("colors are (r, g, b) or (r, g, b, a), 0..1")).collect();
            let n = n?;
            match n.len() {
                3 => Ok(Vec4::new(n[0], n[1], n[2], 1.0)),
                4 => Ok(Vec4::new(n[0], n[1], n[2], n[3])),
                _ => Err("colors are (r, g, b) or (r, g, b, a), 0..1".into()),
            }
        }
    }
}

fn align_name(a: UiAlign) -> &'static str {
    match a {
        UiAlign::Start => "Start",
        UiAlign::Center => "Center",
        UiAlign::End => "End",
    }
}

fn read_align(v: Option<&Value>, def: UiAlign) -> Result<UiAlign, String> {
    Ok(match v.and_then(|x| x.as_ident()) {
        None => def,
        Some("Start") => UiAlign::Start,
        Some("Center") => UiAlign::Center,
        Some("End") => UiAlign::End,
        Some(o) => return Err(format!("unknown align '{o}' (Start, Center, End)")),
    })
}

const STRETCH: [(Stretch, &str); 4] = [(Stretch::Scale, "Scale"), (Stretch::Keep, "Keep"), (Stretch::Cover, "Cover"), (Stretch::Tile, "Tile")];

fn control_to_value(rect: &UiRect, w: &Widget, res: &dyn SceneResources) -> Value {
    let mut f: Vec<(&str, Value)> = vec![("anchor", Value::tup(&rect.anchor)), ("offset", Value::tup(&rect.offset))];
    if rect.min_size != Vec2::ZERO {
        f.push(("min_size", Value::tup(&[rect.min_size.x, rect.min_size.y])));
    }
    if rect.expand {
        f.push(("expand", Value::Bool(true)));
    }
    match *w {
        Widget::Control | Widget::Center => {}
        Widget::Panel { color, border, border_width, radius } => {
            f.extend([("color", rgba(color)), ("border", rgba(border)), ("border_width", Value::num(border_width)), ("radius", Value::num(radius))]);
        }
        Widget::Label { color, size, align, valign, wrap } => {
            f.extend([("color", rgba(color)), ("size", Value::num(size)), ("align", Value::ident(align_name(align))), ("valign", Value::ident(align_name(valign))), ("wrap", Value::Bool(wrap))]);
        }
        Widget::Button { color, text_color, size, radius, disabled } => {
            f.extend([("color", rgba(color)), ("text_color", rgba(text_color)), ("size", Value::num(size)), ("radius", Value::num(radius)), ("disabled", Value::Bool(disabled))]);
        }
        Widget::ProgressBar { value, max, fill, back, radius, show_text } => {
            f.extend([("value", Value::num(value)), ("max", Value::num(max)), ("fill", rgba(fill)), ("back", rgba(back)), ("radius", Value::num(radius)), ("show_text", Value::Bool(show_text))]);
        }
        Widget::TextureRect { texture, tint, stretch } => {
            if let Some(p) = res.texture_path(texture) {
                f.push(("texture", Value::str(&p)));
            }
            f.extend([("tint", rgba(tint)), ("stretch", Value::ident(STRETCH.iter().find(|s| s.0 == stretch).map(|s| s.1).unwrap_or("Keep")))]);
        }
        Widget::VBox { separation, align } | Widget::HBox { separation, align } => {
            f.extend([("separation", Value::num(separation)), ("align", Value::ident(align_name(align)))]);
        }
        Widget::Grid { columns, separation } => {
            f.extend([("columns", Value::num(columns)), ("separation", Value::tup(&[separation.x, separation.y]))]);
        }
        Widget::Margin { margin } => f.push(("margin", Value::tup(&margin))),
        Widget::LineEdit { color, text_color, size, radius, max_length, secret, editable } => {
            f.extend([("color", rgba(color)), ("text_color", rgba(text_color)), ("size", Value::num(size)), ("radius", Value::num(radius)), ("max_length", Value::num(max_length)), ("secret", Value::Bool(secret)), ("editable", Value::Bool(editable))]);
        }
        Widget::Slider { value, min, max, step, fill, back, .. } => {
            f.extend([("value", Value::num(value)), ("min", Value::num(min)), ("max", Value::num(max)), ("step", Value::num(step)), ("fill", rgba(fill)), ("back", rgba(back))]);
        }
        Widget::CheckBox { checked, color, text_color, size, disabled } => {
            f.extend([("checked", Value::Bool(checked)), ("color", rgba(color)), ("text_color", rgba(text_color)), ("size", Value::num(size)), ("disabled", Value::Bool(disabled))]);
        }
        Widget::ScrollContainer { scroll, bar } => f.extend([("scroll", Value::num(scroll)), ("bar", rgba(bar))]),
        Widget::OptionButton { selected, color, text_color, size, radius } => {
            f.extend([("selected", Value::num(selected)), ("color", rgba(color)), ("text_color", rgba(text_color)), ("size", Value::num(size)), ("radius", Value::num(radius))]);
        }
    }
    // Style fields only when the control overrides them (else: the theme's).
    let style = w.style_fields();
    let f: Vec<(&str, Value)> = f.into_iter().filter(|(k, _)| style.iter().position(|s| s == k).is_none_or(|i| rect.overrides & (1 << i) != 0)).collect();
    let mut f = f;
    if let Some(p) = res.theme_path(rect.theme) {
        f.insert(2, ("theme", Value::str(&p)));
    }
    Value::st(w.type_name(), f)
}

fn control_from_value(type_name: &str, v: &Value, res: &mut dyn SceneResources) -> Result<Option<NodeKind>, String> {
    let Some(def) = Widget::default_of(type_name) else { return Ok(None) };
    let f = |k: &str| v.get(k);
    let four = |k: &str, d: [f32; 4]| -> Result<[f32; 4], String> {
        match f(k) {
            None => Ok(d),
            Some(x) => x.floats::<4>().ok_or_else(|| format!("{k} is (left, top, right, bottom)")),
        }
    };
    let min = f("min_size").and_then(|m| m.floats::<2>()).map(|m| Vec2::new(m[0], m[1])).unwrap_or(Vec2::ZERO);
    // Style fields written in the file are this control's own (overrides).
    let mut overrides = 0u8;
    for (i, name) in def.style_fields().iter().enumerate() {
        if f(name).is_some() {
            overrides |= 1 << i;
        }
    }
    let theme = match f("theme").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
        Some(p) => res.theme(p)?,
        None => u32::MAX,
    };
    let rect = UiRect { anchor: four("anchor", UiRect::DEFAULT.anchor)?, offset: four("offset", UiRect::DEFAULT.offset)?, min_size: min, expand: f("expand").and_then(|b| b.as_bool()).unwrap_or(false), theme, overrides };
    let b = |k: &str, d: bool| f(k).and_then(|x| x.as_bool()).unwrap_or(d);
    let widget = match def {
        Widget::Control | Widget::Center => def,
        Widget::Panel { color, border, border_width, radius } => {
            Widget::Panel { color: read_rgba(f("color"), color)?, border: read_rgba(f("border"), border)?, border_width: num(f("border_width"), border_width)?, radius: num(f("radius"), radius)? }
        }
        Widget::Label { color, size, align, valign, wrap } => Widget::Label {
            color: read_rgba(f("color"), color)?,
            size: num(f("size"), size)?.clamp(1.0, 512.0),
            align: read_align(f("align"), align)?,
            valign: read_align(f("valign"), valign)?,
            wrap: b("wrap", wrap),
        },
        Widget::Button { color, text_color, size, radius, disabled } => Widget::Button {
            color: read_rgba(f("color"), color)?,
            text_color: read_rgba(f("text_color"), text_color)?,
            size: num(f("size"), size)?.clamp(1.0, 512.0),
            radius: num(f("radius"), radius)?,
            disabled: b("disabled", disabled),
        },
        Widget::ProgressBar { value, max, fill, back, radius, show_text } => Widget::ProgressBar {
            value: num(f("value"), value)?,
            max: num(f("max"), max)?,
            fill: read_rgba(f("fill"), fill)?,
            back: read_rgba(f("back"), back)?,
            radius: num(f("radius"), radius)?,
            show_text: b("show_text", show_text),
        },
        Widget::TextureRect { tint, stretch, .. } => {
            let texture = match f("texture").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                Some(p) => res.texture(p)?,
                None => u32::MAX,
            };
            let stretch = match f("stretch").and_then(|s| s.as_ident()) {
                None => stretch,
                Some(n) => STRETCH.iter().find(|s| s.1 == n).map(|s| s.0).ok_or_else(|| format!("unknown stretch '{n}' (Scale, Keep, Cover, Tile)"))?,
            };
            Widget::TextureRect { texture, tint: read_rgba(f("tint"), tint)?, stretch }
        }
        Widget::VBox { separation, align } => Widget::VBox { separation: num(f("separation"), separation)?, align: read_align(f("align"), align)? },
        Widget::HBox { separation, align } => Widget::HBox { separation: num(f("separation"), separation)?, align: read_align(f("align"), align)? },
        Widget::Grid { columns, separation } => Widget::Grid {
            columns: int(f("columns"), columns)?.max(1),
            separation: f("separation").and_then(|s| s.floats::<2>()).map(|s| Vec2::new(s[0], s[1])).unwrap_or(separation),
        },
        Widget::Margin { margin } => Widget::Margin { margin: four("margin", margin)? },
        Widget::LineEdit { color, text_color, size, radius, max_length, secret, editable } => Widget::LineEdit {
            color: read_rgba(f("color"), color)?,
            text_color: read_rgba(f("text_color"), text_color)?,
            size: num(f("size"), size)?.clamp(1.0, 512.0),
            radius: num(f("radius"), radius)?,
            max_length: int(f("max_length"), max_length)?,
            secret: b("secret", secret),
            editable: b("editable", editable),
        },
        Widget::Slider { value, min, max, step, vertical, fill, back } => Widget::Slider {
            value: num(f("value"), value)?,
            min: num(f("min"), min)?,
            max: num(f("max"), max)?,
            step: num(f("step"), step)?.max(0.0),
            vertical,
            fill: read_rgba(f("fill"), fill)?,
            back: read_rgba(f("back"), back)?,
        },
        Widget::CheckBox { checked, color, text_color, size, disabled } => Widget::CheckBox {
            checked: b("checked", checked),
            color: read_rgba(f("color"), color)?,
            text_color: read_rgba(f("text_color"), text_color)?,
            size: num(f("size"), size)?.clamp(1.0, 512.0),
            disabled: b("disabled", disabled),
        },
        Widget::ScrollContainer { scroll, bar } => Widget::ScrollContainer { scroll: num(f("scroll"), scroll)?.max(0.0), bar: read_rgba(f("bar"), bar)? },
        Widget::OptionButton { selected, color, text_color, size, radius } => Widget::OptionButton {
            selected: num(f("selected"), selected as f32)? as i32,
            color: read_rgba(f("color"), color)?,
            text_color: read_rgba(f("text_color"), text_color)?,
            size: num(f("size"), size)?.clamp(1.0, 512.0),
            radius: num(f("radius"), radius)?,
        },
    };
    Ok(Some(NodeKind::Control { rect, widget }))
}

/// A parsed scene: nodes as a prefab plus per-node game data.
#[derive(Clone, Debug, Default)]
pub struct SceneDoc {
    pub name: String,
    pub prefab: Prefab,
    /// `(node index, data)` for nodes with a `data:` field.
    pub data: Vec<(usize, Value)>,
    /// Nodes that are instances of another scene file (`instance: "x.rscn"`).
    pub instances: Vec<(usize, Instance)>,
    /// Nodes that came from an instanced scene (below an instance node):
    /// not saved, since they come from the scene file. Sorted.
    pub owned: Vec<usize>,
}

/// An instance of another scene: the node is that scene's root, with its
/// own name, place and (if set) text and data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Instance {
    /// Scene file, relative to the project.
    pub path: String,
    /// The instanced scene's root text and data, so saving writes only what
    /// differs from them.
    pub text: String,
    pub data: Option<Value>,
    /// Scene files this instance reads, nested ones included.
    pub files: Vec<String>,
    /// The scene could not be loaded (editor placeholder): an empty node.
    pub missing: bool,
    /// The instanced scene's other nodes as its file has them: (path below
    /// the instance, node, text). Nodes changed here are saved as
    /// `overrides` (only what differs from these).
    pub base: Vec<(String, PrefabNode, String)>,
}

/// Path of node `j` below node `top` (names joined by "/"), or None when
/// `j` is not below it.
pub fn path_below(nodes: &[PrefabNode], top: usize, j: usize) -> Option<String> {
    let mut parts = Vec::new();
    let mut cur = j;
    while cur != top {
        parts.push(nodes[cur].name.as_str());
        cur = nodes[cur].parent? as usize;
    }
    parts.reverse();
    Some(parts.join("/"))
}

/// Instances nest at most this deep.
pub const INSTANCE_DEPTH: usize = 8;

pub(crate) fn v3(v: Vec3) -> Value {
    Value::tup(&[v.x, v.y, v.z])
}

/// `root_motion: "hips"` (and `root_motion_apply: false` when the engine
/// should not move the character), only when root motion is on.
fn write_root_motion(f: &mut Vec<(&'static str, Value)>, rm: RootMotionSetting) {
    if let Some(bone) = rm.bone() {
        f.push(("root_motion", Value::str(bone)));
        if !rm.apply {
            f.push(("root_motion_apply", Value::Bool(false)));
        }
    }
}

fn read_root_motion<'v>(f: &impl Fn(&str) -> Option<&'v Value>) -> RootMotionSetting {
    RootMotionSetting { bone: Name::new(f("root_motion").and_then(|b| b.as_str()).unwrap_or("")), apply: f("root_motion_apply").and_then(|a| a.as_bool()).unwrap_or(true) }
}

pub(crate) fn read_v3(v: Option<&Value>, def: Vec3) -> Result<Vec3, String> {
    match v {
        None => Ok(def),
        Some(v) => v.floats::<3>().map(|a| Vec3::new(a[0], a[1], a[2])).ok_or_else(|| "expected (x, y, z)".to_string()),
    }
}

pub(crate) fn num(v: Option<&Value>, def: f32) -> Result<f32, String> {
    match v {
        None => Ok(def),
        Some(v) => v.as_f32().ok_or_else(|| "expected a number".to_string()),
    }
}

fn int(v: Option<&Value>, def: u32) -> Result<u32, String> {
    match v {
        None => Ok(def),
        Some(v) => v.as_u32().ok_or_else(|| "expected a non-negative integer".to_string()),
    }
}

/// A WorldEnvironment's look: only what differs from the classic look.
fn look_to_fields(l: &rail_render::Look, f: &mut Vec<(&'static str, Value)>, res: &dyn SceneResources) {
    let c = rail_render::Look::CLASSIC;
    if l.filmic {
        f.push(("tonemap", Value::ident("Aces")));
    }
    let nums = [
        ("exposure", l.exposure, c.exposure),
        ("sky_ambient", l.sky_ambient, c.sky_ambient),
        ("shadow_softness", l.shadow_softness, c.shadow_softness),
        ("ssao", l.ssao, c.ssao),
        ("ssao_radius", l.ssao_radius, c.ssao_radius),
        ("bloom", l.bloom, c.bloom),
        ("bloom_threshold", l.bloom_threshold, c.bloom_threshold),
    ];
    for (k, v, d) in nums {
        if v != d {
            f.push((k, Value::num(v)));
        }
    }
    if l.fxaa {
        f.push(("fxaa", Value::Bool(true)));
    }
    // Height fog: only when it is on.
    let (g, o) = (&l.fog, rail_render::HeightFog::OFF);
    if g.is_on() {
        f.push(("fog_color", Value::tup(&[g.color.x, g.color.y, g.color.z])));
        let fog = [("fog_density", g.density, -1.0), ("fog_height", g.height, o.height), ("fog_falloff", g.falloff, o.falloff), ("fog_start", g.start, o.start), ("fog_sun_scatter", g.sun_scatter, o.sun_scatter), ("volumetric_fog", g.volumetric, o.volumetric)];
        for (k, v, d) in fog {
            if v != d {
                f.push((k, Value::num(v)));
            }
        }
    }
    // Color grading: what differs from neutral.
    let (g, n) = (&l.grade, rail_render::ColorGrade::NEUTRAL);
    if let Some(t) = g.lut {
        f.push(("grade_lut", Value::str(&res.texture_path(t.0).unwrap_or_default())));
    }
    let nums = [("lut_strength", g.lut_strength, n.lut_strength), ("saturation", g.saturation, n.saturation), ("contrast", g.contrast, n.contrast), ("tint_strength", g.tint_strength, n.tint_strength), ("vignette", g.vignette, n.vignette), ("grain", g.grain, n.grain)];
    for (k, v, d) in nums {
        if v != d {
            f.push((k, Value::num(v)));
        }
    }
    for (k, v) in [("shadows_tint", g.shadows), ("midtones_tint", g.midtones), ("highlights_tint", g.highlights)] {
        if v != Vec3::ONE {
            f.push((k, Value::tup(&[v.x, v.y, v.z])));
        }
    }
    // Wind: only when it blows.
    let w = &l.wind;
    if w.strength > 0.0 {
        f.push(("wind_strength", Value::num(w.strength)));
        f.push(("wind_direction", Value::num(w.direction)));
        f.push(("wind_speed", Value::num(w.speed)));
    }
}

fn look_from_fields<'v>(f: &impl Fn(&str) -> Option<&'v Value>, res: &mut dyn SceneResources) -> Result<rail_render::Look, String> {
    let c = rail_render::Look::CLASSIC;
    let filmic = match f("tonemap").map(|t| t.as_ident().or(t.as_str()).unwrap_or("")) {
        None => false,
        Some("Aces" | "ACES" | "Filmic") => true,
        Some("Linear" | "None" | "") => false,
        Some(other) => return Err(format!("tonemap must be Aces or Linear, not '{other}'")),
    };
    Ok(rail_render::Look {
        filmic,
        exposure: num(f("exposure"), c.exposure)?,
        sky_ambient: num(f("sky_ambient"), c.sky_ambient)?,
        shadow_softness: num(f("shadow_softness"), c.shadow_softness)?,
        ssao: num(f("ssao"), c.ssao)?,
        ssao_radius: num(f("ssao_radius"), c.ssao_radius)?,
        bloom: num(f("bloom"), c.bloom)?,
        bloom_threshold: num(f("bloom_threshold"), c.bloom_threshold)?,
        fxaa: f("fxaa").and_then(|b| b.as_bool()).unwrap_or(false),
        fog: {
            let o = rail_render::HeightFog::OFF;
            rail_render::HeightFog {
                color: read_v3(f("fog_color"), o.color)?,
                density: num(f("fog_density"), o.density)?,
                height: num(f("fog_height"), o.height)?,
                falloff: num(f("fog_falloff"), o.falloff)?,
                start: num(f("fog_start"), o.start)?,
                sun_scatter: num(f("fog_sun_scatter"), o.sun_scatter)?,
                volumetric: num(f("volumetric_fog"), o.volumetric)?,
            }
        },
        grade: {
            let n = rail_render::ColorGrade::NEUTRAL;
            let lut = match f("grade_lut").and_then(|v| v.as_str()).map(str::trim).filter(|p| !p.is_empty()) {
                Some(p) => Some(rail_render::TextureHandle(res.texture(p)?)),
                None => None,
            };
            rail_render::ColorGrade {
                lut,
                lut_strength: num(f("lut_strength"), n.lut_strength)?,
                saturation: num(f("saturation"), n.saturation)?,
                contrast: num(f("contrast"), n.contrast)?,
                shadows: read_v3(f("shadows_tint"), n.shadows)?,
                midtones: read_v3(f("midtones_tint"), n.midtones)?,
                highlights: read_v3(f("highlights_tint"), n.highlights)?,
                tint_strength: num(f("tint_strength"), n.tint_strength)?,
                vignette: num(f("vignette"), n.vignette)?,
                grain: num(f("grain"), n.grain)?,
            }
        },
        wind: {
            let c = rail_render::Wind::CALM;
            rail_render::Wind { direction: num(f("wind_direction"), c.direction)?, strength: num(f("wind_strength"), c.strength)?, speed: num(f("wind_speed"), c.speed)? }
        },
    }
    .sanitized())
}

fn shading_name(s: Shading) -> &'static str {
    match s {
        Shading::Flat => "Flat",
        Shading::Vertex => "Vertex",
        Shading::Unlit => "Unlit",
        // Only made at load time; a saved node keeps its own shading.
        Shading::Baked | Shading::Decal => "Flat",
    }
}

fn body_to_value(name: &str, b: &Body, rigid: bool) -> Value {
    let mut f = vec![("layer", Value::num(b.layer)), ("mask", Value::num(b.mask)), ("friction", Value::num(b.friction)), ("bounce", Value::num(b.bounce))];
    if rigid {
        f.push(("mass", Value::num(b.mass)));
        f.push(("gravity_scale", Value::num(b.gravity_scale)));
    }
    let name = if b.flat { format!("{name}2D") } else { name.to_string() };
    Value::st(&name, f)
}

fn body_from_value(v: &Value, flat: bool) -> Result<Body, String> {
    let d = Body::DEFAULT;
    let f = |k: &str| v.get(k);
    Ok(Body {
        layer: int(f("layer"), d.layer)?,
        mask: int(f("mask"), d.mask)?,
        friction: num(f("friction"), d.friction)?,
        bounce: num(f("bounce"), d.bounce)?,
        mass: num(f("mass"), d.mass)?.max(0.001),
        gravity_scale: num(f("gravity_scale"), d.gravity_scale)?,
        flat,
    })
}

fn shape_to_value(s: &Shape) -> Value {
    match *s {
        Shape::Box { half } => Value::st("Box", vec![("half", v3(half))]),
        Shape::Sphere { radius } => Value::st("Sphere", vec![("radius", Value::num(radius))]),
        Shape::Capsule { radius, height } => Value::st("Capsule", vec![("radius", Value::num(radius)), ("height", Value::num(height))]),
        Shape::Mesh => Value::ident("Mesh"),
    }
}

fn shape_from_value(v: &Value) -> Result<Shape, String> {
    let f = |k: &str| v.get(k);
    Ok(match v.name().ok_or("shape must be Box(..), Sphere(..), Capsule(..) or Mesh")? {
        "Box" => Shape::Box { half: read_v3(f("half"), Vec3::splat(0.5))? },
        "Sphere" => Shape::Sphere { radius: num(f("radius"), 0.5)? },
        "Capsule" => Shape::Capsule { radius: num(f("radius"), 0.5)?, height: num(f("height"), 2.0)? },
        "Mesh" => Shape::Mesh,
        other => return Err(format!("unknown shape '{other}'")),
    })
}

fn kind_to_value(k: &NodeKind, res: &dyn SceneResources) -> Value {
    match *k {
        NodeKind::Control { rect, widget } => control_to_value(&rect, &widget, res),
        NodeKind::Node => Value::ident("Node"),
        NodeKind::Node3D => Value::ident("Node3D"),
        NodeKind::Node2D => Value::ident("Node2D"),
        NodeKind::MeshInstance { mesh, tint, shading, material } => {
            let mut f = vec![
                ("mesh", res.mesh_name(mesh).map(|n| Value::str(&n)).unwrap_or(Value::num(mesh.0))),
                ("tint", v3(tint)),
                ("shading", Value::ident(shading_name(shading))),
            ];
            if let Some(p) = material.and_then(|m| res.material_path(m)) {
                f.push(("material", Value::str(&p)));
            }
            Value::st("MeshInstance", f)
        }
        NodeKind::Camera { fov, near, far, current } => Value::st(
            "Camera",
            vec![("fov", Value::num(fov)), ("near", Value::num(near)), ("far", Value::num(far)), ("current", Value::Bool(current))],
        ),
        NodeKind::Light { color, intensity, range, shadow } => {
            let mut f = vec![("color", v3(color)), ("intensity", Value::num(intensity)), ("range", Value::num(range))];
            if shadow {
                f.push(("shadow", Value::Bool(true)));
            }
            Value::st("Light", f)
        }
        NodeKind::Sprite3D { texture, pixel_size, color, billboard, sheet } => {
            let mut f = sprite_fields(res, texture, Vec2::ONE, color, sheet);
            f.retain(|x| x.0 != "size");
            f.push(("pixel_size", Value::num(pixel_size)));
            if billboard {
                f.push(("billboard", Value::Bool(true)));
            }
            Value::st("Sprite3D", f)
        }
        NodeKind::Label3D { font_size, pixel_size, color, billboard } => {
            let mut f = vec![("font_size", Value::num(font_size)), ("pixel_size", Value::num(pixel_size)), ("color", v3(color))];
            if billboard {
                f.push(("billboard", Value::Bool(true)));
            }
            Value::st("Label3D", f)
        }
        NodeKind::MultiMesh { count, extent, seed, scale_min, scale_max, random_yaw, thin_start, thin_end } => {
            let mut f = vec![("count", Value::num(count as f32)), ("extent", v3(extent)), ("seed", Value::num(seed as f32)), ("scale_min", Value::num(scale_min)), ("scale_max", Value::num(scale_max)), ("random_yaw", Value::Bool(random_yaw))];
            if thin_end > 0.0 {
                f.push(("thin_start", Value::num(thin_start)));
                f.push(("thin_end", Value::num(thin_end)));
            }
            Value::st("MultiMesh", f)
        }
        NodeKind::Decal { texture, size, color, sheet } => Value::st("Decal", sprite_fields(res, texture, size, color, sheet)),
        NodeKind::Ragdoll { mass, thickness } => Value::st("Ragdoll3D", vec![("mass", Value::num(mass)), ("thickness", Value::num(thickness))]),
        NodeKind::Path3D { closed } => Value::st("Path3D", if closed { vec![("closed", Value::Bool(true))] } else { Vec::new() }),
        NodeKind::PathFollow3D { progress, looping, rotate } => {
            let mut f = Vec::new();
            if progress != 0.0 {
                f.push(("progress", Value::num(progress)));
            }
            if !looping {
                f.push(("looping", Value::Bool(false)));
            }
            if !rotate {
                f.push(("rotate", Value::Bool(false)));
            }
            Value::st("PathFollow3D", f)
        }
        NodeKind::Timer { wait_time, one_shot, autostart } => Value::st("Timer", vec![("wait_time", Value::num(wait_time)), ("one_shot", Value::Bool(one_shot)), ("autostart", Value::Bool(autostart))]),
        NodeKind::SpotLight { color, intensity, range, angle, shadow } => {
            let mut f = vec![("color", v3(color)), ("intensity", Value::num(intensity)), ("range", Value::num(range)), ("angle", Value::num(angle))];
            if shadow {
                f.push(("shadow", Value::Bool(true)));
            }
            Value::st("SpotLight", f)
        }
        NodeKind::WorldEnvironment { sky, energy, look } => {
            let sky = match sky {
                crate::tree::Sky::Gradient { top, horizon, ground, sun_size } => Value::st("Gradient", vec![("top", v3(top)), ("horizon", v3(horizon)), ("ground", v3(ground)), ("sun_size", Value::num(sun_size))]),
                crate::tree::Sky::Panorama { texture } => Value::Tuple(Some("Panorama".into()), vec![Value::str(&res.texture_path(texture).unwrap_or_default())]),
            };
            let mut f = vec![("sky", sky), ("energy", Value::num(energy))];
            look_to_fields(&look, &mut f, res);
            Value::st("WorldEnvironment", f)
        }
        NodeKind::StaticBody { body } => body_to_value("StaticBody", &body, false),
        NodeKind::RigidBody { body } => body_to_value("RigidBody", &body, true),
        NodeKind::KinematicBody { body } => body_to_value("KinematicBody", &body, false),
        NodeKind::CollisionShape { shape, flat, disabled } => {
            let mut f = vec![("shape", shape_to_value(&shape))];
            if disabled {
                f.push(("disabled", Value::Bool(true)));
            }
            Value::st(if flat { "CollisionShape2D" } else { "CollisionShape" }, f)
        }
        NodeKind::Joint { joint, other, min, max, flat } => Value::st(
            if flat { "Joint2D" } else { "Joint" },
            vec![
                ("joint", Value::ident(match joint {
                    JointType::Pin => "Pin",
                    JointType::Distance => "Distance",
                    JointType::Hinge => "Hinge",
                    JointType::Slider => "Slider",
                })),
                ("other", Value::str(other.as_str())),
                ("min", Value::num(min)),
                ("max", Value::num(max)),
            ],
        ),
        NodeKind::Area { half, mask } => Value::st("Area", vec![("half", v3(half)), ("mask", Value::num(mask))]),
        NodeKind::Area2D { half, mask } => Value::st("Area2D", vec![("half", Value::tup(&[half.x, half.y])), ("mask", Value::num(mask))]),
        NodeKind::Sprite2D { texture, size, color, sheet } => Value::st("Sprite2D", sprite_fields(res, texture, size, color, sheet)),
        NodeKind::TileMap2D { texture, tile_size, cells, collision_layer } => {
            let mut f = Vec::new();
            if let Some(p) = res.texture_path(texture).filter(|_| texture != u32::MAX) {
                f.push(("texture", Value::str(&p)));
            }
            f.push(("tile_size", Value::num(tile_size)));
            if collision_layer != 1 {
                f.push(("collision_layer", Value::num(collision_layer)));
            }
            if let Some(c) = res.tile_cells(cells.0) {
                f.extend(c.to_fields());
            }
            Value::st("TileMap2D", f)
        }
        NodeKind::BoneIK { ik } => {
            let mut f = vec![("tip", Value::str(ik.tip.as_str())), ("target", Value::str(ik.target.as_str()))];
            if !ik.pole.as_str().is_empty() {
                f.push(("pole", Value::str(ik.pole.as_str())));
            }
            if ik.influence != 1.0 {
                f.push(("influence", Value::num(ik.influence)));
            }
            if ik.use_target_rotation {
                f.push(("use_target_rotation", Value::Bool(true)));
            }
            Value::st("SkeletonIK3D", f)
        }
        NodeKind::Camera2D { cam } => {
            let d = crate::camera2d::Cam2D::DEFAULT;
            let mut f = Vec::new();
            if cam.current != d.current {
                f.push(("current", Value::Bool(cam.current)));
            }
            if cam.zoom != d.zoom {
                f.push(("zoom", Value::num(cam.zoom)));
            }
            if cam.offset != d.offset {
                f.push(("offset", Value::tup(&[cam.offset.x, cam.offset.y])));
            }
            if cam.smoothing != d.smoothing {
                f.push(("smoothing", Value::num(cam.smoothing)));
            }
            for (i, k) in ["limit_left", "limit_top", "limit_right", "limit_bottom"].into_iter().enumerate() {
                if cam.limits[i] != d.limits[i] {
                    f.push((k, Value::num(cam.limits[i])));
                }
            }
            Value::st("Camera2D", f)
        }
        NodeKind::AnimatedSprite2D { texture, size, color, sheet, frames, playback } => {
            let mut f = sprite_fields(res, texture, size, color, sheet);
            if let Some(p) = res.sprite_frames_path(frames.0) {
                f.push(("frames", Value::str(&p)));
            }
            if !playback.autoplay.as_str().is_empty() {
                f.push(("autoplay", Value::str(playback.autoplay.as_str())));
            }
            if playback.speed != 1.0 {
                f.push(("speed", Value::num(playback.speed)));
            }
            Value::st("AnimatedSprite2D", f)
        }
        NodeKind::AnimationTree { graph, active, root_motion } => {
            let mut f = vec![("tree", Value::str(&res.anim_graph_path(graph).unwrap_or_default())), ("active", Value::Bool(active))];
            write_root_motion(&mut f, root_motion);
            Value::st("AnimationTree", f)
        }
        NodeKind::BoneAttachment { bone } => Value::st("BoneAttachment", vec![("bone", Value::str(bone.as_str()))]),
        NodeKind::Particles3D { params } => crate::particles::params_to_value(&params),
        NodeKind::Particles2D { params } => crate::particles::params_to_value_as(&params, "Particles2D", &crate::particles::default_params_2d()),
        NodeKind::NavRegion { nav } => Value::st(
            "NavigationRegion3D",
            vec![
                ("size", v3(nav.size)),
                ("cell_size", Value::num(nav.cell)),
                ("agent_radius", Value::num(nav.agent_radius)),
                ("agent_height", Value::num(nav.agent_height)),
                ("max_step", Value::num(nav.max_step)),
                ("max_slope", Value::num(nav.max_slope)),
            ],
        ),
        NodeKind::Lightmap { settings } => Value::st(
            "LightmapGI",
            vec![("texel_size", Value::num(settings.texel)), ("bounces", Value::num(settings.bounces as u32)), ("quality", Value::num(settings.quality as u32))],
        ),
        NodeKind::NavAgent { agent } => Value::st("NavigationAgent3D", vec![("path_desired_distance", Value::num(agent.path_distance)), ("target_desired_distance", Value::num(agent.target_distance))]),
        NodeKind::Animator { library, autoplay, speed, root_motion } => Value::st(
            "Animator",
            {
                let mut f = vec![
                    ("animations", Value::List(res.anim_paths(library).iter().map(|p| Value::str(p)).collect())),
                    ("autoplay", Value::str(autoplay.as_str())),
                    ("speed", Value::num(speed)),
                ];
                write_root_motion(&mut f, root_motion);
                f
            },
        ),
        NodeKind::AudioSource { stream, space, volume_db, pitch, autoplay, looping, bus, unit_size, max_distance } => {
            // The file, then only what differs from a new source.
            let NodeKind::AudioSource { volume_db: d_vol, pitch: d_pitch, unit_size: d_unit, max_distance: d_max, .. } = space.new_source() else { unreachable!() };
            let mut f = vec![("stream", Value::str(&res.audio_path(stream).unwrap_or_default()))];
            if volume_db != d_vol {
                f.push(("volume_db", Value::num(volume_db)));
            }
            if pitch != d_pitch {
                f.push(("pitch", Value::num(pitch)));
            }
            if autoplay {
                f.push(("autoplay", Value::Bool(true)));
            }
            if looping {
                f.push(("loop", Value::Bool(true)));
            }
            if bus.as_str() != "Master" {
                f.push(("bus", Value::str(bus.as_str())));
            }
            if space != crate::tree::AudioSpace::Flat {
                if unit_size != d_unit {
                    f.push(("unit_size", Value::num(unit_size)));
                }
                if max_distance != d_max {
                    f.push(("max_distance", Value::num(max_distance)));
                }
            }
            Value::st(space.type_name(), f)
        }
        NodeKind::Custom(id) => match res.custom_name(id) {
            Some(n) => Value::Tuple(Some("Custom".into()), vec![Value::str(&n)]),
            None => Value::Tuple(Some("Custom".into()), vec![Value::num(id)]),
        },
    }
}

fn kind_from_value(v: &Value, res: &mut dyn SceneResources, resources: Option<&Value>) -> Result<NodeKind, String> {
    let name = v.name().ok_or("kind must be a name like Node3D or MeshInstance(..)")?;
    if let Some(k) = control_from_value(name, v, res)? {
        return Ok(k);
    }
    let f = |k: &str| v.get(k);
    Ok(match name {
        "Node" => NodeKind::Node,
        "Node3D" => NodeKind::Node3D,
        "Node2D" => NodeKind::Node2D,
        "MeshInstance" => {
            let mesh = match f("mesh") {
                Some(Value::Str(n)) => res.mesh(n, resources.and_then(|r| r.get(n)))?,
                Some(Value::Num(n)) => MeshHandle(*n as u32),
                _ => return Err("MeshInstance needs mesh: \"name\"".into()),
            };
            let shading = match f("shading").and_then(|s| s.as_ident()).unwrap_or("Flat") {
                "Flat" => Shading::Flat,
                "Vertex" => Shading::Vertex,
                "Unlit" => Shading::Unlit,
                s => return Err(format!("unknown shading '{s}'")),
            };
            let material = match f("material").and_then(|m| m.as_str()).filter(|m| !m.is_empty()) {
                Some(p) => Some(res.material(p)?),
                None => None,
            };
            NodeKind::MeshInstance { mesh, tint: read_v3(f("tint"), Vec3::ONE)?, shading, material }
        }
        "Camera" => NodeKind::Camera {
            fov: num(f("fov"), 1.0)?,
            near: num(f("near"), 0.1)?,
            far: num(f("far"), 100.0)?,
            current: f("current").and_then(|b| b.as_bool()).unwrap_or(false),
        },
        "Light" => NodeKind::Light {
            color: read_v3(f("color"), Vec3::ONE)?,
            intensity: num(f("intensity"), 1.0)?,
            range: num(f("range"), 0.0)?,
            shadow: f("shadow").and_then(|s| s.as_bool()).unwrap_or(false),
        },
        "Sprite3D" => {
            let (texture, _, color, sheet) = read_sprite(v, res)?;
            NodeKind::Sprite3D { texture, pixel_size: num(f("pixel_size"), 0.01)?.max(1e-5), color, billboard: f("billboard").and_then(|b| b.as_bool()).unwrap_or(false), sheet }
        }
        "Decal" => {
            let (texture, size, color, sheet) = read_sprite(v, res)?;
            NodeKind::Decal { texture, size: size.max(Vec2::splat(0.001)), color, sheet }
        }
        "Label3D" => NodeKind::Label3D {
            font_size: num(f("font_size"), 32.0)?.clamp(1.0, 1024.0),
            pixel_size: num(f("pixel_size"), 0.005)?.max(1e-5),
            color: read_v3(f("color"), Vec3::ONE)?,
            billboard: f("billboard").and_then(|b| b.as_bool()).unwrap_or(false),
        },
        "MultiMesh" => {
            let scale_min = num(f("scale_min"), 1.0)?.max(0.001);
            NodeKind::MultiMesh {
                count: num(f("count"), 100.0)?.clamp(0.0, MAX_MULTIMESH as f32) as u32,
                extent: read_v3(f("extent"), Vec3::new(10.0, 0.0, 10.0))?.max(Vec3::ZERO),
                seed: num(f("seed"), 1.0)?.max(0.0) as u32,
                scale_min,
                scale_max: num(f("scale_max"), 1.0)?.max(scale_min),
                random_yaw: f("random_yaw").and_then(|b| b.as_bool()).unwrap_or(true),
                thin_start: num(f("thin_start"), 0.0)?.max(0.0),
                thin_end: num(f("thin_end"), 0.0)?.max(0.0),
            }
        }
        "Ragdoll3D" => NodeKind::Ragdoll { mass: num(f("mass"), 70.0)?.max(0.1), thickness: num(f("thickness"), 1.0)?.clamp(0.1, 5.0) },
        "Path3D" => NodeKind::Path3D { closed: f("closed").and_then(|b| b.as_bool()).unwrap_or(false) },
        "PathFollow3D" => NodeKind::PathFollow3D {
            progress: num(f("progress"), 0.0)?,
            looping: f("looping").and_then(|b| b.as_bool()).unwrap_or(true),
            rotate: f("rotate").and_then(|b| b.as_bool()).unwrap_or(true),
        },
        "Timer" => NodeKind::Timer {
            wait_time: num(f("wait_time"), 1.0)?.max(0.001),
            one_shot: f("one_shot").and_then(|b| b.as_bool()).unwrap_or(false),
            autostart: f("autostart").and_then(|b| b.as_bool()).unwrap_or(false),
        },
        "SpotLight" => NodeKind::SpotLight {
            color: read_v3(f("color"), Vec3::ONE)?,
            intensity: num(f("intensity"), 1.0)?,
            range: num(f("range"), 5.0)?,
            angle: num(f("angle"), 45.0)?,
            shadow: f("shadow").and_then(|b| b.as_bool()).unwrap_or(false),
        },
        "WorldEnvironment" => {
            let sky = match f("sky") {
                None => crate::tree::Sky::DEFAULT,
                Some(s) => match s.name() {
                    Some("Gradient") => {
                        let crate::tree::Sky::Gradient { top, horizon, ground, sun_size } = crate::tree::Sky::DEFAULT else { unreachable!() };
                        crate::tree::Sky::Gradient {
                            top: read_v3(s.get("top"), top)?,
                            horizon: read_v3(s.get("horizon"), horizon)?,
                            ground: read_v3(s.get("ground"), ground)?,
                            sun_size: num(s.get("sun_size"), sun_size)?.clamp(0.0, 45.0),
                        }
                    }
                    Some("Panorama") => {
                        let path = s.items().first().and_then(|p| p.as_str()).unwrap_or("");
                        crate::tree::Sky::Panorama { texture: if path.is_empty() { u32::MAX } else { res.texture(path)? } }
                    }
                    _ => return Err("sky must be Gradient(..) or Panorama(\"image.png\")".into()),
                },
            };
            NodeKind::WorldEnvironment { sky, energy: num(f("energy"), 1.0)?.max(0.0), look: look_from_fields(&f, res)? }
        }
        "StaticBody" | "StaticBody2D" => NodeKind::StaticBody { body: body_from_value(v, name.ends_with("2D"))? },
        "RigidBody" | "RigidBody2D" => NodeKind::RigidBody { body: body_from_value(v, name.ends_with("2D"))? },
        // CharacterBody: the older name of KinematicBody.
        "KinematicBody" | "KinematicBody2D" | "CharacterBody" => NodeKind::KinematicBody { body: body_from_value(v, name.ends_with("2D"))? },
        "CollisionShape" | "CollisionShape2D" => NodeKind::CollisionShape {
            shape: match f("shape") {
                Some(s) => shape_from_value(s)?,
                None => Shape::Box { half: Vec3::splat(0.5) },
            },
            flat: name.ends_with("2D"),
            disabled: f("disabled").and_then(|b| b.as_bool()).unwrap_or(false),
        },
        "Joint" | "Joint2D" => NodeKind::Joint {
            joint: match f("joint").and_then(|j| j.as_ident()).unwrap_or("Pin") {
                "Pin" => JointType::Pin,
                "Distance" => JointType::Distance,
                "Hinge" => JointType::Hinge,
                "Slider" => JointType::Slider,
                other => return Err(format!("unknown joint '{other}' (Pin or Distance)")),
            },
            other: Name::new(f("other").and_then(|o| o.as_str()).unwrap_or("")),
            min: num(f("min"), 0.0)?,
            max: num(f("max"), 0.0)?,
            flat: name == "Joint2D",
        },
        "Area" => NodeKind::Area { half: read_v3(f("half"), Vec3::splat(0.5))?, mask: int(f("mask"), u32::MAX)? },
        "Area2D" => {
            let half = match f("half") {
                Some(s) => s.floats::<2>().map(|a| Vec2::new(a[0], a[1])).ok_or("half must be (x, y)")?,
                None => Vec2::new(32.0, 32.0),
            };
            NodeKind::Area2D { half, mask: int(f("mask"), u32::MAX)? }
        }
        "TileMap2D" => {
            let texture = match f("texture").and_then(|t| t.as_str()) {
                Some(p) if !p.is_empty() => res.texture(p)?,
                _ => u32::MAX,
            };
            let tile_size = int(f("tile_size"), 16)?.clamp(1, 1024) as u16;
            let cells = crate::tilemap::TileCells::from_value(v)?;
            let cells = crate::tilemap::TileCellsHandle(res.tile_cells_add(cells)?);
            NodeKind::TileMap2D { texture, tile_size, cells, collision_layer: int(f("collision_layer"), 1)? }
        }
        "SkeletonIK3D" | "TwoBoneIK3D" => {
            let s = |k: &str| Name::new(f(k).and_then(|v| v.as_str()).unwrap_or(""));
            NodeKind::BoneIK {
                ik: crate::tree::IkSettings {
                    tip: s("tip"),
                    target: s("target"),
                    pole: s("pole"),
                    influence: num(f("influence"), 1.0)?.clamp(0.0, 1.0),
                    use_target_rotation: f("use_target_rotation").and_then(|b| b.as_bool()).unwrap_or(false),
                },
            }
        }
        "Camera2D" => {
            let d = crate::camera2d::Cam2D::DEFAULT;
            let mut cam = d;
            if let Some(c) = f("current") {
                cam.current = c.as_bool().ok_or("current must be true or false")?;
            }
            cam.zoom = num(f("zoom"), d.zoom)?.clamp(0.01, 100.0);
            if let Some(o) = f("offset") {
                let a = o.floats::<2>().ok_or("offset must be (x, y)")?;
                cam.offset = Vec2::new(a[0], a[1]);
            }
            cam.smoothing = num(f("smoothing"), 0.0)?.clamp(0.0, 1000.0);
            for (i, k) in ["limit_left", "limit_top", "limit_right", "limit_bottom"].into_iter().enumerate() {
                cam.limits[i] = num(f(k), d.limits[i])?;
            }
            NodeKind::Camera2D { cam }
        }
        "Sprite2D" => {
            let (texture, size, color, sheet) = read_sprite(v, res)?;
            NodeKind::Sprite2D { texture, size, color, sheet }
        }
        "AnimatedSprite2D" => {
            let (texture, size, color, sheet) = read_sprite(v, res)?;
            let frames = match f("frames").and_then(|t| t.as_str()) {
                Some(p) if !p.is_empty() => crate::sprite_anim::SpriteFramesHandle(res.sprite_frames(p)?),
                _ => crate::sprite_anim::SpriteFramesHandle::default(),
            };
            let playback = crate::sprite_anim::SpritePlayback {
                autoplay: Name::new(f("autoplay").and_then(|v| v.as_str()).unwrap_or("")),
                speed: num(f("speed"), 1.0)?.clamp(0.0, 100.0),
                ..crate::sprite_anim::SpritePlayback::DEFAULT
            };
            NodeKind::AnimatedSprite2D { texture, size, color, sheet, frames, playback }
        }
        "AnimationTree" => NodeKind::AnimationTree {
            graph: res.anim_graph(f("tree").and_then(|t| t.as_str()).unwrap_or(""))?,
            active: f("active").and_then(|a| a.as_bool()).unwrap_or(true),
            root_motion: read_root_motion(&f),
        },
        "LightmapGI" => {
            let d = crate::lightmap::LightmapSettings::DEFAULT;
            NodeKind::Lightmap {
                settings: crate::lightmap::LightmapSettings {
                    texel: num(f("texel_size"), d.texel)?.clamp(0.005, 10.0),
                    bounces: num(f("bounces"), d.bounces as f32)?.clamp(0.0, 8.0) as u8,
                    quality: num(f("quality"), d.quality as f32)?.clamp(0.0, 2.0) as u8,
                },
            }
        }
        "NavigationRegion3D" | "NavRegion" => {
            let d = crate::navigation::NavSettings::default();
            NodeKind::NavRegion {
                nav: crate::navigation::NavSettings {
                    size: read_v3(f("size"), d.size)?,
                    cell: num(f("cell_size"), d.cell)?,
                    agent_radius: num(f("agent_radius"), d.agent_radius)?,
                    agent_height: num(f("agent_height"), d.agent_height)?,
                    max_step: num(f("max_step"), d.max_step)?,
                    max_slope: num(f("max_slope"), d.max_slope)?,
                }
                .sanitized(),
            }
        }
        "NavigationAgent3D" | "NavAgent" => {
            let d = crate::navigation::AgentSettings::default();
            NodeKind::NavAgent {
                agent: crate::navigation::AgentSettings {
                    path_distance: num(f("path_desired_distance"), d.path_distance)?.max(0.01),
                    target_distance: num(f("target_desired_distance"), d.target_distance)?.max(0.01),
                },
            }
        }
        "Particles3D" | "GPUParticles3D" | "CPUParticles3D" => NodeKind::Particles3D { params: crate::particles::params_from_value(v)? },
        "Particles2D" | "GPUParticles2D" | "CPUParticles2D" => NodeKind::Particles2D { params: crate::particles::params_from_value_with(v, &crate::particles::default_params_2d())? },
        "BoneAttachment" | "BoneAttachment3D" => NodeKind::BoneAttachment { bone: Name::new(f("bone").and_then(|o| o.as_str()).unwrap_or("")) },
        "Animator" => {
            let paths: Vec<String> = f("animations").map(|a| a.items().iter().filter_map(|p| p.as_str()).map(str::to_string).collect()).unwrap_or_default();
            NodeKind::Animator {
                library: res.anim_library(&paths)?,
                autoplay: Name::new(f("autoplay").and_then(|o| o.as_str()).unwrap_or("")),
                speed: num(f("speed"), 1.0)?,
                root_motion: read_root_motion(&f),
            }
        }
        "AudioSource" | "AudioSource2D" | "AudioSource3D" => {
            // The old AudioSource (a game sound id and a 0..1 volume) is
            // read as an AudioSource3D without a file.
            let old = name == "AudioSource" && (f("sound").is_some() || f("volume").is_some());
            let space = if old { crate::tree::AudioSpace::ThreeD } else { crate::tree::AudioSpace::of_type(name).unwrap_or(crate::tree::AudioSpace::Flat) };
            let NodeKind::AudioSource { volume_db: d_vol, unit_size: d_unit, max_distance: d_max, .. } = space.new_source() else { unreachable!() };
            let volume_db = if old { rail_audio::mixer::gain_to_db(num(f("volume"), 1.0)?) } else { num(f("volume_db"), d_vol)? };
            let path = f("stream").and_then(|p| p.as_str()).unwrap_or("");
            NodeKind::AudioSource {
                stream: if path.is_empty() { u32::MAX } else { res.audio(path)? },
                space,
                volume_db: volume_db.clamp(-80.0, 24.0),
                pitch: num(f("pitch"), 1.0)?.clamp(0.01, 16.0),
                autoplay: f("autoplay").and_then(|a| a.as_bool()).unwrap_or(false),
                looping: f("loop").and_then(|a| a.as_bool()).unwrap_or(false),
                bus: Name::new(f("bus").and_then(|b| b.as_str()).unwrap_or("Master")),
                unit_size: num(f("unit_size"), d_unit)?.max(1e-3),
                max_distance: num(f("max_distance"), d_max)?.max(0.0),
            }
        }
        "Custom" => match v.items().first() {
            Some(Value::Str(n)) => NodeKind::Custom(res.custom_id(n)),
            Some(Value::Num(n)) => NodeKind::Custom(*n as u32),
            _ => return Err("Custom needs a type name or id".into()),
        },
        other => return Err(format!("unknown node kind '{other}'")),
    })
}

impl SceneDoc {
    /// Capture `root` and its subtree.
    pub fn capture(tree: &mut SceneTree, root: NodeId, name: &str) -> SceneDoc {
        SceneDoc { name: name.to_string(), prefab: Prefab::from_subtree(tree, root), ..Default::default() }
    }

    pub fn node_index(&self, name: &str) -> Option<usize> {
        self.prefab.nodes.iter().position(|n| n.name.as_str() == name)
    }

    pub fn data(&self, index: usize) -> Option<&Value> {
        self.data.iter().find(|(i, _)| *i == index).map(|(_, v)| v)
    }

    /// Game data of the first node named `name`.
    pub fn data_by_name(&self, name: &str) -> Option<&Value> {
        self.data(self.node_index(name)?)
    }

    /// Path of node `i` relative to the root (`"."` for the root).
    fn path_of(&self, i: usize) -> String {
        let mut parts = Vec::new();
        let mut cur = i;
        while let Some(p) = self.prefab.nodes[cur].parent {
            parts.push(self.prefab.nodes[cur].name.as_str());
            cur = p as usize;
        }
        if parts.is_empty() {
            return ".".into();
        }
        parts.reverse();
        parts.join("/")
    }

    fn resolve(&self, upto: usize, path: &str) -> Option<usize> {
        let mut cur = 0usize;
        for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            cur = (1..upto).find(|&j| self.prefab.nodes[j].parent == Some(cur as u16) && self.prefab.nodes[j].name.as_str() == part)?;
        }
        Some(cur)
    }

    /// The instance whose root is node `i`, if it is one.
    pub fn instance_of(&self, i: usize) -> Option<&Instance> {
        self.instances.iter().find(|(k, _)| *k == i).map(|(_, v)| v)
    }

    /// Node `i` came from an instanced scene (it is not saved).
    pub fn is_owned(&self, i: usize) -> bool {
        self.owned.binary_search(&i).is_ok()
    }

    pub fn to_value(&self, res: &dyn SceneResources) -> Value {
        let mut nodes = Vec::with_capacity(self.prefab.nodes.len());
        let mut used: Vec<MeshHandle> = Vec::new();
        // Index of each saved node in the file (owned nodes are not saved).
        let mut written = vec![usize::MAX; self.prefab.nodes.len()];
        for (i, n) in self.prefab.nodes.iter().enumerate() {
            if self.is_owned(i) {
                continue;
            }
            written[i] = nodes.len();
            let inst = self.instance_of(i);
            let mut f: Vec<(&str, Value)> = vec![("name", Value::str(n.name.as_str()))];
            if let Some(p) = n.parent {
                let path = self.path_of(p as usize);
                // Paths must resolve uniquely; otherwise write the index.
                if self.resolve(i, &path) == Some(p as usize) || written[p as usize] == usize::MAX {
                    if path != "." {
                        f.push(("parent", Value::Str(path)));
                    }
                } else {
                    f.push(("parent", Value::num(written[p as usize] as f64)));
                }
            }
            match inst {
                Some(inst) => f.push(("instance", Value::str(&inst.path))),
                None => {
                    f.push(("kind", kind_to_value(&n.kind, res)));
                    if let NodeKind::MeshInstance { mesh, .. } = n.kind {
                        if !used.contains(&mesh) {
                            used.push(mesh);
                        }
                    }
                }
            }
            let t = &n.local;
            if t.pos != Vec3::ZERO {
                f.push(("pos", v3(t.pos)));
            }
            if t.rot != Quat::IDENTITY {
                f.push(("rot", Value::tup(&[t.rot.x, t.rot.y, t.rot.z, t.rot.w])));
            }
            if t.scale != Vec3::ONE {
                f.push(("scale", v3(t.scale)));
            }
            if !n.visible {
                f.push(("visible", Value::Bool(false)));
            }
            let text = self.prefab.texts.iter().find(|(k, _)| *k as usize == i).map(|(_, t)| t.as_str()).unwrap_or("");
            match inst {
                // An instance writes its root's text and data only where they
                // differ from the scene file's (`data: ()` = none).
                Some(inst) => {
                    if text != inst.text {
                        f.push(("text", Value::str(text)));
                    }
                    if self.data(i) != inst.data.as_ref() {
                        f.push(("data", self.data(i).cloned().unwrap_or(Value::Unit)));
                    }
                    // Its scene's nodes changed here.
                    let mut over = Vec::new();
                    for j in (i + 1)..self.prefab.nodes.len() {
                        if !self.is_owned(j) {
                            continue;
                        }
                        let Some(path) = path_below(&self.prefab.nodes, i, j) else { continue };
                        let Some((_, b, btext)) = inst.base.iter().find(|(p, ..)| *p == path) else { continue };
                        let n = &self.prefab.nodes[j];
                        let jtext = self.prefab.texts.iter().find(|(k, _)| *k as usize == j).map(|(_, t)| t.as_str()).unwrap_or("");
                        if n.kind == b.kind && n.local == b.local && n.visible == b.visible && jtext == btext {
                            continue;
                        }
                        let mut o: Vec<(String, Value)> = vec![("path".into(), Value::str(&path))];
                        if n.kind != b.kind {
                            o.push(("kind".into(), kind_to_value(&n.kind, res)));
                            if let NodeKind::MeshInstance { mesh, .. } = n.kind {
                                if !used.contains(&mesh) {
                                    used.push(mesh);
                                }
                            }
                        }
                        if n.local != b.local {
                            o.push(("pos".into(), v3(n.local.pos)));
                            o.push(("rot".into(), Value::tup(&[n.local.rot.x, n.local.rot.y, n.local.rot.z, n.local.rot.w])));
                            o.push(("scale".into(), v3(n.local.scale)));
                        }
                        if n.visible != b.visible {
                            o.push(("visible".into(), Value::Bool(n.visible)));
                        }
                        if jtext != btext {
                            o.push(("text".into(), Value::str(jtext)));
                        }
                        over.push(Value::Struct(None, o));
                    }
                    if !over.is_empty() {
                        f.push(("overrides", Value::List(over)));
                    }
                }
                None => {
                    if !text.is_empty() {
                        f.push(("text", Value::str(text)));
                    }
                    if let Some(d) = self.data(i) {
                        f.push(("data", d.clone()));
                    }
                }
            }
            nodes.push(Value::Struct(None, f.into_iter().map(|(k, v)| (k.to_string(), v)).collect()));
        }
        let mut resources = Vec::new();
        for h in used {
            if let (Some(name), Some(desc)) = (res.mesh_name(h), res.mesh_desc(h)) {
                resources.push((name, desc));
            }
        }
        let mut top = vec![("name", Value::str(&self.name))];
        if !resources.is_empty() {
            top.push(("resources", Value::Map(resources)));
        }
        top.push(("nodes", Value::List(nodes)));
        Value::st("Scene", top)
    }

    pub fn to_ron(&self, res: &dyn SceneResources) -> String {
        to_ron(&self.to_value(res))
    }

    pub fn from_value(v: &Value, res: &mut dyn SceneResources) -> Result<SceneDoc, String> {
        Self::from_value_in(v, res, &mut Vec::new())
    }

    /// `stack`: scene files being instanced around this one (finds loops).
    fn from_value_in(v: &Value, res: &mut dyn SceneResources, stack: &mut Vec<String>) -> Result<SceneDoc, String> {
        if v.name() != Some("Scene") {
            return Err("expected Scene(..) at the top level".into());
        }
        let resources = v.get("resources");
        let list = v.get("nodes").ok_or("Scene needs nodes: [..]")?.items();
        if list.is_empty() {
            return Err("scene has no nodes".into());
        }
        if list.len() > u16::MAX as usize {
            return Err("too many nodes".into());
        }
        let mut doc = SceneDoc { name: v.get("name").and_then(|n| n.as_str()).unwrap_or("scene").to_string(), ..Default::default() };
        // Node index for each entry of the file (instances add nodes).
        let mut at: Vec<usize> = Vec::with_capacity(list.len());
        for (i, n) in list.iter().enumerate() {
            let label = n.get("name").and_then(|s| s.as_str()).unwrap_or("");
            let ctx = |e: String| format!("node {i} '{label}': {e}");
            let me = doc.prefab.nodes.len();
            let parent = if i == 0 {
                if n.get("parent").is_some() {
                    return Err(ctx("the first node is the root and has no parent".into()));
                }
                None
            } else {
                let p = match n.get("parent") {
                    None => 0,
                    Some(Value::Num(x)) => {
                        let x = *x as usize;
                        if x >= i {
                            return Err(ctx("parent index must refer to an earlier node".into()));
                        }
                        at[x]
                    }
                    Some(Value::Str(path)) => doc.resolve(me, path).ok_or_else(|| ctx(format!("parent '{path}' not found (parents must come first)")))?,
                    Some(_) => return Err(ctx("parent must be a path or an index".into())),
                };
                Some(p as u16)
            };
            at.push(me);
            let sub = match n.get("instance") {
                None => None,
                Some(_) if i == 0 => return Err(ctx("the scene root cannot be an instance".into())),
                Some(Value::Str(path)) => Some((path.clone(), Self::load_instance(path, res, stack).map_err(ctx)?)),
                Some(_) => return Err(ctx("instance must be a scene file path".into())),
            };
            let kind = match &sub {
                Some((_, Some(s))) => s.prefab.nodes[0].kind,
                Some((_, None)) => NodeKind::Node3D,
                None => kind_from_value(n.get("kind").unwrap_or(&Value::ident("Node3D")), res, resources).map_err(ctx)?,
            };
            let rot = match n.get("rot") {
                Some(r) => r.floats::<4>().map(|q| Quat::new(q[0], q[1], q[2], q[3])).ok_or_else(|| ctx("rot must be (x, y, z, w)".into()))?,
                None => Quat::IDENTITY,
            };
            let local = Transform {
                pos: read_v3(n.get("pos"), Vec3::ZERO).map_err(ctx)?,
                rot,
                scale: read_v3(n.get("scale"), Vec3::ONE).map_err(ctx)?,
            };
            let visible = n.get("visible").and_then(|b| b.as_bool()).unwrap_or(true);
            doc.prefab.nodes.push(PrefabNode { name: Name::new(label), parent, local, kind, visible });
            if doc.prefab.nodes.len() > u16::MAX as usize {
                return Err(ctx("too many nodes".into()));
            }
            let text = n.get("text").and_then(|t| t.as_str());
            let data = n.get("data");
            let Some((path, sub)) = sub else {
                if let Some(t) = text.filter(|t| !t.is_empty()) {
                    doc.prefab.texts.push((me as u16, t.to_string()));
                }
                if let Some(d) = data {
                    doc.data.push((me, d.clone()));
                }
                continue;
            };
            let mut inst = Instance { path: path.clone(), files: vec![path], missing: sub.is_none(), ..Default::default() };
            if let Some(sub) = sub {
                inst.text = sub.prefab.texts.iter().find(|(k, _)| *k == 0).map(|(_, t)| t.clone()).unwrap_or_default();
                inst.data = sub.data(0).cloned();
                for (_, s) in &sub.instances {
                    for f in &s.files {
                        if !inst.files.contains(f) {
                            inst.files.push(f.clone());
                        }
                    }
                }
                // The instanced scene's other nodes, below this one.
                for (j, sn) in sub.prefab.nodes.iter().enumerate().skip(1) {
                    let parent = sn.parent.map(|p| (me + p as usize) as u16);
                    doc.prefab.nodes.push(PrefabNode { parent, ..*sn });
                    doc.owned.push(me + j);
                    let text = sub.prefab.texts.iter().find(|(k, _)| *k as usize == j).map(|(_, t)| t.clone()).unwrap_or_default();
                    if let Some(p) = path_below(&sub.prefab.nodes, 0, j) {
                        inst.base.push((p, *sn, text));
                    }
                }
                if doc.prefab.nodes.len() > u16::MAX as usize {
                    return Err(ctx("too many nodes".into()));
                }
                for (k, t) in &sub.prefab.texts {
                    if *k != 0 {
                        doc.prefab.texts.push(((me + *k as usize) as u16, t.clone()));
                    }
                }
                // Changes made in this scene to the instanced scene's nodes.
                if let Some(Value::List(over)) = n.get("overrides") {
                    for o in over {
                        let path = o.get("path").and_then(|p| p.as_str()).ok_or_else(|| ctx("an override needs a path".into()))?;
                        let Some(j) = (1..sub.prefab.nodes.len()).find(|&j| path_below(&sub.prefab.nodes, 0, j).as_deref() == Some(path)) else {
                            // The scene file no longer has that node: the override is dropped.
                            continue;
                        };
                        let k = me + j;
                        if let Some(kv) = o.get("kind") {
                            doc.prefab.nodes[k].kind = kind_from_value(kv, res, resources).map_err(|e| ctx(format!("override \"{path}\": {e}")))?;
                        }
                        if o.get("pos").is_some() || o.get("rot").is_some() || o.get("scale").is_some() {
                            let b = doc.prefab.nodes[k].local;
                            let rot = match o.get("rot") {
                                Some(r) => r.floats::<4>().map(|q| Quat::new(q[0], q[1], q[2], q[3]).normalize()).ok_or_else(|| ctx("rot must be (x, y, z, w)".into()))?,
                                None => b.rot,
                            };
                            doc.prefab.nodes[k].local = Transform { pos: read_v3(o.get("pos"), b.pos).map_err(ctx)?, rot, scale: read_v3(o.get("scale"), b.scale).map_err(ctx)? };
                        }
                        if let Some(v) = o.get("visible").and_then(|b| b.as_bool()) {
                            doc.prefab.nodes[k].visible = v;
                        }
                        if let Some(t) = o.get("text").and_then(|t| t.as_str()) {
                            doc.prefab.texts.retain(|(x, _)| *x as usize != k);
                            if !t.is_empty() {
                                doc.prefab.texts.push((k as u16, t.to_string()));
                            }
                        }
                    }
                }
                for (k, d) in &sub.data {
                    if *k != 0 {
                        doc.data.push((me + k, d.clone()));
                    }
                }
            }
            let text = text.map(str::to_string).unwrap_or_else(|| inst.text.clone());
            if !text.is_empty() {
                doc.prefab.texts.push((me as u16, text));
            }
            match data {
                Some(Value::Unit) => {}
                Some(d) => doc.data.push((me, d.clone())),
                None => {
                    if let Some(d) = &inst.data {
                        doc.data.push((me, d.clone()));
                    }
                }
            }
            doc.instances.push((me, inst));
        }
        Ok(doc)
    }

    /// Parse an instanced scene file; `None` = a placeholder (see
    /// [`SceneResources::instance_placeholder`]).
    fn load_instance(path: &str, res: &mut dyn SceneResources, stack: &mut Vec<String>) -> Result<Option<SceneDoc>, String> {
        let loaded = if stack.iter().any(|s| s == path) {
            Err(format!("instance \"{path}\": the scene contains itself"))
        } else if stack.len() >= INSTANCE_DEPTH {
            Err(format!("instance \"{path}\": scenes nest more than {INSTANCE_DEPTH} deep"))
        } else {
            res.scene_file(path).and_then(|src| {
                let v = parse_ron(&src).map_err(|e| format!("scene {e}"))?;
                stack.push(path.to_string());
                let r = Self::from_value_in(&v, res, stack);
                stack.pop();
                r
            })
            .map_err(|e| if e.starts_with("instance") { e } else { format!("instance \"{path}\": {e}") })
        };
        match loaded {
            Ok(d) => Ok(Some(d)),
            Err(e) if res.instance_placeholder(path, &e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn parse(src: &str, res: &mut dyn SceneResources) -> Result<SceneDoc, String> {
        let v = parse_ron(src).map_err(|e| format!("scene {e}"))?;
        Self::from_value(&v, res)
    }

    pub fn load(path: &str, res: &mut dyn SceneResources) -> Result<SceneDoc, String> {
        let src = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        Self::parse(&src, res).map_err(|e| format!("{path}: {e}"))
    }

    /// Instance into `tree` under `parent`. Returns node ids in file order.
    pub fn instantiate(&self, tree: &mut SceneTree, parent: NodeId) -> Option<Vec<NodeId>> {
        tree.instantiate(&self.prefab, parent, None)?;
        Some(tree.scratch.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_render::MeshStore;

    /// Minimal resources for tests: names → handle indices.
    struct Names(Vec<String>, Vec<String>);
    impl SceneResources for Names {
        fn mesh(&mut self, name: &str, _desc: Option<&Value>) -> Result<MeshHandle, String> {
            if let Some(i) = self.0.iter().position(|n| n == name) {
                return Ok(MeshHandle(i as u32));
            }
            self.0.push(name.into());
            Ok(MeshHandle(self.0.len() as u32 - 1))
        }
        fn mesh_name(&self, h: MeshHandle) -> Option<String> {
            self.0.get(h.0 as usize).cloned()
        }
        fn mesh_desc(&self, _h: MeshHandle) -> Option<Value> {
            None
        }
        fn custom_id(&mut self, name: &str) -> u32 {
            if let Some(i) = self.1.iter().position(|n| n == name) {
                return i as u32;
            }
            self.1.push(name.into());
            self.1.len() as u32 - 1
        }
        fn custom_name(&self, id: u32) -> Option<String> {
            self.1.get(id as usize).cloned()
        }
    }

    #[test]
    fn root_motion_settings_load_and_save() {
        let mut res = Names(Vec::new(), Vec::new());
        let src = r#"Scene(name: "r", nodes: [
            (name: "a", kind: Animator(autoplay: "walk", root_motion: "hips")),
            (name: "t", kind: AnimationTree(root_motion: "Hips", root_motion_apply: false)),
            (name: "plain", kind: Animator()),
        ])"#;
        let doc = SceneDoc::parse(src, &mut res).unwrap();
        let kinds: Vec<NodeKind> = doc.prefab.nodes.iter().map(|n| n.kind).collect();
        let NodeKind::Animator { root_motion, .. } = kinds[0] else { panic!() };
        assert_eq!((root_motion.bone(), root_motion.apply), (Some("hips"), true));
        let NodeKind::AnimationTree { root_motion, .. } = kinds[1] else { panic!() };
        assert_eq!((root_motion.bone(), root_motion.apply), (Some("Hips"), false));
        let NodeKind::Animator { root_motion, .. } = kinds[2] else { panic!() };
        assert_eq!(root_motion.bone(), None);
        let text = doc.to_ron(&res);
        assert!(text.contains("root_motion: \"hips\"") && text.contains("root_motion_apply: false"), "{text}");
        assert_eq!(text.matches("root_motion").count(), 3, "off: not written; {text}");
    }

    #[test]
    fn environment_looks_load_and_save() {
        let mut res = Names(Vec::new(), Vec::new());
        let src = r#"Scene(name: "e", nodes: [
            (name: "old", kind: WorldEnvironment(sky: Gradient(top: (0, 0, 1), horizon: (1, 1, 1), ground: (0, 0, 0), sun_size: 2), energy: 1)),
            (name: "new", kind: WorldEnvironment(energy: 1, tonemap: Aces, exposure: 1.2, sky_ambient: 1, shadow_softness: 1.5, ssao: 0.8, ssao_radius: 0.6, bloom: 0.3, bloom_threshold: 1.2, fxaa: true, fog_color: (0.4, 0.5, 0.6), fog_density: 0.04, fog_height: 1, fog_falloff: 0.3, fog_start: 3, volumetric_fog: 0.5, saturation: 0.7, contrast: 1.1, shadows_tint: (0.5, 0.6, 1), vignette: 0.3, grain: 0.1, wind_strength: 0.4, wind_direction: 45, wind_speed: 1.5)),
        ])"#;
        let doc = SceneDoc::parse(src, &mut res).unwrap();
        let looks: Vec<rail_render::Look> = doc.prefab.nodes.iter().filter_map(|n| match n.kind {
            NodeKind::WorldEnvironment { look, .. } => Some(look),
            _ => None,
        }).collect();
        assert_eq!(looks[0], rail_render::Look::CLASSIC, "older scenes keep the classic look");
        let l = looks[1];
        assert!(l.filmic && l.fxaa && l.exposure == 1.2 && l.ssao_radius == 0.6 && l.bloom_threshold == 1.2);
        assert_eq!((l.fog.density, l.fog.height, l.fog.falloff, l.fog.start, l.fog.volumetric), (0.04, 1.0, 0.3, 3.0, 0.5));
        assert_eq!(l.fog.color, Vec3::new(0.4, 0.5, 0.6));
        assert_eq!((l.grade.saturation, l.grade.contrast, l.grade.shadows, l.grade.vignette, l.grade.grain, l.grade.lut), (0.7, 1.1, Vec3::new(0.5, 0.6, 1.0), 0.3, 0.1, None));
        assert_eq!(l.wind, rail_render::Wind { direction: 45.0, strength: 0.4, speed: 1.5 });
        let text = doc.to_ron(&res);
        assert_eq!(text.matches("wind_strength").count(), 1, "calm writes nothing: {text}");
        assert_eq!(text.matches("tonemap").count(), 1, "the classic look writes nothing: {text}");
        assert_eq!(text.matches("fog_color").count(), 1, "fog off writes nothing: {text}");
        let back = SceneDoc::parse(&text, &mut res).unwrap();
        assert!(matches!(back.prefab.nodes[1].kind, NodeKind::WorldEnvironment { look, .. } if look == l));
        assert!(SceneDoc::parse(r#"Scene(name: "e", nodes: [(name: "x", kind: WorldEnvironment(tonemap: Reinhard))])"#, &mut res).is_err());
    }

    const SRC: &str = r##"
    Scene(
        name: "Yard",
        nodes: [
            (name: "Yard", kind: Node3D),
            (name: "Props", kind: Node3D, pos: (1, 0, 0)),
            (name: "Crate", parent: "Props", pos: (2, 0.5, 0), kind: MeshInstance(mesh: "crate", shading: Vertex)),
            (name: "Cam", kind: Camera(fov: 1.2, near: 0.1, far: 50, current: true), rot: (0, 0.7071068, 0, 0.7071068)),
            (name: "Grid", kind: Custom("GridMap"), data: GridMap(cell: 2, rows: ["#.#", "#P#"])),
            (name: "Hidden", parent: 1, kind: Area(half: (1, 2, 3), mask: 4), visible: false),
        ],
    )"##;

    #[test]
    fn parse_instance_and_round_trip() {
        let mut res = Names(Vec::new(), Vec::new());
        let doc = SceneDoc::parse(SRC, &mut res).unwrap();
        assert_eq!(doc.prefab.len(), 6);
        assert_eq!(doc.prefab.nodes[2].parent, Some(1));
        assert_eq!(doc.prefab.nodes[5].parent, Some(1));
        let rows = doc.data_by_name("Grid").unwrap().get("rows").unwrap();
        assert_eq!(rows.items()[1].as_str(), Some("#P#"));

        let mut tree = SceneTree::new(64);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        tree.update_transforms();
        let c = tree.find_path("Yard/Props/Crate").unwrap();
        assert_eq!(c, ids[2]);
        let p = tree.global(c).unwrap().transform_point(Vec3::ZERO);
        assert!((p - Vec3::new(3.0, 0.5, 0.0)).length() < 1e-5);
        assert!(!tree.get(ids[5]).unwrap().visible);
        assert!(matches!(tree.get(ids[1 + 2]).unwrap().kind, NodeKind::Camera { current: true, .. }));

        // Save → parse → same nodes (capture order is depth-first, so
        // compare by name) and same data.
        let mut again = SceneDoc::capture(&mut tree, ids[0], "Yard");
        let gi = again.node_index("Grid").unwrap();
        again.data = vec![(gi, doc.data_by_name("Grid").unwrap().clone())];
        let text = again.to_ron(&res);
        let back = SceneDoc::parse(&text, &mut res).unwrap();
        assert_eq!(back.prefab.len(), doc.prefab.len());
        let pname = |d: &SceneDoc, n: &PrefabNode| n.parent.map(|p| d.prefab.nodes[p as usize].name);
        for b in &doc.prefab.nodes {
            let a = &back.prefab.nodes[back.node_index(b.name.as_str()).unwrap()];
            assert_eq!(pname(&back, a), pname(&doc, b));
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.visible, b.visible);
            assert_eq!(a.local.pos, b.local.pos);
            assert_eq!(a.local.rot, b.local.rot);
        }
        assert_eq!(back.data_by_name("Grid"), doc.data_by_name("Grid"));
        assert!(text.contains("parent: \"Props\""), "{text}");
    }

    #[test]
    fn physics_nodes_round_trip() {
        let mut res = Names(Vec::new(), Vec::new());
        let src = r#"Scene(name: "p", nodes: [
            (name: "root", kind: Node3D),
            (name: "floor", kind: StaticBody(layer: 2, mask: 3, friction: 0.5)),
            (name: "floor_shape", parent: "floor", kind: CollisionShape(shape: Box(half: (5, 0.5, 5)))),
            (name: "ball", kind: RigidBody(mass: 2.5, bounce: 0.8, gravity_scale: 0.5)),
            (name: "ball_shape", parent: "ball", kind: CollisionShape(shape: Sphere(radius: 0.4))),
            (name: "hero", kind: CharacterBody(slot: 3)),
            (name: "hero_shape", parent: "hero", kind: CollisionShape(shape: Capsule(radius: 0.3, height: 1.8), disabled: true)),
            (name: "crate2d", kind: RigidBody2D()),
            (name: "crate2d_shape", parent: "crate2d", kind: CollisionShape2D(shape: Box(half: (16, 16, 0)))),
            (name: "zone", kind: Area2D(half: (40, 20), mask: 5)),
            (name: "hinge", parent: "ball", kind: Joint(joint: Distance, other: "../floor", max: 3)),
            (name: "pin2d", parent: "crate2d", kind: Joint2D(other: "")),
            (name: "level", kind: StaticBody()),
            (name: "level_shape", parent: "level", kind: CollisionShape(shape: Mesh)),
        ])"#;
        let doc = SceneDoc::parse(src, &mut res).unwrap();
        let kind = |d: &SceneDoc, n: &str| d.prefab.nodes[d.node_index(n).unwrap()].kind;
        assert_eq!(kind(&doc, "floor"), NodeKind::StaticBody { body: Body { layer: 2, mask: 3, friction: 0.5, ..Body::DEFAULT } });
        assert_eq!(kind(&doc, "ball"), NodeKind::RigidBody { body: Body { mass: 2.5, bounce: 0.8, gravity_scale: 0.5, ..Body::DEFAULT } });
        assert_eq!(kind(&doc, "hero"), NodeKind::KinematicBody { body: Body::DEFAULT }, "old CharacterBody files still load");
        assert_eq!(kind(&doc, "hero_shape"), NodeKind::CollisionShape { shape: Shape::Capsule { radius: 0.3, height: 1.8 }, flat: false, disabled: true });
        assert_eq!(kind(&doc, "crate2d"), NodeKind::RigidBody { body: Body::DEFAULT_2D });
        assert!(matches!(kind(&doc, "crate2d_shape"), NodeKind::CollisionShape { flat: true, .. }));
        assert_eq!(kind(&doc, "zone"), NodeKind::Area2D { half: Vec2::new(40.0, 20.0), mask: 5 });
        assert_eq!(kind(&doc, "level_shape"), NodeKind::CollisionShape { shape: Shape::Mesh, flat: false, disabled: false });
        assert_eq!(kind(&doc, "hinge"), NodeKind::Joint { joint: JointType::Distance, other: Name::new("../floor"), min: 0.0, max: 3.0, flat: false });
        assert_eq!(kind(&doc, "pin2d"), NodeKind::Joint { joint: JointType::Pin, other: Name::new(""), min: 0.0, max: 0.0, flat: true });

        let mut tree = SceneTree::new(64);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        let text = SceneDoc::capture(&mut tree, ids[0], "p").to_ron(&res);
        assert!(text.contains("KinematicBody(") && text.contains("RigidBody2D(") && text.contains("CollisionShape2D("), "{text}");
        let back = SceneDoc::parse(&text, &mut res).unwrap();
        for b in &doc.prefab.nodes {
            assert_eq!(kind(&back, b.name.as_str()), b.kind, "{}", b.name.as_str());
        }
        let e = SceneDoc::parse("Scene(nodes: [(name: \"a\", kind: CollisionShape(shape: Cone(r: 1)))])", &mut res).unwrap_err();
        assert!(e.contains("unknown shape"), "{e}");
    }

    #[test]
    fn helpful_errors() {
        let mut res = Names(Vec::new(), Vec::new());
        let e = SceneDoc::parse("Scene(nodes: [(name: \"a\"), (name: \"b\", parent: \"nope\")])", &mut res).unwrap_err();
        assert!(e.contains("node 1 'b'") && e.contains("nope"), "{e}");
        let e = SceneDoc::parse("Scene(nodes: [(name: \"a\", kind: Wat)])", &mut res).unwrap_err();
        assert!(e.contains("unknown node kind"), "{e}");
        let e = SceneDoc::parse("Scene(nodes: [(name: \"a\", pos: (1, 2))])", &mut res).unwrap_err();
        assert!(e.contains("(x, y, z)"), "{e}");
        assert!(SceneDoc::parse("Scene(nodes: [", &mut res).unwrap_err().contains("scene 1:"));
        let _ = MeshStore::new();
    }

    #[test]
    fn sprite3d_and_label3d_round_trip() {
        let src = r#"Scene(name: "w", nodes: [
            (name: "w", kind: Node3D),
            (name: "sign", kind: Label3D(font_size: 48, pixel_size: 0.01, color: (1, 0.5, 0), billboard: false), text: "Çıkış"),
            (name: "tree", kind: Sprite3D(pixel_size: 0.02, billboard: true, hframes: 4, frame: 2)),
        ])"#;
        let mut res = Names(Vec::new(), Vec::new());
        let doc = SceneDoc::parse(src, &mut res).unwrap();
        let NodeKind::Label3D { font_size, pixel_size, billboard, .. } = doc.prefab.nodes[1].kind else { panic!("{:?}", doc.prefab.nodes[1].kind) };
        assert_eq!((font_size, pixel_size, billboard), (48.0, 0.01, false));
        let mut tree = SceneTree::new(16);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        let text = SceneDoc::capture(&mut tree, ids[0], "w").to_ron(&res);
        let again = SceneDoc::parse(&text, &mut res).unwrap();
        assert_eq!(format!("{:?}", again.prefab.nodes.iter().map(|n| n.kind).collect::<Vec<_>>()), format!("{:?}", doc.prefab.nodes.iter().map(|n| n.kind).collect::<Vec<_>>()), "{text}");
        assert_eq!(again.prefab.texts, doc.prefab.texts);
    }

    #[test]
    fn decal_path_and_multimesh_round_trip() {
        let src = r#"Scene(name: "w", nodes: [
            (name: "w", kind: Node3D),
            (name: "mark", kind: Decal(size: (2, 0.5), color: (1, 0, 0), opacity: 0.5)),
            (name: "route", kind: Path3D(closed: true), text: "0 0 0\n4 0 0\n4 0 4"),
            (name: "cart", parent: "route", kind: PathFollow3D(progress: 2.5, rotate: false)),
            (name: "grass", kind: MultiMesh(count: 300, extent: (8, 0, 8), seed: 3, scale_min: 0.5, scale_max: 1.5, random_yaw: false)),
        ])"#;
        let mut res = Names(Vec::new(), Vec::new());
        let doc = SceneDoc::parse(src, &mut res).unwrap();
        let NodeKind::Decal { size, sheet, .. } = doc.prefab.nodes[1].kind else { panic!("{:?}", doc.prefab.nodes[1].kind) };
        assert_eq!((size.x, size.y, sheet.opacity), (2.0, 0.5, 0.5));
        let mut tree = SceneTree::new(16);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        let text = SceneDoc::capture(&mut tree, ids[0], "w").to_ron(&res);
        let again = SceneDoc::parse(&text, &mut res).unwrap();
        assert_eq!(format!("{:?}", again.prefab.nodes.iter().map(|n| n.kind).collect::<Vec<_>>()), format!("{:?}", doc.prefab.nodes.iter().map(|n| n.kind).collect::<Vec<_>>()), "{text}");
        assert_eq!(again.prefab.texts, doc.prefab.texts);
    }

    #[test]
    fn ui_controls_and_texts_round_trip() {
        use crate::tree::{UiAlign, Widget};
        let src = r#"Scene(name: "menu", nodes: [
            (name: "root", kind: Control(anchor: (0, 0, 1, 1), offset: (0, 0, 0, 0))),
            (name: "box", kind: VBoxContainer(anchor: (0.5, 0.5, 0.5, 0.5), offset: (-100, -80, 100, 80), separation: 12, align: Center)),
            (name: "title", parent: "box", kind: Label(size: 32, color: (1, 0.8, 0.2), align: Center), text: "Oyun Adı\nikinci satır"),
            (name: "play", parent: "box", kind: Button(expand: true, min_size: (0, 48)), text: "Başla"),
            (name: "hp", parent: "box", kind: ProgressBar(value: 30, max: 120, show_text: false)),
            (name: "pic", kind: TextureRect(stretch: Cover)),
        ])"#;
        let mut res = Names(Vec::new(), Vec::new());
        let doc = SceneDoc::parse(src, &mut res).unwrap();
        assert_eq!(doc.prefab.texts.len(), 2);
        let NodeKind::Control { rect, widget: Widget::VBox { separation, align } } = doc.prefab.nodes[1].kind else { panic!("{:?}", doc.prefab.nodes[1].kind) };
        assert_eq!((rect.anchor, rect.offset[0], separation, align), ([0.5; 4], -100.0, 12.0, UiAlign::Center));
        let NodeKind::Control { widget: Widget::Label { color, size, .. }, .. } = doc.prefab.nodes[2].kind else { panic!() };
        assert_eq!((color.w, size), (1.0, 32.0), "rgb gets alpha 1");
        let NodeKind::Control { rect: brect, .. } = doc.prefab.nodes[3].kind else { panic!() };
        assert!(brect.expand && brect.min_size.y == 48.0);
        // Into a tree twice: each copy has its own text.
        let mut tree = SceneTree::new(64);
        let root = tree.root();
        let a = doc.instantiate(&mut tree, root).unwrap();
        let b = doc.instantiate(&mut tree, root).unwrap();
        assert_eq!(tree.text(a[3]), "Başla");
        tree.set_text(b[3], "Devam");
        assert_eq!((tree.text(a[3]), tree.text(b[3])), ("Başla", "Devam"));
        tree.remove(b[0]);
        // Saved again: same controls and texts.
        let text = SceneDoc::capture(&mut tree, a[0], "menu").to_ron(&res);
        assert!(text.contains("text: \"Oyun Adı\\nikinci satır\""), "{text}");
        let again = SceneDoc::parse(&text, &mut res).unwrap();
        assert_eq!(again.prefab.nodes.iter().map(|n| n.kind).collect::<Vec<_>>(), doc.prefab.nodes.iter().map(|n| n.kind).collect::<Vec<_>>());
        assert_eq!(again.prefab.texts, doc.prefab.texts);
        assert!(SceneDoc::parse(r#"Scene(name: "x", nodes: [(name: "l", kind: Label(align: Sideways))])"#, &mut res).is_err());
        assert!(SceneDoc::parse(r#"Scene(name: "x", nodes: [(name: "t", kind: TextureRect(texture: "a.png"))])"#, &mut res).is_err(), "no image loader here");
    }

    /// Test resources with scene files in memory.
    struct Files(Names, Vec<(&'static str, &'static str)>, bool, Vec<String>);
    impl SceneResources for Files {
        fn mesh(&mut self, name: &str, desc: Option<&Value>) -> Result<MeshHandle, String> {
            self.0.mesh(name, desc)
        }
        fn mesh_name(&self, h: MeshHandle) -> Option<String> {
            self.0.mesh_name(h)
        }
        fn mesh_desc(&self, h: MeshHandle) -> Option<Value> {
            self.0.mesh_desc(h)
        }
        fn custom_id(&mut self, name: &str) -> u32 {
            self.0.custom_id(name)
        }
        fn custom_name(&self, id: u32) -> Option<String> {
            self.0.custom_name(id)
        }
        fn scene_file(&mut self, path: &str) -> Result<String, String> {
            self.1.iter().find(|(p, _)| *p == path).map(|(_, s)| s.to_string()).ok_or_else(|| format!("{path}: not found"))
        }
        fn instance_placeholder(&mut self, path: &str, _error: &str) -> bool {
            self.3.push(path.to_string());
            self.2
        }
    }

    const DOOR: &str = r#"Scene(name: "Door", nodes: [
        (name: "Door", kind: Node3D, text: "door", data: Door(speed: 2)),
        (name: "Frame", kind: Custom("Frame")),
        (name: "Hinge", parent: "Frame", pos: (0.5, 0, 0), kind: Node3D, data: Hinge(max: 90)),
    ])"#;
    const HOUSE: &str = r#"Scene(name: "House", nodes: [
        (name: "House", kind: Node3D),
        (name: "Front", instance: "doors/door.rscn", pos: (0, 0, 4)),
    ])"#;

    fn files(placeholder: bool) -> Files {
        Files(Names(Vec::new(), Vec::new()), vec![("doors/door.rscn", DOOR), ("house.rscn", HOUSE)], placeholder, Vec::new())
    }

    #[test]
    fn instances_expand_and_save_only_the_link() {
        let mut res = files(false);
        let src = r#"Scene(name: "Main", nodes: [
            (name: "Main", kind: Node3D),
            (name: "A", instance: "doors/door.rscn", pos: (1, 0, 0)),
            (name: "B", instance: "doors/door.rscn", text: "back", data: ()),
            (name: "Sign", parent: "A", kind: Node3D),
            (name: "Lamp", parent: 2, kind: Node3D),
        ])"#;
        let doc = SceneDoc::parse(src, &mut res).unwrap();
        // Main, A + 2, B + 2, Sign, Lamp.
        assert_eq!(doc.prefab.len(), 9);
        let names: Vec<&str> = doc.prefab.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["Main", "A", "Frame", "Hinge", "B", "Frame", "Hinge", "Sign", "Lamp"]);
        assert_eq!(doc.owned, vec![2, 3, 5, 6]);
        assert_eq!(doc.prefab.nodes[3].parent, Some(2));
        assert_eq!(doc.prefab.nodes[7].parent, Some(1), "Sign is under A");
        assert_eq!(doc.prefab.nodes[8].parent, Some(4), "index 2 in the file is B");
        assert_eq!(doc.prefab.nodes[1].local.pos, Vec3::new(1.0, 0.0, 0.0));
        assert_eq!(doc.instance_of(1).unwrap().path, "doors/door.rscn");
        // The root's text and data come from the scene file unless set.
        assert_eq!(doc.data(1).and_then(|d| d.name()), Some("Door"));
        assert!(doc.data(4).is_none());
        assert!(doc.prefab.texts.contains(&(1, "door".into())) && doc.prefab.texts.contains(&(4, "back".into())));
        assert_eq!(doc.data(3).and_then(|d| d.name()), Some("Hinge"));

        let text = doc.to_ron(&res);
        assert!(text.contains("doors/door.rscn") && !text.contains("Hinge") && !text.contains("Frame"), "{text}");
        assert!(!text.contains("speed") && !text.contains("\"door\""), "inherited data and text are not written: {text}");
        let back = SceneDoc::parse(&text, &mut res).unwrap();
        assert_eq!(back.prefab.len(), doc.prefab.len());
        assert_eq!(back.owned, doc.owned);
        assert_eq!(back.prefab.texts, doc.prefab.texts);
        assert_eq!(back.data, doc.data);
        for (a, b) in back.prefab.nodes.iter().zip(&doc.prefab.nodes) {
            assert_eq!((a.name, a.parent, a.local), (b.name, b.parent, b.local));
        }

        // In a tree: the instanced nodes are there, in place.
        let mut tree = SceneTree::new(64);
        let top = tree.root();
        doc.instantiate(&mut tree, top).unwrap();
        tree.update_transforms();
        let h = tree.find_path("Main/A/Frame/Hinge").unwrap();
        assert!((tree.global(h).unwrap().transform_point(Vec3::ZERO) - Vec3::new(1.5, 0.0, 0.0)).length() < 1e-5);
    }

    #[test]
    fn instances_nest_and_loops_are_errors() {
        let mut res = files(false);
        let doc = SceneDoc::parse(r#"Scene(name: "M", nodes: [(name: "M"), (name: "H", instance: "house.rscn")])"#, &mut res).unwrap();
        assert_eq!(doc.prefab.len(), 5);
        assert_eq!(doc.owned, vec![2, 3, 4]);
        assert_eq!(doc.instance_of(1).unwrap().files, vec!["house.rscn".to_string(), "doors/door.rscn".to_string()]);
        assert_eq!(doc.prefab.nodes[2].local.pos, Vec3::new(0.0, 0.0, 4.0));
        assert!(!doc.to_ron(&res).contains("door.rscn"), "nested instances are the house's business");

        let mut res = files(false);
        res.1.push(("a.rscn", r#"Scene(name: "A", nodes: [(name: "A"), (name: "B", instance: "b.rscn")])"#));
        res.1.push(("b.rscn", r#"Scene(name: "B", nodes: [(name: "B"), (name: "A", instance: "a.rscn")])"#));
        let e = SceneDoc::parse(r#"Scene(name: "M", nodes: [(name: "M"), (name: "X", instance: "a.rscn")])"#, &mut res).unwrap_err();
        assert!(e.contains("contains itself"), "{e}");
        let e = SceneDoc::parse(r#"Scene(name: "M", nodes: [(name: "M"), (name: "X", instance: "gone.rscn")])"#, &mut res).unwrap_err();
        assert!(e.contains("gone.rscn"), "{e}");
        assert!(SceneDoc::parse(r#"Scene(name: "M", nodes: [(name: "M", instance: "house.rscn")])"#, &mut res).is_err());
    }

    #[test]
    fn missing_instances_can_be_placeholders() {
        let mut res = files(true);
        let doc = SceneDoc::parse(r#"Scene(name: "M", nodes: [(name: "M"), (name: "X", instance: "gone.rscn", pos: (1, 2, 3)), (name: "Y", parent: "X")])"#, &mut res).unwrap();
        assert_eq!(doc.prefab.len(), 3);
        assert!(doc.instance_of(1).unwrap().missing);
        assert_eq!(res.3, vec!["gone.rscn".to_string()]);
        // Saved as it was: the link stays.
        let text = doc.to_ron(&res);
        assert!(text.contains("gone.rscn") && text.contains("\"Y\""), "{text}");
    }
}

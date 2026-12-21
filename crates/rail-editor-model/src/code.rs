//! Code-editor logic for the Script workspace, without UI: syntax colors,
//! auto-indent, bracket matching, autocomplete, hover docs and find/replace.

use rail_script::v2::compile::{BUILTINS, NODE_METHODS, NODE_PROPS};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    Plain,
    Keyword,
    Number,
    Str,
    Comment,
    Function,
    Type,
    Annotation,
}

const KEYWORDS: &[&str] = &[
    // Rail Script
    "func", "var", "const", "signal", "extends", "if", "elif", "else", "for", "in", "while", "match", "return", "break", "continue", "pass", "and", "or", "not", "true", "false", "null", "await", "self",
    // older brace syntax
    "fn", "let", "mut", "loop", "as", "static", "nil",
];

fn is_type(w: &str) -> bool {
    rail_script::v2::Ty::from_name(w).is_some() || matches!(w, "Input" | "Time" | "Audio" | "Save")
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Colored spans (byte ranges) of `text`.
pub fn highlight(text: &str) -> Vec<(Range<usize>, Span)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let c = b[i];
        let kind = if c == b'#' || (c == b'/' && b.get(i + 1) == Some(&b'/')) {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            Span::Comment
        } else if c == b'"' || c == b'\'' {
            i += 1;
            while i < b.len() && b[i] != c && b[i] != b'\n' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            Span::Str
        } else if c.is_ascii_digit() {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'.' || b[i] == b'_') {
                i += 1;
            }
            Span::Number
        } else if c == b'@' || c == b'$' {
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || (c == b'$' && b[i] == b'/')) {
                i += 1;
            }
            Span::Annotation
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let w = &text[start..i];
            let mut j = i;
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if KEYWORDS.contains(&w) {
                Span::Keyword
            } else if is_type(w) {
                Span::Type
            } else if b.get(j) == Some(&b'(') || b.get(j) == Some(&b'!') {
                Span::Function
            } else {
                Span::Plain
            }
        } else {
            i += text[i..].chars().next().map_or(1, |c| c.len_utf8());
            Span::Plain
        };
        out.push((start..i, kind));
    }
    out
}

/// Indentation to insert after pressing Enter at the end of `line`:
/// keep the line's indentation, one level more after a `:` or `{`, one
/// level less after `return`, `pass`, `break` or `continue`.
pub fn auto_indent(line: &str) -> String {
    let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let unit = if indent.starts_with('\t') { "\t" } else { "    " };
    let code = line.split('#').next().unwrap_or("").trim_end();
    let word = code.trim_start();
    if code.ends_with(':') || code.ends_with('{') {
        format!("{indent}{unit}")
    } else if ["return", "pass", "break", "continue"].iter().any(|k| word == *k || word.starts_with(&format!("{k} "))) {
        indent.strip_suffix(unit).unwrap_or(&indent).to_string()
    } else {
        indent
    }
}

/// The bracket matching the one at byte `at` (or just before it).
pub fn matching_bracket(text: &str, at: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let pairs = [(b'(', b')'), (b'[', b']'), (b'{', b'}')];
    let try_at = |i: usize| -> Option<(usize, usize)> {
        let c = *b.get(i)?;
        if let Some(&(open, close)) = pairs.iter().find(|p| p.0 == c) {
            let mut depth = 0i32;
            for (j, &x) in b.iter().enumerate().skip(i) {
                if x == open {
                    depth += 1;
                } else if x == close {
                    depth -= 1;
                    if depth == 0 {
                        return Some((i, j));
                    }
                }
            }
        } else if let Some(&(open, close)) = pairs.iter().find(|p| p.1 == c) {
            let mut depth = 0i32;
            for j in (0..=i).rev() {
                if b[j] == close {
                    depth += 1;
                } else if b[j] == open {
                    depth -= 1;
                    if depth == 0 {
                        return Some((j, i));
                    }
                }
            }
        }
        None
    };
    try_at(at).or_else(|| at.checked_sub(1).and_then(try_at))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub label: String,
    /// What it is: "keyword", "function", "property", "variable", ...
    pub kind: &'static str,
    pub detail: String,
}

/// Names declared in the script (works on unfinished code too).
fn declared(text: &str) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim_start().trim_start_matches("@export ").trim_start();
        let t = if t.starts_with("@export_range") { t.split_once(')').map(|x| x.1.trim_start()).unwrap_or("") } else { t };
        for (kw, kind) in [("var ", "variable"), ("const ", "constant"), ("func ", "function"), ("signal ", "signal"), ("let mut ", "variable"), ("let ", "variable"), ("fn ", "function")] {
            if let Some(rest) = t.strip_prefix(kw) {
                let name: String = rest.chars().take_while(|c| ident_char(*c)).collect();
                if !name.is_empty() && !out.iter().any(|(n, _)| *n == name) {
                    out.push((name, kind));
                }
                break;
            }
        }
    }
    out
}

/// Completions for the word before byte `cursor`: (where the word starts,
/// suggestions). After `Input.` / `Time.` or `x.`, members are suggested.
pub fn completions(text: &str, cursor: usize) -> (usize, Vec<Completion>) {
    let cursor = cursor.min(text.len());
    let before = &text[..cursor];
    let start = before.char_indices().rev().take_while(|(_, c)| ident_char(*c)).last().map(|(i, _)| i).unwrap_or(cursor);
    let prefix = &text[start..cursor];
    let mut out: Vec<Completion> = Vec::new();
    let mut add = |label: &str, kind: &'static str, detail: String| {
        if label.starts_with(prefix) && label != prefix && !out.iter().any(|c| c.label == label) {
            out.push(Completion { label: label.to_string(), kind, detail });
        }
    };
    let dot = before[..start].ends_with('.');
    if dot {
        let obj: String = before[..start - 1].chars().rev().take_while(|c| ident_char(*c)).collect::<String>().chars().rev().collect();
        if obj == "Input" || obj == "Time" || obj == "Audio" || obj == "Save" {
            for (n, lo, hi, ret) in BUILTINS {
                if let Some(m) = n.strip_prefix(&format!("{obj}.")) {
                    add(m, "function", format!("{n}({}) -> {}", args(*lo, *hi), ret.name()));
                }
            }
        } else {
            for (n, ..) in ["x", "y", "z", "r", "g", "b", "a"].iter().map(|n| (*n, ())) {
                add(n, "property", "component".into());
            }
            for (n, t3, _) in NODE_PROPS {
                add(n, "property", format!("node property: {}", t3.name()));
            }
            for (n, lo, hi, ret) in NODE_METHODS {
                add(n, "function", format!("{n}({}) -> {}", args(*lo, *hi), ret.name()));
            }
            for t in [rail_script::v2::Ty::Vec3, rail_script::v2::Ty::Array, rail_script::v2::Ty::Dict, rail_script::v2::Ty::Str, rail_script::v2::Ty::Signal] {
                for (n, r) in rail_script::v2::compile::value_methods(t) {
                    add(n, "function", format!("{}.{n}() -> {}", t.name(), r.name()));
                }
            }
        }
    } else if !prefix.is_empty() {
        for (n, kind) in declared(text) {
            add(&n, kind, format!("declared in this script ({kind})"));
        }
        for (n, t3, _) in NODE_PROPS {
            add(n, "property", format!("this node's {n}: {}", t3.name()));
        }
        for (n, lo, hi, ret) in NODE_METHODS {
            add(n, "function", format!("{n}({}) -> {}", args(*lo, *hi), ret.name()));
        }
        for (n, lo, hi, ret) in BUILTINS {
            if !n.contains('.') {
                add(n, "function", format!("{n}({}) -> {}", args(*lo, *hi), ret.name()));
            }
        }
        for k in KEYWORDS.iter().take(24) {
            add(k, "keyword", "keyword".into());
        }
        for t in rail_script::v2::Ty::NAMES.iter().chain(["Input", "Time", "Audio", "Save"].iter()) {
            add(t, "type", "type".into());
        }
        for f in rail_script::v2::compile::LIFECYCLE {
            add(f, "function", "lifecycle function".into());
        }
    }
    out.sort_by_key(|c| (c.label.len(), c.label.clone()));
    out.truncate(40);
    (start, out)
}

fn args(lo: u8, hi: u8) -> String {
    match (lo, hi) {
        (0, 0) => String::new(),
        (l, h) if l == h => (1..=l).map(|i| format!("a{i}")).collect::<Vec<_>>().join(", "),
        (l, h) if h >= 9 => format!("{}…", (1..=l).map(|i| format!("a{i}, ")).collect::<String>()),
        (l, h) => format!("{} [up to {h}]", (1..=l.max(1)).map(|i| format!("a{i}")).collect::<Vec<_>>().join(", ")),
    }
}

/// The identifier around byte `at`.
pub fn word_at(text: &str, at: usize) -> Option<(Range<usize>, &str)> {
    let at = at.min(text.len());
    let start = text[..at].char_indices().rev().take_while(|(_, c)| ident_char(*c)).last().map(|(i, _)| i).unwrap_or(at);
    let end = at + text[at..].char_indices().take_while(|(_, c)| ident_char(*c)).last().map(|(i, c)| i + c.len_utf8()).unwrap_or(0);
    (end > start).then(|| (start..end, &text[start..end]))
}

/// Documentation for engine names and keywords (hover docs, Help).
pub fn doc(word: &str) -> Option<&'static str> {
    DOCS.iter().find(|(n, _)| *n == word).map(|(_, d)| *d)
}

pub const DOCS: &[(&str, &str)] = &[
    ("ready", "func ready(): called once, before the node's first frame."),
    ("update", "func update(delta): called every frame. delta is the time since the last frame, in seconds."),
    ("physics_update", "func physics_update(delta): called every frame after update()."),
    ("paused_update", "func paused_update(delta): called every frame while the game is paused (Game.set_paused(true)), instead of update() and physics_update()."),
    ("Game", "Game.quit(), Game.set_paused(on), Game.is_paused(), Game.set_time_scale(x), Game.get_time_scale(), Game.get_fps(): the running game."),
    ("Display", "Display.set_fullscreen(on), Display.is_fullscreen(), Display.set_window_size(w, h), Display.get_window_size(), Display.set_vsync(on), Display.is_vsync(): the game's window."),
    ("input", "func input(event): called when an input action is pressed or released. event.action is its name, event.pressed is true or false."),
    ("exit", "func exit(): called when the node leaves the game (scene closed or game stopped)."),
    ("position", "position: where the node is, relative to its parent. Vec3 in 3D (meters), Vec2 in 2D (pixels, y down)."),
    ("rotation", "rotation: the node's rotation in radians (Vec3 in 3D, a float in 2D)."),
    ("rotation_degrees", "rotation_degrees: the node's rotation in degrees (Vec3 in 3D, a float in 2D)."),
    ("scale", "scale: size multiplier (1 = normal). Vec3 in 3D, Vec2 in 2D."),
    ("global_position", "global_position: the node's position in the world (read only)."),
    ("visible", "visible: hide or show the node and its children."),
    ("name", "name: the node's name (read only while the game runs)."),
    ("color", "color: the color of a mesh, sprite, light or UI control (Color; a ProgressBar's fill, a TextureRect's tint; a Sprite2D's tint over its image, with its opacity as alpha). On a CPUParticles3D: the particles' color at birth (color_end: at death)."),
    ("text", "text: the text of a Label or Button (String): $Score.text = \"Score: \" + str(score). On the node's own script: self.text."),
    ("value", "value: how full a ProgressBar is (0 to max_value)."),
    ("max_value", "max_value: the value at which a ProgressBar is full."),
    ("disabled", "disabled: a Button that is greyed out and can't be pressed (bool)."),
    ("size", "size: a UI control's width and height (Vec2, design pixels). position is its top-left offset. On a CPUParticles3D: a particle's width in meters at birth (size_end: at death)."),
    ("grab_focus", "grab_focus(): gives a Button the keyboard focus (Enter presses it; Tab and the arrows move it)."),
    ("has_focus", "has_focus() -> bool: true while this Button has the keyboard focus."),
    ("pressed", "pressed: a Button's signal when it is clicked (or Enter is pressed while it has the focus): $Play.connect(\"pressed\", self, \"_on_play\"). Also button_down, button_up, mouse_entered, mouse_exited, focus_entered, focus_exited."),
    ("print", "print(a, b, ...): writes a line to the Output panel."),
    ("get_node", "get_node(\"path\"): the node at a path relative to this one. \"..\" is the parent. Same as $path."),
    ("get_parent", "get_parent(): this node's parent."),
    ("get_children", "get_children(): an Array of this node's children."),
    ("queue_free", "queue_free(): removes the node at the end of the frame."),
    ("emit", "emit(\"signal\", args...): emits one of this node's signals. Same as signal_name.emit(args...)."),
    ("connect", "connect(\"signal\", node, \"method\"): when this node emits the signal, node.method(args...) is called."),
    ("add_to_group", "add_to_group(\"name\"): puts the node in a group."),
    ("remove_from_group", "remove_from_group(\"name\"): takes the node out of a group."),
    ("is_in_group", "is_in_group(\"name\"): true when the node is in the group."),
    ("get_tree_group", "get_tree_group(\"name\"): an Array of all nodes in the group."),
    ("move_and_collide", "move_and_collide(motion: Vec3) -> bool: moves the node, stopping at static and kinematic bodies on its mask (and at mesh boxes). Areas never block; rigid bodies get pushed. True when it hit something."),
    ("move_and_slide", "move_and_slide(velocity) -> velocity: moves for this frame and slides along walls and floors. Returns the velocity without the parts that pushed into them. Vec2 in 2D (pixels per second)."),
    ("is_on_floor", "is_on_floor() -> bool: true when the last move_and_slide touched a floor."),
    ("is_on_wall", "is_on_wall() -> bool: true when the last move_and_slide touched a wall (a surface steeper than 45°)."),
    ("is_on_ceiling", "is_on_ceiling() -> bool: true when the last move_and_slide touched a ceiling."),
    ("get_root_motion", "get_root_motion() -> Vec3: how far root motion moved this character (or this Animator / AnimationTree's model) in the last frame, in world space."),
    ("get_root_rotation", "get_root_rotation() -> float: how far root motion turned it in the last frame (radians, + = left)."),
    ("apply_impulse", "apply_impulse(impulse): pushes a RigidBody3D or RigidBody2D (impulse = mass × change of velocity; pixels in 2D)."),
    ("set_linear_velocity", "set_linear_velocity(velocity): sets a rigid body's speed and direction (m/s, or pixels/s in 2D)."),
    ("raycast", "raycast(from: Vec3, to: Vec3, mask: int = all) -> Dictionary: {} when nothing is hit, else {\"node\": the body hit, \"position\": ..., \"normal\": the surface's direction}. With a mask only bodies on those layers are hit; areas and loose meshes are passed through."),
    ("spawn_scene", "spawn_scene(\"res://file.rscn\", parent = null) -> Node: adds a scene next to this node (or under parent) at once and returns its root: var b = spawn_scene(\"res://bullet.rscn\"); b.position = position; b.setup(dir)."),
    ("change_scene", "change_scene(\"res://file.rscn\"): switches to another scene."),
    ("play_sound", "play_sound(\"res://file.wav\"): plays a sound file (.wav or .ogg) once, on the SFX bus."),
    ("play_animation", "play_animation(\"name\"): plays an animation on this node's Animator child (or on this node, if it is one)."),
    ("play", "play(\"name\", fade = 0): on an Animator (or a node with one as child): plays an animation; with fade (seconds) it cross-fades from the current one. Playing what already plays keeps it going. On an AudioSource: play(from = 0) starts its sound (again) from that second. On an AnimatedSprite2D: play(\"walk\") (play() resumes); it emits animation_finished() when a one-shot animation ends and animation_looped() when a looping one starts over."),
    ("set_cell", "set_cell(cell, tile): put tile number `tile` (counted in the tileset from 0; -1 erases) in a TileMap2D cell (Vec2(x, y)). Solid tiles collide at once."),
    ("erase_cell", "erase_cell(cell): empty a TileMap2D cell."),
    ("get_cell", "get_cell(cell) -> int: the tile in a TileMap2D cell, -1 when empty."),
    ("local_to_map", "local_to_map(position) -> Vec2: the TileMap2D cell at a position in the map's pixels (use to_local(global) first for a scene position)."),
    ("map_to_local", "map_to_local(cell) -> Vec2: the middle of a TileMap2D cell, in the map's pixels."),
    ("clear", "clear(): empty every cell of a TileMap2D."),
    ("get_used_cells", "get_used_cells() -> Array: every painted cell of a TileMap2D (Vec2s)."),
    ("make_current", "make_current(): this Camera2D or Camera3D shows the game from now on (the others stop being current)."),
    ("set_bone_rotation", "set_bone_rotation(bone, rotation): on a MeshInstance3D with a skinned model: turn the bone (Vec3, radians, like rotation) on top of the animation, before IK. Vec3(0, 0, 0): back to the animation alone."),
    ("set_bone_scale", "set_bone_scale(bone, scale): on a MeshInstance3D with a skinned model: scale the bone (and the bones below it) on top of the animation; 1: normal."),
    ("get_screen_center_position", "get_screen_center_position() -> Vec2: the middle of what the 2D game shows, in scene pixels (where the Camera2D looks, inside its limits)."),
    ("get_global_mouse_position", "get_global_mouse_position() -> Vec2: the mouse in 2D scene pixels, through the Camera2D (for aiming or clicking on things)."),
    ("zoom", "zoom: how close a Camera2D is (2 = things look twice as big)."),
    ("offset", "offset: a Camera2D's view shifted from the node, in pixels (Vec2)."),
    ("influence", "influence: how much a SkeletonIK3D pulls its bone onto the target, 0..1 (0 = the animation as it is)."),
    ("position_smoothing_speed", "position_smoothing_speed: how fast a Camera2D catches up with its node (0 = at once)."),
    ("limit_left", "limit_left, limit_top, limit_right, limit_bottom: edges a Camera2D's view does not go past (pixels)."),
    ("pause", "pause(): an AnimatedSprite2D stops where it is; play() goes on from there (stop() goes back to the first frame)."),
    ("animation", "animation: the name of the animation an AnimatedSprite2D plays (setting it changes the animation without starting it; play(\"name\") starts it)."),
    ("speed_scale", "speed_scale: how fast an AnimatedSprite2D plays (1 = its animations' own FPS, 2 = twice as fast)."),
    ("autoplay", "autoplay: the animation an AnimatedSprite2D plays when the scene starts."),
    ("queue", "queue(\"name\"): plays the animation when the current one ends (at once if nothing plays)."),
    ("stop", "stop(): stops the Animator (the nodes stay where the animation left them), the AudioSource's sound, or an AnimatedSprite2D (back to the first frame)."),
    ("is_playing", "is_playing() -> bool: true while the Animator, the AudioSource or the AnimatedSprite2D plays. An AudioSource emits finished() when its sound ends."),
    ("volume_db", "volume_db: an AudioSource's loudness in dB (0: as recorded, -6: half, -80: silent)."),
    ("pitch_scale", "pitch_scale: an AudioSource's speed and pitch (1: normal, 2: an octave up and twice as fast)."),
    ("bus", "bus: the mixer bus an AudioSource plays on, like \"Music\" or \"SFX\"."),
    ("Audio", "Audio.set_bus_volume_db(\"Music\", -6), Audio.get_bus_volume_db(\"Music\"), Audio.set_bus_mute(\"SFX\", true), Audio.is_bus_mute(\"SFX\"): the mixer's buses (volume sliders in a settings menu)."),
    ("Save", "Save.write(\"user://save.ron\", data), Save.read(\"user://save.ron\", default), Save.exists(path), Save.remove(path), Save.list(\"user://slots\"): save and load game data. user:// is the game's save folder; res:// (read only) is the game's own files."),
    ("write", "Save.write(\"user://file.ron\", value) -> bool: saves a value (numbers, text, lists, dictionaries, Vec2/Vec3, Color) as a text file. false (and a warning) if it could not."),
    ("read", "Save.read(\"user://file.ron\", default) -> the saved value, or default when there is no such file (or it is broken: then also a warning)."),
    ("exists", "Save.exists(\"user://file.ron\") -> bool: is there such a file or folder?"),
    ("remove", "Save.remove(\"user://file.ron\") -> bool: deletes a save file; false if there was none."),
    ("list", "Save.list(\"user://slots\") -> Array: the names in a folder, sorted (folders end with /)."),
    ("set_bus_volume_db", "Audio.set_bus_volume_db(\"bus\", db): a bus's volume in dB (0: full, -6: half, -80: silent)."),
    ("get_bus_volume_db", "Audio.get_bus_volume_db(\"bus\") -> float: a bus's volume in dB."),
    ("set_bus_mute", "Audio.set_bus_mute(\"bus\", true/false): silence a bus (and what sends to it)."),
    ("linear_to_db", "linear_to_db(x) -> float: a 0..1 loudness (a slider) as dB for volume_db or a bus: 1 → 0, 0.5 → -6, 0 → -80."),
    ("db_to_linear", "db_to_linear(db) -> float: dB back to 0..1."),
    ("is_bus_mute", "Audio.is_bus_mute(\"bus\") -> bool: true while the bus is muted."),
    ("current_animation", "current_animation() -> String: name of the playing animation (\"\" when stopped). The Animator emits animation_finished(name) when a non-looping animation ends."),
    ("seek", "seek(seconds): on an Animator (or a node with one as child): jumps to that time in the playing animation."),
    ("set_speed", "set_speed(x): on an Animator: plays x times as fast (1 normal, 0.5 slow motion, 0 frozen). Same as its speed property."),
    ("get_speed", "get_speed() -> float: the Animator's speed."),
    ("get_position", "get_position() -> float: seconds into the playing animation (0 when stopped)."),
    ("get_length", "get_length() -> float: length of the playing animation in seconds (0 when stopped)."),
    ("set_param", "set_param(\"name\", value): on an AnimationTree (or a node with one as child): sets a tree parameter: a blend amount, a speed for a blend space, or a condition (true/false) for state machine transitions."),
    ("travel", "travel(\"state\"): on an AnimationTree: goes to that state of its state machine (cross-fading as its transition says). The tree emits state_changed(name)."),
    ("get_state", "get_state() -> String: the current state of the AnimationTree's state machine."),
    ("min_value", "min_value: the smallest value of a HSlider / VSlider."),
    ("step", "step: a slider's values are multiples of this (0: any value)."),
    ("button_pressed", "button_pressed: a CheckBox is ticked (true / false). Signal toggled(on)."),
    ("selected", "selected: the chosen item of an OptionButton (its line in text, from 0; -1: none). Signal item_selected(index)."),
    ("scroll_vertical", "scroll_vertical: how far a ScrollContainer is scrolled, in pixels from the top."),
    ("editable", "editable: this LineEdit can be typed in while the game runs."),
    ("secret", "secret: a LineEdit shows * instead of the letters (passwords)."),
    ("max_length", "max_length: the most characters a LineEdit takes (0: no limit)."),
    ("tr", "tr(\"KEY\") -> str: the key's text in the chosen language (translations/*.csv); the key itself when it is not there."),
    ("Game.set_locale", "Game.set_locale(\"tr\") -> bool: show the game in another language (a column of translations/*.csv)."),
    ("Game.get_locale", "Game.get_locale() -> str: the chosen language's code."),
    ("Game.get_locales", "Game.get_locales() -> Array: the languages in the translation files."),
    ("start_simulation", "start_simulation(): a Ragdoll3D's model falls limp (physics moves its bones)."),
    ("stop_simulation", "stop_simulation(): the Ragdoll3D gives the bones back to the animation."),
    ("is_simulating", "is_simulating() -> bool: is the Ragdoll3D's simulation running?"),
    ("progress", "progress: how many meters along its Path3D a PathFollow3D sits."),
    ("progress_ratio", "progress_ratio: the same as a part of the path, 0 (start) to 1 (end)."),
    ("rotate", "rotate: a PathFollow3D turns so its -Z points along the path."),
    ("closed", "closed: a Path3D joins its last point back to the first."),
    ("get_path_length", "get_path_length() -> float: a Path3D's length in meters."),
    ("get_point_count", "get_point_count() -> int: how many points a Path3D has."),
    ("get_point", "get_point(i) -> Vec3: point i of a Path3D (in its own space)."),
    ("set_point", "set_point(i, Vec3): move point i of a Path3D."),
    ("add_point", "add_point(Vec3): add a point at the end of a Path3D."),
    ("clear_points", "clear_points(): remove all of a Path3D's points."),
    ("sample_path", "sample_path(meters) -> Vec3: the spot that far along a Path3D (its own space)."),
    ("get_forward", "get_forward() -> Vec3: where the node faces (its -Z axis) in the world, length 1."),
    ("get_right", "get_right() -> Vec3: the node's right (+X axis) in the world, length 1."),
    ("get_up", "get_up() -> Vec3: the node's up (+Y axis) in the world, length 1."),
    ("start", "start(seconds = wait_time): starts a Timer counting down; it says timeout() at the end."),
    ("is_stopped", "is_stopped() -> bool: the Timer is not counting."),
    ("tween_property", "tween_property(node, \"property\", to, seconds, ease = \"linear\") -> float: slides a property to a value (ease: linear, in, out, in_out). Returns the time: await wait(tween_property(...))."),
    ("move_toward", "move_toward(from, to, delta): a number or vector moved toward to by at most delta."),
    ("lerp_angle", "lerp_angle(from, to, t): between two angles in radians, the short way round."),
    ("time_left", "time_left: seconds until a Timer's timeout()."),
    ("wait_time", "wait_time: a Timer's time in seconds."),
    ("global_rotation", "global_rotation: the node's rotation in the world, in radians (read only)."),
    ("get_joy_axis", "Input.get_joy_axis(\"left_x\"): a gamepad stick (-1..1) or trigger (0..1): left_x, left_y, right_x, right_y, trigger_left, trigger_right."),
    ("get_joy_vector", "Input.get_joy_vector(\"left\" or \"right\") -> Vec2: a gamepad stick as a direction."),
    ("is_joy_connected", "Input.is_joy_connected() -> bool: a gamepad is plugged in."),
    ("light_energy", "light_energy: how strong an OmniLight3D, SpotLight3D or DirectionalLight3D is (float)."),
    ("omni_range", "omni_range: how far an OmniLight3D reaches, in meters."),
    ("spot_range", "spot_range: how far a SpotLight3D reaches, in meters."),
    ("spot_angle", "spot_angle: half the opening of a SpotLight3D's cone, in degrees (1..89)."),
    ("look_at", "look_at(target: Vec3): turns the node so its front (-Z) faces the target."),
    ("has_method", "node.has_method(\"name\") -> bool: the node's script has this function (or the node has this built-in method)."),
    ("call", "node.call(\"name\", args...): calls a function of the node's script (or a built-in method) by name; returns its result."),
    ("get", "node.get(\"name\"): a property of the node or a variable of its script, by name."),
    ("set", "node.set(\"name\", value): sets a property of the node or a variable of its script, by name."),
    ("restart", "restart(): on a CPUParticles3D: clears its particles and sends them out again from the start (also turns emitting on)."),
    ("play_at", "play_at(position): on an AudioSource: one more copy of its sound, started at a world point (Vec3) with its volume and pitch; it stays there and nothing else stops (hits, footsteps)."),
    ("emit_burst", "emit_burst(count): on a CPUParticles3D: sends out count particles at once, whether it is emitting or not (a hit, a spark)."),
    ("emitting", "emitting: a CPUParticles3D sends out particles while true. Setting it to true starts a new cycle; a one_shot node sets it to false itself, then emits finished() when its last particle is gone."),
    ("amount", "amount: how many particles a CPUParticles3D has alive at most (1 to 4096)."),
    ("lifetime", "lifetime: how long each particle of a CPUParticles3D lives, in seconds (also the length of one cycle)."),
    ("one_shot", "one_shot: a CPUParticles3D sends its particles out once, then stops (an explosion)."),
    ("get_next_path_position", "get_next_path_position() -> Vec3: on a NavigationAgent3D: the next corner of the path to target_position; move the character toward it. It emits navigation_finished() when the target is reached."),
    ("is_navigation_finished", "is_navigation_finished() -> bool: on a NavigationAgent3D: true once the character is within target_desired_distance of the target (or of the nearest point it can reach)."),
    ("is_target_reachable", "is_target_reachable() -> bool: on a NavigationAgent3D: false when its path cannot get all the way to the target."),
    ("distance_to_target", "distance_to_target() -> float: on a NavigationAgent3D: how far is left along the path, in meters."),
    ("get_current_path", "get_current_path() -> Array: on a NavigationAgent3D: the corners (Vec3) of its path."),
    ("target_position", "target_position: where a NavigationAgent3D should lead its character (Vec3). Setting it finds a new path."),
    ("Navigation", "Navigation.get_path(from, to) -> Array of Vec3 corners along the walkable floor of the scene's NavigationRegion3D; Navigation.get_closest_point(p) -> the nearest point on it."),
    ("get_path", "Navigation.get_path(from: Vec3, to: Vec3) -> Array: corners of a path along the walkable floor (empty without a NavigationRegion3D)."),
    ("get_closest_point", "Navigation.get_closest_point(p: Vec3) -> Vec3: the nearest point on the walkable floor."),
    ("opacity", "opacity: how solid a Sprite2D is (1 solid, 0 invisible), or a CPUParticles3D's particles at birth (opacity_end: at death; 0 fades them out)."),
    ("frame", "frame: the frame of a Sprite2D's sprite sheet shown, from 0 (left to right, then down). Past the last it wraps, so frame += 1 loops. On an AnimatedSprite2D playing an animation: the frame within the animation."),
    ("hframes", "hframes: how many frames side by side a Sprite2D's image has (columns); vframes: how many rows."),
    ("vframes", "vframes: how many rows of frames a Sprite2D's image has; hframes: how many columns."),
    ("flip_h", "flip_h: a Sprite2D's image mirrored left to right (true when a character faces left)."),
    ("flip_v", "flip_v: a Sprite2D's image mirrored top to bottom."),
    ("explosiveness", "explosiveness: 0 = a CPUParticles3D sends particles out one after another, 1 = all at once."),
    ("wait", "wait(seconds): use with await to pause the function: await wait(0.5)."),
    ("await", "await: pauses the function until a timer ends (await wait(1.0)) or a signal is emitted (await my_signal)."),
    ("Input", "Input.is_action_pressed(\"name\"), Input.is_action_just_pressed(\"name\"), Input.is_action_just_released(\"name\"), Input.get_axis(..), Input.get_vector(..), Input.get_mouse_motion(), Input.set_mouse_mode(\"captured\")."),
    ("is_action_pressed", "Input.is_action_pressed(\"name\") -> bool: true while the action's key is held."),
    ("get_axis", "Input.get_axis(\"negative\", \"positive\") -> float: -1, 0 or 1 from two actions (left/right)."),
    ("get_vector", "Input.get_vector(\"left\", \"right\", \"up\", \"down\") -> Vec2: four actions as a direction, at most length 1."),
    ("get_mouse_motion", "Input.get_mouse_motion() -> Vec2: how far the mouse moved this frame (640 across the game view). For mouse look."),
    ("get_mouse_position", "Input.get_mouse_position() -> Vec2: the cursor in pixels of the game view."),
    ("get_mouse_wheel", "Input.get_mouse_wheel() -> float: wheel notches this frame (+ = away from you)."),
    ("set_mouse_mode", "Input.set_mouse_mode(\"captured\" or \"visible\"): hide and lock the cursor for mouse look, or give it back."),
    ("is_mouse_captured", "Input.is_mouse_captured() -> bool: true while the cursor is captured."),
    ("is_action_just_pressed", "Input.is_action_just_pressed(\"name\") -> bool: true only in the frame the key went down."),
    ("is_action_just_released", "Input.is_action_just_released(\"name\") -> bool: true only in the frame the key went up."),
    ("Time", "Time.now() -> float: seconds since the game started."),
    ("Vec2", "Vec2(x, y): a 2D vector. .x .y, .length(), .normalized(), .dot(), .lerp(), .distance_to()."),
    ("Vec3", "Vec3(x, y, z): a 3D vector. .x .y .z, .length(), .normalized(), .dot(), .cross(), .lerp(), .distance_to()."),
    ("Color", "Color(r, g, b[, a]) with 0..1 channels, or Color(\"#FFA11F\"). .r .g .b .a"),
    ("range", "range(n), range(from, to), range(from, to, step): numbers for a for loop."),
    ("len", "len(x): size of an Array, Dictionary or String."),
    ("str", "str(a, b, ...): turns values into text and joins them."),
    ("lerp", "lerp(a, b, t): goes from a (t = 0) to b (t = 1). Works on numbers, Vec2, Vec3 and Color."),
    ("clamp", "clamp(x, min, max): keeps x inside min..max."),
    ("randf", "randf(): a random float from 0 to 1."),
    ("randf_range", "randf_range(min, max): a random float between min and max."),
    ("func", "func name(arg: Type) -> Type: declares a function. The body is indented below."),
    ("var", "var name: Type = value, or var name := value (type inferred)."),
    ("const", "const NAME := value: a value that never changes (folded when compiled)."),
    ("signal", "signal name(arg: Type): declares a signal this node can emit."),
    ("extends", "extends Node3D: says which kind of node the script is for."),
    ("match", "match value: then indented cases like 1, 2: / \"text\": / _: (anything else)."),
    ("export", "@export var name: Type = value: shows the variable in the Inspector; changes are saved in the scene."),
    ("export_range", "@export_range(min, max, step) var name := value: an exported number with a slider."),
];

/// Byte ranges of `query` in `text` (empty query: none).
pub fn find_all(text: &str, query: &str, match_case: bool) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    if match_case {
        return text.match_indices(query).map(|(i, m)| i..i + m.len()).collect();
    }
    let (t, q) = (text.to_lowercase(), query.to_lowercase());
    // Lowercasing can change byte lengths for some scripts; only trust ASCII.
    if t.len() != text.len() {
        return text.match_indices(query).map(|(i, m)| i..i + m.len()).collect();
    }
    t.match_indices(&q).map(|(i, m)| i..i + m.len()).collect()
}

/// Replace every match; returns the new text and the count.
pub fn replace_all(text: &str, query: &str, with: &str, match_case: bool) -> (String, usize) {
    let hits = find_all(text, query, match_case);
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for r in &hits {
        out.push_str(&text[last..r.start]);
        out.push_str(with);
        last = r.end;
    }
    out.push_str(&text[last..]);
    (out, hits.len())
}

/// Byte index where 1-based `line` starts (clamped).
pub fn line_start(text: &str, line: usize) -> usize {
    if line <= 1 {
        return 0;
    }
    text.match_indices('\n').nth(line - 2).map(|(i, _)| i + 1).unwrap_or(text.len())
}

/// Byte index of 1-based (line, column).
pub fn index_of(text: &str, line: usize, col: usize) -> usize {
    let s = line_start(text, line);
    let line_text = &text[s..];
    s + line_text.char_indices().nth(col.saturating_sub(1)).map(|(i, _)| i).unwrap_or(line_text.find('\n').unwrap_or(line_text.len()))
}

/// A `file.rail:line:col` (or `file.rail:line`) location in an Output line.
pub fn parse_location(line: &str) -> Option<(String, usize, usize)> {
    let at = line.find(".rail:")?;
    let start = line[..at].rfind(|c: char| c.is_whitespace() || c == '(' || c == '"').map(|i| i + 1).unwrap_or(0);
    let file = &line[start..at + 5];
    let mut nums = line[at + 6..].split(':').map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>());
    let ln: usize = nums.next()?.parse().ok()?;
    let col: usize = nums.next().and_then(|c| c.parse().ok()).unwrap_or(1);
    Some((file.trim_start_matches("res://").to_string(), ln, col))
}

/// Kind of an Output line: 0 = message, 1 = warning, 2 = error.
pub fn line_kind(line: &str) -> usize {
    if line.contains("ERROR") || line.starts_with("Could not") || line.contains("error:") {
        2
    } else if line.contains("WARNING") || line.contains("Note:") || line.contains("warning") {
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors() {
        let t = "@export var speed := 1.5 # fast\nfunc update(delta):\n    print(\"hi\", $Child)\n";
        let kinds: Vec<(&str, Span)> = highlight(t).into_iter().filter(|(_, k)| *k != Span::Plain).map(|(r, k)| (&t[r], k)).collect();
        assert!(kinds.contains(&("@export", Span::Annotation)));
        assert!(kinds.contains(&("var", Span::Keyword)));
        assert!(kinds.contains(&("1.5", Span::Number)));
        assert!(kinds.contains(&("# fast", Span::Comment)));
        assert!(kinds.contains(&("update", Span::Function)));
        assert!(kinds.contains(&("\"hi\"", Span::Str)));
        assert!(kinds.contains(&("$Child", Span::Annotation)));
        let total: usize = highlight(t).iter().map(|(r, _)| r.len()).sum();
        assert_eq!(total, t.len(), "spans cover the text");
    }

    #[test]
    fn indent_rules() {
        assert_eq!(auto_indent("func update(delta):"), "    ");
        assert_eq!(auto_indent("    if x: # comment"), "        ");
        assert_eq!(auto_indent("        return"), "    ");
        assert_eq!(auto_indent("    var a = 1"), "    ");
        assert_eq!(auto_indent("\tif a:"), "\t\t");
    }

    #[test]
    fn brackets() {
        let t = "f(a[1], (b))";
        assert_eq!(matching_bracket(t, 1), Some((1, 11)));
        assert_eq!(matching_bracket(t, 12), Some((1, 11)), "just after the closing one");
        assert_eq!(matching_bracket(t, 3), Some((3, 5)));
        assert_eq!(matching_bracket("abc", 1), None);
    }

    #[test]
    fn completion() {
        let t = "@export var speed := 1.0\nfunc update(delta):\n    spe";
        let (start, c) = completions(t, t.len());
        assert_eq!(&t[start..], "spe");
        assert_eq!(c[0].label, "speed");
        let t = "func ready():\n    Input.is_a";
        let (_, c) = completions(t, t.len());
        assert!(c.iter().any(|c| c.label == "is_action_pressed"), "{c:?}");
        let t = "func ready():\n    $Door.queue";
        let (_, c) = completions(t, t.len());
        assert_eq!(c[0].label, "queue_free");
        let t = "func ready():\n    rot";
        assert!(completions(t, t.len()).1.iter().any(|c| c.label == "rotation_degrees"));
        assert!(completions("x", 0).1.is_empty());
    }

    #[test]
    fn docs_and_words() {
        assert!(doc("move_and_collide").unwrap().contains("Vec3"));
        assert_eq!(word_at("a speed b", 4).map(|w| w.1), Some("speed"));
        assert_eq!(word_at("a speed b", 1).map(|w| w.1), Some("a"));
        for (n, ..) in NODE_METHODS {
            assert!(doc(n).is_some(), "every node method has docs: {n}");
        }
        for (n, ..) in NODE_PROPS {
            assert!(doc(n).is_some(), "every node property has docs: {n}");
        }
    }

    #[test]
    fn output_locations() {
        assert_eq!(parse_location("[game] ERROR: scripts/cube.rail:10:27: unknown name"), Some(("scripts/cube.rail".into(), 10, 27)));
        assert_eq!(parse_location("WARNING scripts/a.rail: x"), None);
        assert_eq!(parse_location("at res://b.rail:3"), Some(("b.rail".into(), 3, 1)));
        assert_eq!((line_kind("[game] ERROR: x"), line_kind("WARNING y"), line_kind("hello")), (2, 1, 0));
    }

    #[test]
    fn find_replace_and_lines() {
        let t = "Speed speed SPEED";
        assert_eq!(find_all(t, "speed", false).len(), 3);
        assert_eq!(find_all(t, "speed", true), vec![6..11]);
        assert_eq!(replace_all(t, "speed", "v", false), ("v v v".to_string(), 3));
        let t = "a\nbc\ndef";
        assert_eq!(line_start(t, 3), 5);
        assert_eq!(index_of(t, 3, 2), 6);
        assert_eq!(index_of(t, 9, 1), t.len());
    }
}

// ------------------------------------------------------------ multi-cursor

/// One edit typed at every caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaretEdit<'a> {
    Insert(&'a str),
    Backspace,
    Delete,
}

/// A move of every caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaretMove {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

fn floor_char(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Carets (byte offsets) sorted, on char boundaries, without doubles.
pub fn tidy_carets(text: &str, carets: &[usize]) -> Vec<usize> {
    let mut v: Vec<usize> = carets.iter().map(|&c| floor_char(text, c)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Type `e` at every caret; returns the carets after it (tidied).
pub fn edit_carets(text: &mut String, carets: &[usize], e: CaretEdit) -> Vec<usize> {
    let carets = tidy_carets(text, carets);
    let mut out = Vec::with_capacity(carets.len());
    // From the last caret back, so earlier offsets stay right; the ones
    // done already (further on) shift by each edit.
    for &c in carets.iter().rev() {
        let (pos, delta): (usize, isize) = match e {
            CaretEdit::Insert(s) => {
                text.insert_str(c, s);
                (c + s.len(), s.len() as isize)
            }
            CaretEdit::Backspace => match text[..c].chars().next_back() {
                Some(ch) => {
                    let p = c - ch.len_utf8();
                    text.replace_range(p..c, "");
                    (p, -(ch.len_utf8() as isize))
                }
                None => (c, 0),
            },
            CaretEdit::Delete => match text[c..].chars().next() {
                Some(ch) => {
                    text.replace_range(c..c + ch.len_utf8(), "");
                    (c, -(ch.len_utf8() as isize))
                }
                None => (c, 0),
            },
        };
        for o in out.iter_mut() {
            *o = (*o as isize + delta) as usize;
        }
        out.push(pos);
    }
    tidy_carets(text, &out)
}

fn caret_line_start(text: &str, c: usize) -> usize {
    text[..c].rfind('\n').map_or(0, |i| i + 1)
}

fn caret_line_end(text: &str, c: usize) -> usize {
    text[c..].find('\n').map_or(text.len(), |i| c + i)
}

/// The caret `c` moved by `m` (Up/Down keep the column in chars, as far
/// as the other line allows; at the first/last line they stay).
pub fn move_caret(text: &str, c: usize, m: CaretMove) -> usize {
    let c = floor_char(text, c);
    match m {
        CaretMove::Left => text[..c].chars().next_back().map_or(c, |ch| c - ch.len_utf8()),
        CaretMove::Right => text[c..].chars().next().map_or(c, |ch| c + ch.len_utf8()),
        CaretMove::Home => caret_line_start(text, c),
        CaretMove::End => caret_line_end(text, c),
        CaretMove::Up | CaretMove::Down => {
            let start = caret_line_start(text, c);
            let col = text[start..c].chars().count();
            let other = if m == CaretMove::Up {
                if start == 0 {
                    return c;
                }
                caret_line_start(text, start - 1)
            } else {
                let end = caret_line_end(text, c);
                if end == text.len() {
                    return c;
                }
                end + 1
            };
            let other_end = caret_line_end(text, other);
            text[other..other_end].char_indices().nth(col).map_or(other_end, |(i, _)| other + i)
        }
    }
}

#[cfg(test)]
mod caret_tests {
    use super::*;

    #[test]
    fn typing_at_several_carets() {
        let mut t = String::from("var a\nvar b\nvar c");
        // At the end of each line.
        let c = edit_carets(&mut t, &[5, 11, 17], CaretEdit::Insert(" := 0"));
        assert_eq!(t, "var a := 0\nvar b := 0\nvar c := 0");
        assert_eq!(c, vec![10, 21, 32]);
        let c = edit_carets(&mut t, &c, CaretEdit::Backspace);
        assert_eq!(t, "var a := \nvar b := \nvar c := ");
        let c = edit_carets(&mut t, &c, CaretEdit::Insert("ş"));
        assert_eq!(t, "var a := ş\nvar b := ş\nvar c := ş");
        // Delete at the line starts.
        let starts: Vec<usize> = c.iter().map(|&x| caret_line_start(&t, x)).collect();
        let c = edit_carets(&mut t, &starts, CaretEdit::Delete);
        assert_eq!(t, "ar a := ş\nar b := ş\nar c := ş");
        assert_eq!(c, vec![0, 11, 22]);
        // Two carets in one place count once; Backspace at 0 does nothing.
        let mut u = String::from("ab");
        assert_eq!(edit_carets(&mut u, &[0, 0, 2], CaretEdit::Backspace), vec![0, 1]);
        assert_eq!(u, "a");
    }

    #[test]
    fn carets_move_by_char_and_line() {
        let t = "abc\nş\nlonger line";
        assert_eq!(move_caret(t, 2, CaretMove::Down), 6, "column 2 does not fit: end of 'ş'");
        assert_eq!(move_caret(t, 6, CaretMove::Down), 8, "column 1 of the next line");
        assert_eq!(move_caret(t, 8, CaretMove::Up), 6);
        assert_eq!(move_caret(t, 1, CaretMove::Up), 1, "first line: stays");
        assert_eq!(move_caret(t, 6, CaretMove::Left), 4, "back over the two-byte ş");
        assert_eq!(move_caret(t, 4, CaretMove::Right), 6);
        assert_eq!((move_caret(t, 9, CaretMove::Home), move_caret(t, 9, CaretMove::End)), (7, t.len()));
    }
}

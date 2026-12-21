//! Projects: a folder with `project.rail` (name, main scene, window size),
//! scenes, scripts and assets. The Project Manager creates and lists them.

use crate::scene::{EditScene, SceneTemplate};
use rail_assets::{parse_ron, to_ron, Value};
use std::path::{Path, PathBuf};

pub const PROJECT_FILE: &str = "project.rail";

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectInfo {
    pub name: String,
    pub dir: PathBuf,
    /// Main scene, relative to `dir`.
    pub main_scene: String,
    pub window: (u32, u32),
    /// Files converted from the old (pre-Rail) names when the project was
    /// opened; empty for normal projects. See [`crate::migrate`].
    pub migrated: Vec<String>,
    /// Named colors of this project (Inspector color picker).
    pub palette: crate::color::Palette,
    /// Input actions and their keys (Project Settings > Input Map).
    pub input: Vec<(String, Vec<String>)>,
    /// Renderer for the game's 3D: one of [`RENDERERS`] (`"auto"` by default).
    pub renderer: String,
    /// Save folder name for `user://` (`user_dir:`); empty: the project's name.
    pub user_dir: String,
    /// Wait for the screen's refresh when the GPU draws the game (`vsync:`).
    pub vsync: bool,
    /// Language the game starts in (`locale:`, a column of
    /// translations/*.csv); empty: the files' first one.
    pub locale: String,
    /// Esc ends the game (`esc_quits:`); default off.
    pub esc_quits: bool,
    /// The software renderer draws omni/spot light shadows
    /// (`light_shadows:`); default off.
    pub light_shadows: bool,
}

/// Renderer choices (`renderer:` in `project.rail`): value, label, help.
pub const RENDERERS: [(&str, &str, &str); 3] = [
    ("auto", "Auto", "The GPU if this computer has a usable one, else the software renderer."),
    ("software", "Software (CPU)", "Always Rail's own software renderer. Same image on every computer."),
    ("gpu", "GPU", "The graphics card. If it can't start, the game warns and uses software."),
];

/// The renderer value as written in `project.rail` (unknown values: auto).
pub fn renderer_value(s: &str) -> &'static str {
    let s = s.trim().to_ascii_lowercase();
    if s == "cpu" {
        return "software";
    }
    RENDERERS.iter().find(|r| r.0 == s).map_or("auto", |r| r.0)
}

impl ProjectInfo {
    pub fn main_scene_path(&self) -> PathBuf {
        self.dir.join(&self.main_scene)
    }

    /// The game's `user://` folder (where its saves go), as the game finds it.
    pub fn user_folder(&self) -> Option<PathBuf> {
        let name = if self.user_dir.trim().is_empty() { self.name.as_str() } else { self.user_dir.trim() };
        rail_script::storage::user_folder(name)
    }

    /// Read `dir/project.rail` (converting an old project first, once).
    pub fn load(dir: &Path) -> Result<ProjectInfo, String> {
        let migrated = crate::migrate::migrate(dir)?;
        let path = dir.join(PROJECT_FILE);
        let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let v = parse_ron(&src).map_err(|e| format!("{}: {e}", path.display()))?;
        if v.name() != Some("Project") {
            return Err(format!("{}: expected Project(..)", path.display()));
        }
        let window = v.get("window").and_then(|w| w.floats::<2>()).map(|w| (w[0] as u32, w[1] as u32)).unwrap_or((1280, 720));
        Ok(ProjectInfo {
            name: v.get("name").and_then(|s| s.as_str()).unwrap_or("Rail project").to_string(),
            dir: dir.to_path_buf(),
            main_scene: v.get("main_scene").and_then(|s| s.as_str()).unwrap_or("main.rscn").to_string(),
            window,
            migrated,
            palette: crate::color::Palette::from_value(v.get("palette")),
            input: input_from_value(v.get("input")),
            renderer: renderer_value(v.get("renderer").and_then(|s| s.as_str()).unwrap_or("auto")).to_string(),
            user_dir: v.get("user_dir").and_then(|s| s.as_str()).unwrap_or("").trim().to_string(),
            vsync: v.get("vsync").and_then(|b| b.as_bool()).unwrap_or(true),
            locale: v.get("locale").and_then(|s| s.as_str()).unwrap_or("").trim().to_string(),
            esc_quits: v.get("esc_quits").and_then(|b| b.as_bool()).unwrap_or(false),
            light_shadows: v.get("light_shadows").and_then(|b| b.as_bool()).unwrap_or(false),
        })
    }

    /// Write `dir/project.rail` (keeps other fields the file may have).
    pub fn save(&self) -> Result<(), String> {
        let path = self.dir.join(PROJECT_FILE);
        let mut fields: Vec<(String, Value)> = match std::fs::read_to_string(&path).ok().and_then(|s| parse_ron(&s).ok()) {
            Some(Value::Struct(_, f)) => f,
            _ => Vec::new(),
        };
        let mut set = |k: &str, v: Value| match fields.iter_mut().find(|(n, _)| n == k) {
            Some(slot) => slot.1 = v,
            None => fields.push((k.to_string(), v)),
        };
        set("name", Value::str(&self.name));
        set("main_scene", Value::str(&self.main_scene));
        set("window", Value::tup(&[self.window.0 as f32, self.window.1 as f32]));
        set("palette", self.palette.to_value());
        set("renderer", Value::str(renderer_value(&self.renderer)));
        set("input", Value::List(self.input.iter().map(|(a, keys)| Value::Tuple(None, vec![Value::str(a), Value::List(keys.iter().map(|k| Value::str(k)).collect())])).collect()));
        if !self.vsync {
            set("vsync", Value::Bool(false));
        }
        if !self.user_dir.trim().is_empty() {
            set("user_dir", Value::str(self.user_dir.trim()));
        } else {
            fields.retain(|(k, _)| k != "user_dir");
        }
        if self.vsync {
            fields.retain(|(k, _)| k != "vsync");
        }
        fields.retain(|(k, _)| k != "esc_quits");
        if self.esc_quits {
            fields.push(("esc_quits".to_string(), Value::Bool(true)));
        }
        fields.retain(|(k, _)| k != "light_shadows");
        if self.light_shadows {
            fields.push(("light_shadows".to_string(), Value::Bool(true)));
        }
        if self.locale.trim().is_empty() {
            fields.retain(|(k, _)| k != "locale");
        } else {
            fields.retain(|(k, _)| k != "locale");
            fields.push(("locale".to_string(), Value::str(self.locale.trim())));
        }
        let text = to_ron(&Value::Struct(Some("Project".into()), fields));
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// A Rail project folder (or an old one that is converted when opened).
/// Actions new projects start with (the names the script templates use).
pub fn default_input() -> Vec<(String, Vec<String>)> {
    [("move_left", ["A", "Left"]), ("move_right", ["D", "Right"]), ("move_forward", ["W", "Up"]), ("move_back", ["S", "Down"]), ("jump", ["Space", ""])]
        .iter()
        .map(|(a, k)| (a.to_string(), k.iter().filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()))
        .collect()
}

/// Read `input: [("jump", ["Space"]), ...]`.
pub fn input_from_value(v: Option<&Value>) -> Vec<(String, Vec<String>)> {
    let Some(Value::List(items)) = v else { return Vec::new() };
    items
        .iter()
        .filter_map(|it| match it {
            Value::Tuple(_, parts) => {
                let name = parts.first()?.as_str()?.to_string();
                let keys = match parts.get(1) {
                    Some(Value::List(k)) => k.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                    _ => Vec::new(),
                };
                Some((name, keys))
            }
            _ => None,
        })
        .collect()
}

pub fn is_project(dir: &Path) -> bool {
    dir.join(PROJECT_FILE).is_file() || dir.join(crate::migrate::LEGACY_PROJECT_FILE).is_file()
}

/// Folder name made from a project name.
pub fn folder_name(name: &str) -> String {
    let s: String = name.trim().chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '_' }).collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        "New Project".into()
    } else {
        s
    }
}

/// Create a project in `parent/<name>` with a starter scene. Refuses to use
/// a folder that already has files in it.
pub fn create(parent: &Path, name: &str, template: SceneTemplate) -> Result<ProjectInfo, String> {
    let dir = parent.join(folder_name(name));
    if dir.exists() && std::fs::read_dir(&dir).map(|mut d| d.next().is_some()).unwrap_or(true) {
        return Err(format!("the folder {} already exists and is not empty; choose another name or folder", dir.display()));
    }
    std::fs::create_dir_all(dir.join("scripts")).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut scene = EditScene::new_lit(template, &dir);
    scene.save_as(dir.join("main.rscn"))?;
    let info = ProjectInfo { name: name.trim().to_string(), dir: dir.clone(), main_scene: "main.rscn".into(), window: (1280, 720), migrated: Vec::new(), palette: Default::default(), input: default_input(), renderer: "auto".into(), user_dir: String::new(), vsync: true, locale: String::new(), esc_quits: false, light_shadows: false };
    info.save()?;
    Ok(info)
}

/// Make an existing folder a project (for Import of a folder without
/// project.rail): uses its first scene, or creates one.
pub fn adopt(dir: &Path) -> Result<ProjectInfo, String> {
    if is_project(dir) {
        return ProjectInfo::load(dir);
    }
    let migrated = crate::migrate::migrate(dir)?;
    let main = match crate::files::scenes(dir).into_iter().next() {
        Some(s) => s,
        None => {
            let mut scene = EditScene::new(SceneTemplate::ThreeD, dir);
            scene.save_as(dir.join("main.rscn"))?;
            "main.rscn".into()
        }
    };
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Project".into());
    let info = ProjectInfo { name, dir: dir.to_path_buf(), main_scene: main, window: (1280, 720), migrated, palette: Default::default(), input: default_input(), renderer: "auto".into(), user_dir: String::new(), vsync: true, locale: String::new(), esc_quits: false, light_shadows: false };
    info.save()?;
    Ok(info)
}

/// Recently opened projects (most recent first), stored as one path per line.
pub fn recent_from_text(text: &str) -> Vec<PathBuf> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).map(PathBuf::from).collect()
}

pub fn recent_to_text(list: &[PathBuf]) -> String {
    list.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n")
}

/// Put `dir` first in the list (at most 20 entries, no duplicates).
pub fn touch_recent(list: &mut Vec<PathBuf>, dir: &Path) {
    list.retain(|p| p != dir);
    list.insert(0, dir.to_path_buf());
    list.truncate(20);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_load_and_reopen() {
        let parent = std::env::temp_dir().join(format!("rail-proj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let p = create(&parent, "My Game!", SceneTemplate::ThreeD).unwrap();
        assert_eq!(p.dir, parent.join("My Game_"));
        assert!(p.main_scene_path().is_file() && p.dir.join("scripts").is_dir());
        let again = ProjectInfo::load(&p.dir).unwrap();
        assert_eq!(again.name, "My Game!");
        assert_eq!(again.main_scene, "main.rscn");
        let mut with_palette = again.clone();
        with_palette.palette.add("Brand", crate::color::Rgba::rgb(1.0, 0.5, 0.0));
        with_palette.save().unwrap();
        assert_eq!(ProjectInfo::load(&with_palette.dir).unwrap().palette, with_palette.palette, "palette is saved in project.rail");
        assert!(with_palette.input.iter().any(|(a, k)| a == "jump" && k == &["Space"]));
        assert_eq!(ProjectInfo::load(&with_palette.dir).unwrap().input, with_palette.input, "input map is saved");
        assert!(create(&parent, "My Game!", SceneTemplate::TwoD).is_err(), "no overwriting");
        let s = EditScene::open(p.main_scene_path(), &p.dir).unwrap();
        assert_eq!(s.name, "Main");

        // The runtime reads the same project file.
        let src = std::fs::read_to_string(p.dir.join(PROJECT_FILE)).unwrap();
        assert!(src.contains("main_scene") && src.contains("window"), "{src}");

        // 2D template.
        let q = create(&parent, "Flat", SceneTemplate::TwoD).unwrap();
        let mut s2 = EditScene::open(q.main_scene_path(), &q.dir).unwrap();
        assert_eq!(s2.type_name(s2.root), "Node2D");

        // Settings round trip keeps unknown fields.
        std::fs::write(q.dir.join(PROJECT_FILE), "Project(name: \"Flat\", main_scene: \"main.rscn\", clear_color: 255)").unwrap();
        let mut info = ProjectInfo::load(&q.dir).unwrap();
        info.name = "Flat World".into();
        info.save().unwrap();
        let src = std::fs::read_to_string(q.dir.join(PROJECT_FILE)).unwrap();
        assert!(src.contains("clear_color") && src.contains("Flat World"), "{src}");

        // Renderer: auto by default, saved, and read by the runtime too.
        assert_eq!(info.renderer, "auto");
        info.renderer = "gpu".into();
        info.save().unwrap();
        assert_eq!(ProjectInfo::load(&q.dir).unwrap().renderer, "gpu");
        let src = std::fs::read_to_string(q.dir.join(PROJECT_FILE)).unwrap();
        assert!(src.contains("renderer") && src.contains("\"gpu\""), "{src}");
        // Save folder: the name by default, user_dir when set (written only then).
        assert!(info.user_dir.is_empty());
        if let Some(f) = info.user_folder() {
            assert!(f.ends_with("Flat World"), "{}", f.display());
        }
        info.user_dir = " Flat Saves ".into();
        info.save().unwrap();
        let back = ProjectInfo::load(&q.dir).unwrap();
        assert_eq!(back.user_dir, "Flat Saves");
        if let Some(f) = back.user_folder() {
            assert!(f.ends_with("Flat Saves"), "{}", f.display());
        }
        info.user_dir.clear();
        info.save().unwrap();
        assert!(!std::fs::read_to_string(q.dir.join(PROJECT_FILE)).unwrap().contains("user_dir"));
        // VSync: on unless turned off (and then written).
        assert!(info.vsync);
        info.vsync = false;
        info.save().unwrap();
        assert!(!ProjectInfo::load(&q.dir).unwrap().vsync);
        info.vsync = true;
        info.save().unwrap();
        assert!(!std::fs::read_to_string(q.dir.join(PROJECT_FILE)).unwrap().contains("vsync"));
        assert_eq!(renderer_value("CPU"), "software");
        assert_eq!(renderer_value("vulkan"), "auto");
    }

    #[test]
    fn adopt_and_recent() {
        let d = std::env::temp_dir().join(format!("rail-adopt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("levels")).unwrap();
        std::fs::write(d.join("levels/a.rscn"), "Scene(name: \"A\", nodes: [(name: \"A\", kind: Node3D)])").unwrap();
        let p = adopt(&d).unwrap();
        assert_eq!(p.main_scene, "levels/a.rscn");
        assert!(is_project(&d));
        let mut list = recent_from_text("/a\n\n/b\n");
        touch_recent(&mut list, Path::new("/b"));
        assert_eq!(recent_to_text(&list), "/b\n/a");
    }
}

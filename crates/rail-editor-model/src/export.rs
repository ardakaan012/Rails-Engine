//! Export Project: turn a project into a game that runs without the editor.
//!
//! The game is the engine's game runner (`rail-run`) plus the project's
//! files. Two ways to ship it:
//!
//! - **Single file**: the project's files are packed and appended to the
//!   runner, giving one executable (`MyGame.exe`). At start it unpacks them
//!   once into a cache folder and runs from there.
//! - **Folder**: the runner next to a copy of the project's files; a `.zip`
//!   of the folder is written too.
//!
//! Presets (platform, way, output folder, file name) are saved in the
//! project as `export_presets.rail`. The game's name (window title) and
//! icon are project settings (`project.rail`: `name`, `icon`).

use rail_assets::{parse_ron, to_ron, Value};
use std::path::{Path, PathBuf};

pub const PRESETS_FILE: &str = "export_presets.rail";
/// Default output folder inside the project (never packed into the game).
pub const EXPORT_DIR: &str = "export";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
}

impl Platform {
    pub const ALL: [Platform; 2] = [Platform::Windows, Platform::Linux];

    pub fn label(self) -> &'static str {
        match self {
            Platform::Windows => "Windows",
            Platform::Linux => "Linux",
        }
    }

    /// File name ending of programs on this platform.
    pub fn exe_suffix(self) -> &'static str {
        match self {
            Platform::Windows => ".exe",
            Platform::Linux => "",
        }
    }

    /// The platform the editor runs on.
    pub fn host() -> Platform {
        if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// One executable with the game data inside.
    SingleFile,
    /// The runner and the project files in a folder (+ a .zip of it).
    Folder,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub platform: Platform,
    pub layout: Layout,
    /// Output folder: relative to the project, or absolute.
    pub output: String,
    /// Program file name without ending ("MyGame" → MyGame.exe).
    pub file_name: String,
    /// Game runner to use; empty = find it next to the editor.
    pub runner: String,
}

impl Preset {
    pub fn new(platform: Platform, game: &str) -> Preset {
        Preset {
            name: platform.label().to_string(),
            platform,
            layout: Layout::SingleFile,
            output: format!("{EXPORT_DIR}/{}", platform.label().to_lowercase()),
            file_name: crate::project::folder_name(game).replace(' ', "_"),
            runner: String::new(),
        }
    }

    pub fn output_dir(&self, project: &Path) -> PathBuf {
        let p = PathBuf::from(&self.output);
        if p.is_absolute() {
            p
        } else {
            project.join(p)
        }
    }

    fn to_value(&self) -> Value {
        Value::st(
            "Preset",
            vec![
                ("name", Value::str(&self.name)),
                ("platform", Value::ident(self.platform.label())),
                ("layout", Value::ident(if self.layout == Layout::SingleFile { "SingleFile" } else { "Folder" })),
                ("output", Value::str(&self.output)),
                ("file_name", Value::str(&self.file_name)),
                ("runner", Value::str(&self.runner)),
            ],
        )
    }

    fn from_value(v: &Value, game: &str) -> Preset {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        let platform = match v.get("platform").and_then(|x| x.as_ident()) {
            Some("Linux") => Platform::Linux,
            _ => Platform::Windows,
        };
        let d = Preset::new(platform, game);
        Preset {
            name: s("name").unwrap_or(d.name),
            platform,
            layout: if v.get("layout").and_then(|x| x.as_ident()) == Some("Folder") { Layout::Folder } else { Layout::SingleFile },
            output: s("output").unwrap_or(d.output),
            file_name: s("file_name").filter(|f| !f.trim().is_empty()).unwrap_or(d.file_name),
            runner: s("runner").unwrap_or_default(),
        }
    }
}

/// The project's presets (a Windows and a Linux one when there is no file yet).
pub fn load_presets(project: &Path, game: &str) -> Vec<Preset> {
    let from_file = std::fs::read_to_string(project.join(PRESETS_FILE)).ok().and_then(|s| parse_ron(&s).ok()).and_then(|v| match v.get("presets") {
        Some(Value::List(items)) => Some(items.iter().map(|p| Preset::from_value(p, game)).collect::<Vec<_>>()),
        _ => None,
    });
    match from_file {
        Some(list) if !list.is_empty() => list,
        _ => Platform::ALL.iter().map(|p| Preset::new(*p, game)).collect(),
    }
}

pub fn save_presets(project: &Path, presets: &[Preset]) -> Result<(), String> {
    let v = Value::st("ExportPresets", vec![("presets", Value::List(presets.iter().map(Preset::to_value).collect()))]);
    let path = project.join(PRESETS_FILE);
    std::fs::write(&path, to_ron(&v)).map_err(|e| format!("{}: {e}", path.display()))
}

/// Read one field of `project.rail` as text (e.g. "icon").
pub fn project_field(project: &Path, key: &str) -> Option<String> {
    let v = parse_ron(&std::fs::read_to_string(project.join(crate::project::PROJECT_FILE)).ok()?).ok()?;
    v.get(key).and_then(|x| x.as_str()).map(str::to_string)
}

/// Set one text field of `project.rail`, keeping everything else.
pub fn set_project_field(project: &Path, key: &str, value: &str) -> Result<(), String> {
    let path = project.join(crate::project::PROJECT_FILE);
    let src = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut fields = match parse_ron(&src).map_err(|e| format!("{}: {e}", path.display()))? {
        Value::Struct(_, f) => f,
        _ => return Err(format!("{}: expected Project(..)", path.display())),
    };
    match fields.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = Value::str(value),
        None => fields.push((key.to_string(), Value::str(value))),
    }
    std::fs::write(&path, to_ron(&Value::Struct(Some("Project".into()), fields))).map_err(|e| format!("{}: {e}", path.display()))
}

/// Files that go into the game: everything in the project except hidden
/// folders (autosave, backups), build and export output, the presets, and
/// the Rust code (`native/`: it is the game's program, not its data).
pub fn game_files(project: &Path, extra_skip: Option<&Path>) -> Vec<(String, PathBuf)> {
    fn walk(root: &Path, dir: &Path, skip: Option<&Path>, out: &mut Vec<(String, PathBuf)>, depth: usize) {
        if depth > 12 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with('.') || (depth == 0 && matches!(name.as_str(), "target" | "dist" | EXPORT_DIR | PRESETS_FILE | crate::native::NATIVE_DIR)) {
                continue;
            }
            if skip.is_some_and(|s| p.starts_with(s)) {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, skip, out, depth + 1);
            } else if p.is_file() {
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
                out.push((rel, p));
            }
        }
    }
    let mut out = Vec::new();
    walk(project, project, extra_skip, &mut out, 0);
    out
}

/// Where to look for the game runner of a platform, best first: a release
/// build next to the editor's debug build, then the runner next to the editor.
pub fn runner_candidates(editor_exe_dir: &Path, platform: Platform) -> Vec<PathBuf> {
    let file = format!("rail-run{}", platform.exe_suffix());
    let mut out = Vec::new();
    if platform == Platform::host() {
        if let Some(target) = editor_exe_dir.parent() {
            out.push(target.join("release").join(&file));
        }
        out.push(editor_exe_dir.join(&file));
    } else {
        // A runner built for the other system (cross-compiled).
        let triple = match platform {
            Platform::Windows => "x86_64-pc-windows-gnu",
            Platform::Linux => "x86_64-unknown-linux-gnu",
        };
        if let Some(target) = editor_exe_dir.parent() {
            out.push(target.join(triple).join("release").join(&file));
        }
    }
    out
}

/// How to get a runner for `platform` when none is found.
pub fn runner_hint(platform: Platform) -> String {
    if platform == Platform::host() {
        "build it once with: cargo build --release -p rail-run".into()
    } else {
        let triple = if platform == Platform::Windows { "x86_64-pc-windows-gnu" } else { "x86_64-unknown-linux-gnu" };
        format!(
            "a {} game needs a runner built for {}: rustup target add {triple}, then cargo build --release -p rail-run --target {triple} (needs a linker for that system), or build rail-run on a {} PC and choose it as the Runner",
            platform.label(),
            platform.label(),
            platform.label()
        )
    }
}

/// What an export made.
#[derive(Clone, Debug, PartialEq)]
pub struct Exported {
    /// The game program.
    pub program: PathBuf,
    /// The .zip (Folder layout, and always for Linux so the program stays executable).
    pub zip: Option<PathBuf>,
    pub files: usize,
    pub bytes: u64,
    /// Things that did not stop the export but are worth telling (e.g. the
    /// icon could not be put into the program).
    pub warnings: Vec<String>,
}

/// The runner with the project's icon (`project.rail` `icon`) put into it,
/// for Windows programs. Returns the runner unchanged (and why) when the
/// project has no icon or it cannot be used.
pub fn with_project_icon(project: &Path, platform: Platform, exe: Vec<u8>) -> (Vec<u8>, Option<String>) {
    if platform != Platform::Windows {
        return (exe, None);
    }
    let Some(icon) = project_field(project, "icon").filter(|s| !s.is_empty()) else {
        return (exe, None);
    };
    let path = project.join(&icon);
    let img = match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|d| rail_assets::png::decode(&d)) {
        Ok(img) => img,
        Err(e) => return (exe, Some(format!("the icon {icon} could not be read ({e}); the program keeps the default icon"))),
    };
    match rail_assets::exe_icon::set_exe_icon(&exe, &img) {
        Ok(out) => (out, None),
        Err(e) => (exe, Some(format!("the icon could not be put into the program ({e})"))),
    }
}

/// Export `project` with `preset`, using the runner program at `runner`.
pub fn export(project: &Path, preset: &Preset, runner: &Path) -> Result<Exported, String> {
    let exe = std::fs::read(runner).map_err(|e| format!("cannot read the game runner {}: {e}", runner.display()))?;
    if rail_assets::pack::find_in_exe(&exe).is_some() {
        return Err(format!("{} is an exported game, not the game runner", runner.display()));
    }
    if !project.join(crate::project::PROJECT_FILE).is_file() {
        return Err(format!("{} has no {}", project.display(), crate::project::PROJECT_FILE));
    }
    let name = crate::project::folder_name(&preset.file_name).replace(' ', "_");
    let out = preset.output_dir(project);
    let files = game_files(project, Some(&out));
    let program_name = format!("{name}{}", preset.platform.exe_suffix());
    let mut zip_entries: Vec<(String, Vec<u8>, bool)> = Vec::new();
    let mut warnings = Vec::new();
    let (exe, icon_note) = with_project_icon(project, preset.platform, exe);
    warnings.extend(icon_note);
    let program = match preset.layout {
        Layout::SingleFile => {
            let mut data = Vec::with_capacity(files.len());
            for (rel, p) in &files {
                data.push((rel.clone(), std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?));
            }
            let pack = rail_assets::pack::write(&data);
            std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            let program = out.join(&program_name);
            let game = rail_assets::pack::append_to_exe(&exe, &pack);
            std::fs::write(&program, &game).map_err(|e| format!("{}: {e}", program.display()))?;
            if preset.platform == Platform::Linux {
                zip_entries.push((program_name.clone(), game, true));
            }
            program
        }
        Layout::Folder => {
            let dir = out.join(&name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let program = dir.join(&program_name);
            std::fs::write(&program, &exe).map_err(|e| format!("{}: {e}", program.display()))?;
            zip_entries.push((format!("{name}/{program_name}"), exe.clone(), preset.platform == Platform::Linux));
            for (rel, p) in &files {
                let dst = dir.join(rel);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                let data = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
                std::fs::write(&dst, &data).map_err(|e| format!("{}: {e}", dst.display()))?;
                zip_entries.push((format!("{name}/{rel}"), data, false));
            }
            program
        }
    };
    set_exec_bit(&program, preset.platform);
    let zip = if zip_entries.is_empty() {
        None
    } else {
        let mut z = rail_assets::zip::ZipWriter::default();
        for (n, d, x) in &zip_entries {
            z.add(n, d, *x);
        }
        let path = out.join(format!("{name}-{}.zip", preset.platform.label().to_lowercase()));
        std::fs::write(&path, z.finish()).map_err(|e| format!("{}: {e}", path.display()))?;
        Some(path)
    };
    let bytes = std::fs::metadata(&program).map(|m| m.len()).unwrap_or(0);
    Ok(Exported { program, zip, files: files.len(), bytes, warnings })
}

#[cfg(unix)]
fn set_exec_bit(p: &Path, platform: Platform) {
    use std::os::unix::fs::PermissionsExt;
    if platform == Platform::Linux {
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(not(unix))]
fn set_exec_bit(_p: &Path, _platform: Platform) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rail-export-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let info = crate::project::create(&dir, "My Game", crate::SceneTemplate::ThreeD).unwrap();
        std::fs::create_dir_all(info.dir.join(".rail_autosave")).unwrap();
        std::fs::write(info.dir.join(".rail_autosave/x.rscn"), "old").unwrap();
        std::fs::write(info.dir.join("scripts/a.rail"), "func ready():\n    pass\n").unwrap();
        info.dir
    }

    #[test]
    fn presets_and_project_fields_round_trip() {
        let dir = project("presets");
        let list = load_presets(&dir, "My Game");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].file_name, "My_Game");
        let mut list = list;
        list[1].layout = Layout::Folder;
        list[1].output = "/tmp/out".into();
        save_presets(&dir, &list).unwrap();
        assert_eq!(load_presets(&dir, "My Game"), list);
        set_project_field(&dir, "icon", "icon.png").unwrap();
        assert_eq!(project_field(&dir, "icon").as_deref(), Some("icon.png"));
        assert_eq!(crate::project::ProjectInfo::load(&dir).unwrap().name, "My Game", "other fields kept");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn single_file_and_folder_exports() {
        let dir = project("game");
        // Rust code (native/) is the program, not game data: not packed.
        std::fs::create_dir_all(dir.join("native/src")).unwrap();
        std::fs::write(dir.join("native/Cargo.toml"), "[package]\nname = \"g\"").unwrap();
        std::fs::write(dir.join("native/src/main.rs"), "fn main() {}").unwrap();
        // A sound with import settings: both go into the game.
        std::fs::create_dir_all(dir.join("sfx")).unwrap();
        std::fs::write(dir.join("sfx/shot.wav"), b"RIFF").unwrap();
        let shot = rail_audio::SoundImport { gain_db: -3.0, mono: true, ..rail_audio::SoundImport::DEFAULT };
        rail_scene::library::write_sound_import(&dir.join(rail_scene::library::sound_import_path("sfx/shot.wav")), &shot).unwrap();
        let runner = dir.parent().unwrap().join("fake-runner");
        std::fs::write(&runner, b"MZ runner program").unwrap();
        let mut p = Preset::new(Platform::Linux, "My Game");
        let e = export(&dir, &p, &runner).unwrap();
        assert_eq!(e.program, dir.join("export/linux/My_Game"));
        let game = std::fs::read(&e.program).unwrap();
        assert!(game.starts_with(b"MZ runner program"));
        let files = rail_assets::pack::read(rail_assets::pack::find_in_exe(&game).unwrap()).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
        assert!(names.contains(&"project.rail") && names.contains(&"main.rscn") && names.contains(&"scripts/a.rail"), "{names:?}");
        assert!(!names.iter().any(|n| n.starts_with('.') || n.starts_with("export") || n.starts_with("native")), "{names:?}");
        let settings = files.iter().find(|f| f.0 == "sfx/shot.wav.import").map(|f| String::from_utf8_lossy(&f.1).into_owned());
        assert!(names.contains(&"sfx/shot.wav") && settings.as_deref().is_some_and(|s| rail_scene::library::parse_sound_import(s).is_ok_and(|i| i.mono && i.gain_db == -3.0)), "{names:?} {settings:?}");
        assert!(e.zip.is_some(), "Linux games also come as a zip (keeps the program executable)");
        // Exporting again does not pack the first export.
        let again = export(&dir, &p, &runner).unwrap();
        assert_eq!(again.files, e.files);
        // A finished game cannot be used as the runner.
        assert!(export(&dir, &p, &e.program).unwrap_err().contains("not the game runner"));

        p.layout = Layout::Folder;
        p.platform = Platform::Windows;
        p.output = "export/win".into();
        let e = export(&dir, &p, &runner).unwrap();
        assert_eq!(e.program, dir.join("export/win/My_Game/My_Game.exe"));
        assert_eq!(std::fs::read(&e.program).unwrap(), b"MZ runner program");
        assert!(dir.join("export/win/My_Game/scripts/a.rail").is_file());
        assert!(dir.join("export/win/My_Game/sfx/shot.wav.import").is_file(), "the folder layout keeps the settings too");
        assert!(e.zip.as_ref().is_some_and(|z| z.is_file()));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn runner_search_and_hints() {
        let c = runner_candidates(Path::new("/x/target/debug"), Platform::host());
        assert_eq!(c[0], PathBuf::from(format!("/x/target/release/rail-run{}", Platform::host().exe_suffix())));
        let other = if Platform::host() == Platform::Windows { Platform::Linux } else { Platform::Windows };
        assert!(runner_candidates(Path::new("/x/target/debug"), other)[0].to_string_lossy().contains("release"));
        assert!(runner_hint(other).contains("--target"));
    }

    #[test]
    fn windows_programs_get_the_project_icon() {
        let dir = project("icon");
        let px = vec![0xff20_80c0u32; 32 * 32];
        std::fs::write(dir.join("icon.png"), rail_assets::png::encode_rgba(&px, 32, 32)).unwrap();
        set_project_field(&dir, "icon", "icon.png").unwrap();
        let runner = dir.parent().unwrap().join(format!("pe-runner-{}.exe", std::process::id()));
        std::fs::write(&runner, rail_assets::exe_icon::minimal_program()).unwrap();
        let mut p = Preset::new(Platform::Windows, "My Game");
        p.layout = Layout::SingleFile;
        let e = export(&dir, &p, &runner).unwrap();
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
        let game = std::fs::read(&e.program).unwrap();
        assert_eq!(rail_assets::exe_icon::exe_icons(&game).unwrap().len(), rail_assets::exe_icon::ICON_SIZES.len());
        assert!(rail_assets::pack::find_in_exe(&game).is_some(), "the pack still follows the program");
        // A runner that is not a real program keeps working, with a note.
        std::fs::write(&runner, b"MZ runner program").unwrap();
        let e = export(&dir, &p, &runner).unwrap();
        assert_eq!(e.warnings.len(), 1);
        let _ = std::fs::remove_file(&runner);
    }

}

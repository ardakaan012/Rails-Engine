//! The editor window: state, keyboard shortcuts and the dock layout.
//!
//! Layout follows Godot: menus, workspace tabs and Play/Pause/Stop on top;
//! Scene and FileSystem docks on the left; the viewport in the middle; the
//! Inspector on the right; Output / Debugger / Profiler at the bottom.

use crate::scene_dock::{AddDialog, TreeAction};
use crate::settings::EditorSettings;
use crate::{inspector, panels, scene_dock, theme};
use eframe::egui;
use rail_math::{Quat, Vec3};
use rail_scene::NodeId;
use rail_editor_model::{EditScene, NewNode, Primitive, SceneTemplate};
use crate::dialogs::{Dialog, Then};
use std::collections::HashSet;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Workspace {
    TwoD,
    ThreeD,
    Script,
    Game,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomTab {
    Output,
    Debugger,
    Profiler,
    History,
    Animation,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Select,
    Move,
    Rotate,
    Scale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    Stopped,
    Playing,
    Paused,
}

pub struct EditorApp {
    pub settings: EditorSettings,
    applied: Option<EditorSettings>,
    pub workspace: Workspace,
    pub bottom_tab: BottomTab,
    pub tool: Tool,
    pub snap: bool,
    pub play: PlayState,
    pub output: Vec<String>,
    pub node_filter: String,
    pub file_filter: String,
    pub settings_open: bool,
    pub about_open: bool,
    pub help_open: bool,
    pub show_fps: bool,
    /// Debug > Visible Collision Shapes.
    pub show_collisions: bool,
    /// Width of the workspace tabs last frame, used to center them.
    pub tabs_width: f32,
    /// The scene being edited.
    pub scene: EditScene,
    /// Tree rows whose children are hidden.
    pub collapsed: HashSet<NodeId>,
    /// Node being renamed in the tree, with the text typed so far.
    pub renaming: Option<(NodeId, String)>,
    pub rename_focused: bool,
    pub add_dialog: Option<AddDialog>,
    /// Name typed into the Inspector's name field (while it has focus).
    pub inspector_name: Option<(NodeId, String)>,
    /// Rotation being edited in degrees (keeps the typed angles stable).
    pub rotation_edit: Option<(NodeId, Quat, Vec3)>,
    /// The 3D viewport (camera, rendered image).
    pub view3d: crate::view3d::View3D,
    /// The 2D canvas (pan, zoom, dragging).
    pub view2d: crate::view2d::View2D,
    pub drag_key_2d: u64,
    /// Inspector state (tabs, filter, pin, color picker, clipboard).
    pub insp: crate::inspector::InspectorState,
    /// Script editor tools (find, replace, go to line, suggestions).
    pub code_tools: crate::script_editor::EditorTools,
    /// Command palette, quick open, docs, profiler data, autosave.
    pub tools: crate::tools::ToolsState,
    /// Nodes locked in the Scene panel: they cannot be picked in the viewports.
    pub locked: HashSet<NodeId>,
    /// Output panel: text filter and which kinds of lines to show.
    pub output_filter: String,
    pub output_show: [bool; 3],
    title: String,
    /// Project files for the FileSystem panel.
    pub files: Vec<rail_editor_model::files::FileEntry>,
    pub files_dirty: bool,
    pub fs_collapsed: HashSet<String>,
    pub fs_selected: Option<String>,
    pub thumbnails: crate::filesystem::Thumbnails,
    /// Open dialog (Save As, Open Scene, Unsaved Changes, Attach Script).
    pub dialog: Option<crate::dialogs::Dialog>,
    /// The Material editor window, when open.
    pub material_editor: Option<crate::material_editor::MaterialEditor>,
    pub theme_editor: Option<crate::theme_editor::ThemeEditor>,
    /// The Animation tab (timeline).
    pub timeline: crate::timeline::TimelineState,
    /// The Animation tab when an AnimationTree is selected.
    pub graph_editor: crate::graph_editor::GraphEditorState,
    /// Scripts open in the Script workspace.
    pub scripts: Vec<crate::script_editor::OpenScript>,
    pub current_script: usize,
    /// The running game, if any: in its own window ...
    pub game: Option<crate::play::GameProcess>,
    /// ... or inside the Game tab.
    pub embedded: Option<crate::game_view::EmbeddedGame>,
    /// The Audio tab's buses and sound previews.
    pub audio: crate::audio_tab::AudioState,
    /// Play runs the game inside the Game tab (else in its own window).
    pub play_in_tab: bool,
    /// Errors from scripts and the game (Debugger tab).
    pub errors: Vec<String>,
    /// Breakpoints and the script debugger's state.
    pub dbg: crate::debugger::DebugUi,
    /// Set once the user agreed to close the window.
    allow_close: bool,
    quit_ctx_pending: bool,
    /// Shown instead of the editor until a project is opened.
    pub pm: Option<crate::project_manager::ProjectManager>,
    /// The open project.
    pub project: Option<rail_editor_model::project::ProjectInfo>,
    pub recent: Vec<std::path::PathBuf>,
}

impl EditorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, scene_file: Option<String>) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        let settings = match cc.storage {
            Some(s) => EditorSettings::from_strings(s.get_string("ui_scale"), s.get_string("font_size"), s.get_string("theme")),
            None => EditorSettings::default(),
        };
        let mut app = EditorApp {
            settings,
            applied: None,
            workspace: Workspace::ThreeD,
            bottom_tab: BottomTab::Output,
            tool: Tool::Select,
            snap: false,
            play: PlayState::Stopped,
            output: Vec::new(),
            node_filter: String::new(),
            file_filter: String::new(),
            settings_open: false,
            about_open: false,
            help_open: false,
            show_fps: false,
            show_collisions: false,
            tabs_width: 300.0,
            scene: EditScene::new(SceneTemplate::ThreeD, std::env::current_dir().unwrap_or_default()),
            collapsed: HashSet::new(),
            renaming: None,
            rename_focused: false,
            add_dialog: None,
            inspector_name: None,
            rotation_edit: None,
            insp: Default::default(),
            code_tools: Default::default(),
            tools: Default::default(),
            locked: HashSet::new(),
            output_filter: String::new(),
            output_show: [true, true, true],
            view3d: Default::default(),
            view2d: Default::default(),
            drag_key_2d: 0,
            title: String::new(),
            files: Vec::new(),
            files_dirty: true,
            fs_collapsed: HashSet::new(),
            fs_selected: None,
            thumbnails: Default::default(),
            material_editor: None,
            theme_editor: None,
            timeline: Default::default(),
            graph_editor: Default::default(),
            dialog: None,
            scripts: Vec::new(),
            current_script: 0,
            game: None,
            embedded: None,
            audio: Default::default(),
            play_in_tab: true,
            errors: Vec::new(),
            dbg: Default::default(),
            allow_close: false,
            quit_ctx_pending: false,
            pm: None,
            project: None,
            recent: Vec::new(),
        };
        app.insp.recent = cc.storage.and_then(|s| s.get_string("recent_colors")).map(|t| rail_editor_model::color::RecentColors::from_text(&t)).unwrap_or_default();
        app.recent = cc.storage.and_then(|s| s.get_string("recent_projects")).map(|t| rail_editor_model::project::recent_from_text(&t)).unwrap_or_default();
        app.log("Rail Editor started.");
        if scene_file.is_none() {
            app.pm = Some(crate::project_manager::ProjectManager::new(app.recent.clone()));
        }
        if let Some(f) = scene_file {
            let path = std::path::PathBuf::from(&f);
            let base = path.parent().map(|p| p.to_path_buf()).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
            match EditScene::open(&path, &base) {
                Ok(s) => {
                    app.scene = s;
                    app.log(format!("Opened {f}."));
                }
                Err(e) => app.log(format!("Could not open {f}: {e}")),
            }
        }
        app
    }

    pub fn log(&mut self, line: impl Into<String>) {
        self.output.push(line.into());
    }

    /// Open a project: its main scene, its files, its folder as the base.
    pub fn open_project(&mut self, info: rail_editor_model::project::ProjectInfo) {
        self.stop_game_quietly();
        self.play = PlayState::Stopped;
        let scene_path = info.main_scene_path();
        let scene = if scene_path.is_file() {
            EditScene::open(&scene_path, &info.dir)
        } else {
            let mut s = EditScene::new(SceneTemplate::ThreeD, &info.dir);
            s.save_as(&scene_path).map(|_| s)
        };
        match scene {
            Ok(s) => {
                self.scene = s;
                self.scripts.clear();
                self.collapsed.clear();
                self.fs_collapsed.clear();
                self.files_dirty = true;
                self.output.clear();
                self.errors.clear();
                self.view3d = Default::default();
                self.view2d = Default::default();
                let is_2d = self.scene.kind_of(self.scene.root).is_some_and(|k| rail_editor_model::nodes::is_2d(&k));
                self.workspace = if is_2d { Workspace::TwoD } else { Workspace::ThreeD };
                rail_editor_model::project::touch_recent(&mut self.recent, &info.dir);
                crate::tools::check_recovery(self);
                self.log(format!("Opened project “{}”. Main scene: {}.", info.name, info.main_scene));
                if !info.migrated.is_empty() {
                    self.log(format!("Converted this project to the Rail file names ({} files; originals kept in {}):", info.migrated.len(), rail_editor_model::migrate::BACKUP_DIR));
                    for line in &info.migrated {
                        self.log(format!("  {line}"));
                    }
                }
                // A fresh project (only its root node): show the guide once.
                if self.scene.node_count() <= 1 {
                    self.help_open = true;
                }
                self.project = Some(info);
                self.pm = None;
            }
            Err(e) => {
                if let Some(pm) = &mut self.pm {
                    pm.error = Some(format!("Could not open the project: {e}"));
                }
            }
        }
    }

    /// Ask for something that would lose unsaved changes: asks first.
    pub fn request(&mut self, then: Then) {
        if self.scene.dirty || self.scripts.iter().any(|s| s.dirty()) {
            self.dialog = Some(Dialog::Unsaved { then });
        } else {
            self.run_then(then);
        }
    }

    /// Carry out an action once saving / the user's choice is done.
    pub fn run_then(&mut self, then: Then) {
        match then {
            Then::Nothing => {}
            Then::Play => self.play(),
            Then::NewScene(t) => self.new_scene(t),
            Then::OpenScene(p) => self.open_scene(&p),
            Then::ProjectList => {
                self.stop_game_quietly();
                self.play = PlayState::Stopped;
                self.scene.dirty = false;
                self.pm = Some(crate::project_manager::ProjectManager::new(self.recent.clone()));
            }
            Then::Quit => {
                self.allow_close = true;
                self.stop_game_quietly();
                self.quit_ctx_pending = true;
            }
        }
    }

    pub fn open_scene(&mut self, path: &Path) {
        match EditScene::open(path, &self.scene.base) {
            Ok(s) => {
                self.scene = s;
                self.collapsed.clear();
                self.renaming = None;
                self.rotation_edit = None;
                let rel = self.scene.rel_path().unwrap_or_default();
                self.log(format!("Opened {rel}."));
                crate::tools::check_recovery(self);
                self.workspace = if self.scene.kind_of(self.scene.root).is_some_and(|k| rail_editor_model::nodes::is_2d(&k)) { Workspace::TwoD } else { Workspace::ThreeD };
            }
            Err(e) => self.log(format!("Could not open the scene: {e}")),
        }
    }

    /// Ctrl+S: the script in front (Script workspace) or the scene.
    pub fn save(&mut self) {
        if self.workspace == Workspace::Script && !self.scripts.is_empty() {
            self.save_current_script();
            return;
        }
        if self.scene.path.is_none() {
            self.dialog = Some(Dialog::save_as(self, Then::Nothing));
            return;
        }
        match self.scene.save() {
            Ok(p) => {
                let rel = self.scene.rel_path().unwrap_or_else(|| p.display().to_string());
                self.log(format!("Saved {rel}."));
                self.files_dirty = true;
            }
            Err(e) => self.log(format!("Could not save: {e}")),
        }
    }

    pub fn refresh_files(&mut self) {
        self.files = rail_editor_model::files::list_project(&self.scene.base, 5000);
        self.files_dirty = false;
        self.thumbnails.clear();
        // Folders start closed, except the top level.
        if self.fs_collapsed.is_empty() {
            for e in &self.files {
                if e.is_dir() && e.depth >= 1 {
                    self.fs_collapsed.insert(e.rel.clone());
                }
            }
        }
    }

    /// Add a model file (`.glb`, `.gltf`, `.obj`) under `parent` at `pos`
    /// (parent space); an animated glTF also gets an Animator. Logs the result.
    pub fn add_model_file(&mut self, rel: &str, parent: NodeId, pos: Vec3) {
        // A glTF's textures and materials become files first (once; kept
        // after that), so each part of the model is drawn with its own.
        match self.scene.import_model_files(rel, &mut decode_image) {
            Ok(r) => {
                if !r.written.is_empty() {
                    self.files_dirty = true;
                    self.log(format!("Imported the textures and materials of {rel} into {}/ ({} files). Edit the .rmat files in the Material editor.", r.folder, r.written.len()));
                }
                for w in r.warnings {
                    self.log(format!("WARNING: {w}"));
                }
            }
            Err(e) => self.log(format!("WARNING: the materials of {rel} could not be imported: {e}")),
        }
        match self.scene.add_model(parent, rel, pos) {
            Ok(id) => {
                let name = self.scene.name_of(id).to_string();
                let animator = self.scene.children(id).into_iter().find(|c| matches!(self.scene.kind_of(*c), Some(rail_scene::NodeKind::Animator { .. })));
                let msg = match animator {
                    Some(a) => {
                        let clips = self.scene.clip_names_of(a).join(", ");
                        let auto = match self.scene.kind_of(a) {
                            Some(rail_scene::NodeKind::Animator { autoplay, .. }) if !autoplay.as_str().is_empty() => format!(" “{}” plays on start.", autoplay.as_str()),
                            _ => " Pick one to play on start in the Animator's Inspector.".to_string(),
                        };
                        format!("Added the model “{name}” ({rel}) with an Animator for its animations: {clips}.{auto}")
                    }
                    None => format!("Added the model “{name}” ({rel})."),
                };
                self.log(msg);
                self.collapsed.remove(&parent);
            }
            Err(e) => self.log(format!("Could not add {rel}: {e}")),
        }
    }

    /// Add the scene file `rel` under `parent` as an instance (linked to
    /// its file). Logs the result.
    pub fn add_scene_instance(&mut self, rel: &str, parent: NodeId, pos: Vec3) {
        self.scene.label_next(format!("Instance {rel}"));
        match self.scene.add_instance(parent, rel, pos) {
            Ok(id) => {
                let name = self.scene.name_of(id).to_string();
                self.log(format!("Added “{name}”, an instance of {rel}. Its nodes show in gray: change them in {rel} (Inspector > Open), and every instance follows."));
                self.collapsed.insert(id);
                self.collapsed.remove(&parent);
            }
            Err(e) => self.log(format!("Could not add {rel}: {e}")),
        }
    }

    /// Scene > Instance Scene: pick a scene file to add under the selected
    /// node (the root if none, or if it is part of an instance).
    pub fn open_instance_dialog(&mut self) {
        let parent = self.scene.selected.filter(|s| self.scene.contains(*s) && !self.scene.frozen(*s)).unwrap_or(self.scene.root);
        self.dialog = Some(Dialog::instance_scene(self, parent));
    }

    /// Save Branch as Scene; `true` when done.
    pub fn save_branch(&mut self, node: NodeId, rel: &str) -> bool {
        match self.scene.save_branch_as_scene(node, rel) {
            Ok(id) => {
                self.files_dirty = true;
                self.collapsed.insert(id);
                self.log(format!("Saved “{}” as {rel}; it is now an instance of that scene here.", self.scene.name_of(id)));
                true
            }
            Err(e) => {
                self.log(format!("Could not save the branch: {e}"));
                false
            }
        }
    }

    /// Make Local: the instance's nodes become this scene's own.
    pub fn make_local(&mut self, node: NodeId) {
        let path = self.scene.instance_of(node).map(|i| i.path.clone()).unwrap_or_default();
        match self.scene.make_local(node) {
            Ok(()) => self.log(format!("“{}” is no longer linked to {path}: its nodes are this scene's own now.", self.scene.name_of(node))),
            Err(e) => self.log(format!("Could not make it local: {e}")),
        }
    }

    /// Open the scene file an instance (or a node inside one) comes from.
    pub fn open_instance_source(&mut self, node: NodeId) {
        let root = self.scene.pick_target(node);
        let Some(path) = self.scene.instance_of(root).map(|i| i.path.clone()) else { return };
        let p = self.scene.base.join(&path);
        if !p.is_file() {
            self.log(format!("{path} is missing."));
            return;
        }
        self.request(Then::OpenScene(p));
    }

    /// Project > Open User Data Folder: where the game's saves go.
    pub fn open_user_folder(&mut self) {
        let Some(info) = self.project.clone() else { return };
        match info.user_folder() {
            Some(f) => {
                if let Err(e) = std::fs::create_dir_all(&f) {
                    self.log(format!("Could not make {}: {e}", f.display()));
                    return;
                }
                self.log(format!("The game's saves (user://) are in {}.", f.display()));
                crate::export_dialog::open_folder(&f);
            }
            None => self.log("No folder for application data was found on this computer (APPDATA or HOME is not set)."),
        }
    }

    /// Project > Add Rust Code: make `native/` with an example plugin.
    pub fn add_native(&mut self) {
        let Some(info) = self.project.clone() else { return };
        let engine = std::env::current_exe().ok().and_then(|e| e.parent().and_then(rail_editor_model::native::find_engine_root));
        let Some(engine) = engine else {
            self.log("Could not add Rust code: the engine's folder (with crates/rail-run) was not found above the editor's program.");
            return;
        };
        match rail_editor_model::native::create(&self.scene.base, &engine, &info.name) {
            Ok(files) => {
                self.files_dirty = true;
                self.log(format!("Added Rust code: {}. Its example plugin \"Spin\" turns a node: select one, Inspector > Script > Rust plugin. Play builds it with cargo.", files.join(", ")));
            }
            Err(e) => self.log(format!("Could not add Rust code: {e}")),
        }
    }

    /// FileSystem > Re-import Materials: make a glTF model's textures and
    /// materials again from the file (edits to them are lost).
    pub fn reimport_model(&mut self, rel: &str) {
        match self.scene.reimport_model_files(rel, &mut decode_image) {
            Ok(r) if r.materials.is_empty() => self.log(format!("{rel} has no materials to import.")),
            Ok(r) => {
                self.files_dirty = true;
                self.log(format!("Re-imported the textures and materials of {rel} into {}/ ({} files).", r.folder, r.written.len()));
                for w in r.warnings {
                    self.log(format!("WARNING: {w}"));
                }
            }
            Err(e) => self.log(format!("Could not re-import {rel}: {e}")),
        }
    }

    /// Double-click in FileSystem.
    pub fn open_file(&mut self, e: &rail_editor_model::files::FileEntry) {
        use rail_editor_model::files::FileKind;
        match e.kind {
            FileKind::Scene => {
                let p = e.abs(&self.scene.base);
                if self.scene.path.as_deref() == Some(p.as_path()) {
                    return;
                }
                self.request(Then::OpenScene(p));
            }
            FileKind::Script => self.open_script(&e.rel),
            FileKind::Material => crate::material_editor::open(self, &e.rel.clone()),
            FileKind::Theme => crate::theme_editor::open(self, &e.rel.clone()),
            FileKind::Sound => crate::audio_tab::toggle_preview(self, &e.rel.clone()),
            FileKind::Font if rail_editor_model::textures::is_font_source(&e.rel) => {
                let src = e.abs(&self.scene.base);
                let folder = e.rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
                let name = e.rel.rsplit('/').next().unwrap_or(&e.rel).to_string();
                crate::tools::import_font(self, &src, &folder, &name);
                self.refresh_files();
            }
            FileKind::Font => self.log(format!("{} is a UI font. Pick it as the font of a theme (.rtheme).", e.rel)),
            FileKind::Image => self.dialog = Some(crate::dialogs::Dialog::Texture(crate::texture_dialog::TextureState::new(self, &e.rel))),
            FileKind::Model => {
                // Under the selected node (the root if none), at its origin.
                let parent = self.scene.selected.filter(|s| self.scene.contains(*s)).unwrap_or(self.scene.root);
                self.add_model_file(&e.rel, parent, Vec3::ZERO);
            }
            _ => self.log(format!("{} can't be opened in the editor (yet).", e.rel)),
        }
    }

    /// Open a script (relative path) in the Script workspace.
    pub fn open_script(&mut self, rel: &str) {
        self.workspace = Workspace::Script;
        if let Some(i) = self.scripts.iter().position(|s| s.rel == rel) {
            self.current_script = i;
            return;
        }
        match std::fs::read_to_string(self.scene.base.join(rel)) {
            Ok(text) => {
                self.scripts.push(crate::script_editor::OpenScript::new(rel.to_string(), text));
                self.current_script = self.scripts.len() - 1;
            }
            Err(e) => self.log(format!("Could not open {rel}: {e}")),
        }
    }

    pub fn save_current_script(&mut self) {
        let Some(s) = self.scripts.get_mut(self.current_script) else { return };
        let path = self.scene.base.join(&s.rel);
        match std::fs::write(&path, &s.text) {
            Ok(()) => {
                s.saved = s.text.clone();
                let msg = match &s.error {
                    None => format!("Saved {}.", s.rel),
                    Some(e) => format!("Saved {} (it has an error on line {}: {}).", s.rel, e.line, e.message),
                };
                self.log(msg);
            }
            Err(e) => {
                let msg = format!("Could not save {}: {e}", s.rel);
                self.log(msg);
            }
        }
    }

    pub fn save_all_scripts(&mut self) {
        let keep = self.current_script;
        for i in 0..self.scripts.len() {
            if self.scripts[i].dirty() {
                self.current_script = i;
                self.save_current_script();
            }
        }
        self.current_script = keep;
    }

    pub fn new_scene(&mut self, t: SceneTemplate) {
        self.scene = EditScene::new_lit(t, self.scene.base.clone());
        self.collapsed.clear();
        self.renaming = None;
        self.workspace = match t {
            SceneTemplate::ThreeD => Workspace::ThreeD,
            SceneTemplate::TwoD => Workspace::TwoD,
        };
        self.log(match t {
            SceneTemplate::ThreeD => "New 3D scene.",
            SceneTemplate::TwoD => "New 2D scene.",
        });
    }

    /// Open "Add Child Node" for the selected node (or the scene root).
    pub fn open_add_dialog(&mut self) {
        if self.add_dialog.is_some() {
            return;
        }
        let parent = self.scene.selected.filter(|s| self.scene.contains(*s)).unwrap_or(self.scene.root);
        // 2D scenes suggest 2D nodes first.
        let is_2d = self.scene.kind_of(self.scene.root).is_some_and(|k| rail_editor_model::nodes::is_2d(&k));
        let choice = if is_2d { NewNode::Sprite2D } else { NewNode::MeshInstance3D(Primitive::Box) };
        self.add_dialog = Some(AddDialog { parent, search: String::new(), choice, focus_search: true, is_2d });
    }

    pub fn undo(&mut self) {
        if self.scene.undo() {
            self.rotation_edit = None;
            self.log("Undo.");
        }
    }

    pub fn redo(&mut self) {
        if self.scene.redo() {
            self.rotation_edit = None;
            self.log("Redo.");
        }
    }

    pub fn duplicate_selected(&mut self) {
        self.scene.label_next("Duplicate");
        if let Some(s) = self.scene.selected {
            if self.scene.frozen(s) {
                self.log(rail_editor_model::scene::FROZEN);
                return;
            }
            if let Some(c) = self.scene.duplicate(s) {
                let msg = format!("Duplicated as “{}”.", self.scene.name_of(c));
                self.log(msg);
            }
        }
    }

    pub fn delete_selected(&mut self) {
        self.scene.label_next("Delete");
        if let Some(s) = self.scene.selected {
            let name = self.scene.name_of(s).to_string();
            if self.scene.frozen(s) {
                self.log(rail_editor_model::scene::FROZEN);
                return;
            }
            if self.scene.delete(s) {
                self.log(format!("Deleted “{name}”. (Ctrl+Z brings it back.)"));
            }
        }
    }

    pub fn apply_tree_action(&mut self, a: TreeAction) {
        match a {
            TreeAction::Select(id) => self.scene.select_only(Some(id)),
            TreeAction::Toggle(id) => {
                if !self.collapsed.remove(&id) {
                    self.collapsed.insert(id);
                }
            }
            TreeAction::Reparent(id, parent) => {
                self.scene.label_next("Move in Tree");
                if self.scene.reparent(id, parent) {
                    let msg = format!("Moved “{}” under “{}”.", self.scene.name_of(id), self.scene.name_of(parent));
                    self.log(msg);
                    self.collapsed.remove(&parent);
                } else if self.scene.frozen(id) || self.scene.frozen(parent) {
                    self.log(rail_editor_model::scene::FROZEN);
                } else if id != parent && self.scene.parent_of(id) != Some(parent) {
                    self.log("That move is not possible (a node cannot go inside itself, and the root stays on top).");
                }
            }
            TreeAction::StartRename(id) if self.scene.frozen(id) => self.log(rail_editor_model::scene::FROZEN),
            TreeAction::StartRename(id) => {
                self.renaming = Some((id, self.scene.name_of(id).to_string()));
                self.rename_focused = false;
            }
            TreeAction::Rename(id, name) => {
                self.scene.label_next("Rename");
                self.renaming = None;
                if let Some(n) = self.scene.rename(id, &name) {
                    if n != name.trim() {
                        self.log(format!("Renamed to “{n}” (that name was taken)."));
                    }
                }
            }
            TreeAction::CancelRename => self.renaming = None,
            TreeAction::AddChild(id) => {
                self.scene.selected = Some(id);
                self.open_add_dialog();
            }
            TreeAction::Duplicate(id) => {
                self.scene.selected = Some(id);
                self.duplicate_selected();
            }
            TreeAction::Delete(id) => {
                self.scene.selected = Some(id);
                self.delete_selected();
            }
            TreeAction::AddModel(rel, parent) => self.add_model_file(&rel, parent, Vec3::ZERO),
            TreeAction::AddInstance(rel, parent) => self.add_scene_instance(&rel, parent, Vec3::ZERO),
            TreeAction::InstanceScene(parent) => self.dialog = Some(Dialog::instance_scene(self, parent)),
            TreeAction::OpenSource(id) => self.open_instance_source(id),
            TreeAction::MakeLocal(id) => self.make_local(id),
            TreeAction::SaveBranch(id) => self.dialog = Some(Dialog::save_branch(self, id)),
        }
    }

    /// Play (F5): save, then run the scene in its own game window.
    pub fn play(&mut self) {
        match self.play {
            PlayState::Paused => {
                if let Some(g) = &mut self.game {
                    g.set_paused(false);
                }
                if let Some(g) = &mut self.embedded {
                    g.set_paused(false);
                }
                self.play = PlayState::Playing;
                self.log("Resumed.");
            }
            PlayState::Playing => {}
            PlayState::Stopped => {
                if self.scene.path.is_none() {
                    self.log("Save the scene first, then it starts.");
                    self.dialog = Some(Dialog::save_as(self, Then::Play));
                    return;
                }
                self.save_all_scripts();
                if self.scene.dirty {
                    if let Err(e) = self.scene.save() {
                        self.log(format!("Could not save before playing: {e}"));
                        return;
                    }
                    self.files_dirty = true;
                }
                let broken: Vec<String> = self.scripts.iter().filter_map(|s| s.error.as_ref().map(|e| format!("ERROR: {}:{}:{}: {}", s.rel, e.line, e.col, e.text()))).collect();
                for line in broken {
                    self.log(line);
                }
                let path = self.scene.path.clone().unwrap_or_default();
                let native = rail_editor_model::native::has_native(&self.scene.base);
                if self.play_in_tab && native {
                    self.log("This project has Rust code (native/), which runs only in its own program: playing in a window.");
                }
                if self.play_in_tab && !native {
                    match crate::game_view::EmbeddedGame::start(&path, &self.scene.base, self.show_fps, self.show_collisions) {
                        Ok(g) => {
                            let renderer = g.renderer_line.clone();
                            self.embedded = Some(g);
                            self.play = PlayState::Playing;
                            self.errors.clear();
                            self.workspace = Workspace::Game;
                            let rel = self.scene.rel_path().unwrap_or_default();
                            self.log(format!("Playing {rel} in the Game tab. Click the game to control it; Stop (F8) ends it."));
                            self.log(renderer);
                        }
                        Err(e) => {
                            self.log(format!("Could not start the game: {e}"));
                            self.errors.push(e);
                        }
                    }
                    return;
                }
                match crate::play::GameProcess::start(&path, &self.scene.base, self.show_fps, self.show_collisions, self.dbg.address()) {
                    Ok(g) => {
                        self.game = Some(g);
                        self.play = PlayState::Playing;
                        self.errors.clear();
                        let rel = self.scene.rel_path().unwrap_or_default();
                        if native {
                            self.log(format!("Playing {rel} in a new window once native/ is built. Press Stop (F8) to cancel or close it."));
                        } else {
                            self.log(format!("Playing {rel} in a new window. Press Stop (F8) to close it."));
                        }
                    }
                    Err(e) => {
                        self.log(format!("Could not start the game: {e}"));
                        self.errors.push(e);
                    }
                }
            }
        }
    }

    pub fn toggle_pause(&mut self) {
        match self.play {
            PlayState::Playing => {
                if let Some(g) = &mut self.game {
                    g.set_paused(true);
                }
                if let Some(g) = &mut self.embedded {
                    g.set_paused(true);
                }
                self.play = PlayState::Paused;
                self.log("Paused.");
            }
            PlayState::Paused => self.play(),
            PlayState::Stopped => {}
        }
    }

    pub fn stop(&mut self) {
        crate::debugger::reset(self);
        if let Some(mut g) = self.game.take() {
            g.stop();
        }
        if let Some(g) = self.embedded.take() {
            let mut lines = Vec::new();
            g.stop(&mut lines);
            self.game_lines(lines);
        }
        if self.play != PlayState::Stopped {
            self.play = PlayState::Stopped;
            self.log("Stopped.");
        }
    }

    /// Stop a running game without the "Stopped." message (closing the
    /// project or the editor).
    fn stop_game_quietly(&mut self) {
        if let Some(mut g) = self.game.take() {
            g.stop();
        }
        if let Some(g) = self.embedded.take() {
            g.stop(&mut Vec::new());
        }
    }

    /// The game in the Game tab has the keyboard: editor shortcuts wait.
    pub fn game_has_keyboard(&self) -> bool {
        self.workspace == Workspace::Game && self.embedded.as_ref().is_some_and(|g| g.focused)
    }

    /// One frame of the game in the Game tab.
    fn step_embedded(&mut self, ctx: &egui::Context) {
        let Some(g) = &mut self.embedded else { return };
        // The game only gets input while its tab is shown.
        if self.workspace != Workspace::Game {
            g.focused = false;
        }
        let mut lines = Vec::new();
        g.step(ctx, &mut lines);
        let quit = g.take_quit();
        self.game_lines(lines);
        if quit {
            self.log("The game called Game.quit().");
            self.stop();
            return;
        }
        if self.play == PlayState::Paused {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        } else {
            ctx.request_repaint();
        }
    }

    /// Output of the game (either kind): Profiler stats, errors, prints.
    fn game_lines(&mut self, lines: Vec<String>) {
        for l in lines {
            if let Some(st) = crate::tools::parse_stats(&l) {
                self.tools.stats.push(st);
                if self.tools.stats.len() > 240 {
                    self.tools.stats.remove(0);
                }
                continue;
            }
            if l.starts_with("ERROR") || l.contains("error") {
                self.errors.push(l.clone());
            }
            if !(l.starts_with("auto tier:") || l.starts_with("scene=") || l.starts_with("frame time") || l.starts_with("  ") || l.starts_with("=>") || l.starts_with("profiler") || l.starts_with("last frame")) {
                self.output.push(format!("[game] {l}"));
            }
        }
    }

    /// Collect the game window's output; notice when it was closed.
    fn poll_game(&mut self, ctx: &egui::Context) {
        let Some(g) = &mut self.game else { return };
        // Running first: lines it adds (a failed build) are read too.
        let running = g.running();
        let lines = g.take_lines();
        self.game_lines(lines);
        if !running {
            self.game = None;
            self.play = PlayState::Stopped;
            self.log("The game window was closed.");
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        // While a script is stopped, F5 continues it (F10 / F11 step).
        let continued = crate::debugger::shortcuts(self, ctx);
        if !continued && pressed(Modifiers::NONE, Key::F5) {
            self.play();
        }
        if pressed(Modifiers::NONE, Key::F7) {
            self.toggle_pause();
        }
        if pressed(Modifiers::NONE, Key::F8) {
            self.stop();
        }
        // While the game in the Game tab has the keyboard, only Play /
        // Pause / Stop and the workspace keys reach the editor.
        let game_keys = self.game_has_keyboard();
        if !game_keys && pressed(Modifiers::NONE, Key::F1) {
            self.tools.docs_open = !self.tools.docs_open;
        }
        crate::tools::shortcuts(self, ctx);
        for (k, w) in [(Key::F1, Workspace::TwoD), (Key::F2, Workspace::ThreeD), (Key::F3, Workspace::Script), (Key::F4, Workspace::Game)] {
            if pressed(Modifiers::COMMAND, k) {
                self.workspace = w;
            }
        }
        if pressed(Modifiers::COMMAND, Key::Q) {
            self.request(Then::Quit);
        }
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::S) {
            self.dialog = Some(Dialog::save_as(self, Then::Nothing));
        } else if pressed(Modifiers::COMMAND, Key::S) {
            self.save();
        }
        // Editing keys, only when no text field has focus.
        if !game_keys && !ctx.wants_keyboard_input() && self.add_dialog.is_none() {
            if pressed(Modifiers::COMMAND, Key::Z) {
                self.undo();
            }
            if pressed(Modifiers::COMMAND, Key::Y) || pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) {
                self.redo();
            }
            if pressed(Modifiers::COMMAND, Key::D) {
                self.duplicate_selected();
            }
            if pressed(Modifiers::NONE, Key::Delete) {
                self.delete_selected();
            }
            if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::A) {
                self.open_instance_dialog();
            } else if pressed(Modifiers::COMMAND, Key::A) {
                self.open_add_dialog();
            }
            if pressed(Modifiers::COMMAND, Key::N) {
                self.request(Then::NewScene(SceneTemplate::ThreeD));
            }
            if pressed(Modifiers::COMMAND, Key::O) {
                self.dialog = Some(Dialog::open_scene(self));
            }
            if !self.view3d.flying && pressed(Modifiers::NONE, Key::F) {
                if let Some(sel) = self.scene.selected {
                    let scene = &self.scene;
                    self.view3d.focus(scene, sel);
                }
            }
            if pressed(Modifiers::NONE, Key::F2) {
                if let Some(s) = self.scene.selected {
                    self.apply_tree_action(TreeAction::StartRename(s));
                }
            }
        }
        // Godot's tool keys, only when no text field has focus.
        // Not while flying in the 3D view: Q, W, E move the camera then.
        if !ctx.wants_keyboard_input() && !self.view3d.flying && self.add_dialog.is_none() && matches!(self.workspace, Workspace::TwoD | Workspace::ThreeD) {
            for (k, t) in [(Key::Q, Tool::Select), (Key::W, Tool::Move), (Key::E, Tool::Rotate), (Key::R, Tool::Scale)] {
                if pressed(Modifiers::NONE, k) {
                    self.tool = t;
                }
            }
        }
    }
}

impl eframe::App for EditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if let Some(pm) = &mut self.pm {
            if self.applied != Some(self.settings) {
                theme::apply_style(ctx, self.settings.font_size, self.settings.theme.tokens());
                ctx.set_zoom_factor(self.settings.ui_scale);
                self.applied = Some(self.settings);
            }
            if self.title != "Rail Project Manager" {
                self.title = "Rail Project Manager".into();
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.title.clone()));
            }
            match pm.ui(ctx) {
                Some(crate::project_manager::PmAction::Open(info)) => self.open_project(*info),
                Some(crate::project_manager::PmAction::Quit) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                None => {}
            }
            if let Some(pm) = &self.pm {
                self.recent = pm.recent.clone();
            }
            return;
        }
        if self.applied != Some(self.settings) {
            theme::apply_style(ctx, self.settings.font_size, self.settings.theme.tokens());
            ctx.set_zoom_factor(self.settings.ui_scale);
            self.applied = Some(self.settings);
        }
        if self.dialog.is_none() {
            self.shortcuts(ctx);
        }
        self.poll_game(ctx);
        crate::debugger::sync(self);
        self.step_embedded(ctx);
        crate::debugger::after_step(self);
        // Model, animation, texture and material files changed on disk
        // (saved from Blender, deleted, ...): load them again.
        let dt = ctx.input(|i| i.unstable_dt) as f64;
        // The game in the Game tab captured the mouse (mouse look): hide the
        // cursor and keep it in the window while the game has the focus.
        let want_grab = self.embedded.as_ref().is_some_and(|g| g.focused && g.mouse_captured());
        let grab_id = egui::Id::new("rail_game_cursor_grab");
        if want_grab != ctx.data(|d| d.get_temp::<bool>(grab_id)).unwrap_or(false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(if want_grab { egui::CursorGrab::Confined } else { egui::CursorGrab::None }));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!want_grab));
            ctx.data_mut(|d| d.insert_temp(grab_id, want_grab));
        }
        // An Animator's clip playing in the editor (Inspector > Preview).
        if self.scene.step_animator_preview(dt.min(0.1) as f32) {
            ctx.request_repaint();
        }
        // Particles play in the 3D and 2D views (while one is shown).
        if matches!(self.workspace, Workspace::ThreeD) {
            self.scene.prepare_cards();
            self.scene.place_path_follows();
            if self.scene.preview_ik() {
                ctx.request_repaint();
            }
        }
        // LightmapGI: a bake that finished shows up; one running is redrawn.
        let baking = self.scene.lightmaps.job.is_some();
        if self.scene.poll_lightmaps() {
            ctx.request_repaint();
        }
        if baking {
            if self.scene.lightmaps.job.is_none() {
                let msg = self.scene.lightmaps.status.clone();
                self.log(msg);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if matches!(self.workspace, Workspace::ThreeD | Workspace::TwoD) && self.scene.step_particle_preview(dt.min(0.1) as f32) {
            ctx.request_repaint();
        }
        let msgs = self.scene.poll_files(dt);
        if !msgs.is_empty() {
            self.files_dirty = true;
            for m in msgs {
                self.log(m);
            }
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
        // Closing the window with unsaved changes asks first.
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.scene.dirty || self.scripts.iter().any(|s| s.dirty()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::Unsaved { then: Then::Quit });
                }
            } else {
                self.stop_game_quietly();
            }
        }
        if self.quit_ctx_pending {
            self.quit_ctx_pending = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let title = format!("{} - Rail Editor", self.scene.title());
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        egui::TopBottomPanel::top("top_bar").frame(egui::Frame::side_top_panel(&ctx.style()).fill(theme::header())).show(ctx, |ui| panels::top_bar(self, ui));
        egui::TopBottomPanel::bottom("bottom_dock").resizable(true).default_height(190.0).min_height(90.0).show(ctx, |ui| panels::bottom_dock(self, ui));
        egui::SidePanel::left("left_dock").resizable(true).default_width(280.0).width_range(200.0..=520.0).show(ctx, |ui| {
            egui::TopBottomPanel::bottom("filesystem").resizable(true).default_height(300.0).min_height(120.0).show_inside(ui, |ui| crate::filesystem::filesystem(self, ui));
            egui::CentralPanel::default().show_inside(ui, |ui| scene_dock::scene_dock(self, ui));
        });
        egui::SidePanel::right("inspector").resizable(true).default_width(340.0).width_range(280.0..=600.0).show(ctx, |ui| inspector::inspector(self, ui));
        egui::CentralPanel::default().show(ctx, |ui| panels::main_screen(self, ui));

        scene_dock::add_dialog(self, ctx);
        crate::dialogs::show(self, ctx);
        crate::material_editor::show(self, ctx);
        crate::theme_editor::show(self, ctx);
        panels::settings_window(self, ctx);
        // A change is finished once the mouse is up and no field is being typed in.
        if !ctx.input(|i| i.pointer.any_down()) && !ctx.wants_keyboard_input() {
            self.scene.end_change();
        }
        panels::about_window(self, ctx);
        panels::help_window(self, ctx);
        crate::tools::finder_window(self, ctx);
        crate::tools::docs_window(self, ctx);
        crate::tools::recovery_window(self, ctx);
        crate::tools::import_dropped(self, ctx);
        crate::tools::autosave(self);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("ui_scale", self.settings.ui_scale.to_string());
        storage.set_string("font_size", self.settings.font_size.to_string());
        storage.set_string("theme", self.settings.theme.to_text());
        storage.set_string("recent_colors", self.insp.recent.to_text());
        storage.set_string("recent_projects", rail_editor_model::project::recent_to_text(&self.recent));
    }
}

/// A model's image that is not a PNG (JPEG, ...) as ARGB pixels, for the
/// model import (None if it can't be read or is too big).
fn decode_image(bytes: &[u8]) -> Option<(Vec<u32>, usize, usize)> {
    let rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 || w > rail_editor_model::textures::MAX_IMPORT || h > rail_editor_model::textures::MAX_IMPORT {
        return None;
    }
    let px = rgba.pixels().map(|p| {
        let [r, g, b, a] = p.0;
        ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
    });
    Some((px.collect(), w as usize, h as usize))
}

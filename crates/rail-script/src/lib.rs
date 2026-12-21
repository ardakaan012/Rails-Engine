//! rail-script: gameplay code attached to scene nodes (Godot's node scripts).
//!
//! Two kinds of scripts, one interface (`NodeScript`):
//! - **Rust plugins**: implement `NodeScript`, register a factory by name in
//!   `ScriptHost`. Full speed, compiled with the game.
//! - **Rail Script** (`lang`): a small safe Rust-like interpreted language, loaded from
//!   text (hot-reloadable), with an instruction budget per call.
//!
//! Scene files attach scripts through node data:
//! `data: Script(plugin: "Spinner")` or `data: Script(file: "scripts/door.rail")`.
#![forbid(unsafe_code)]

pub mod i18n;
pub mod lang;
pub mod storage;
pub mod v2;

use rail_input::{ActionState, InputMap};
use rail_math::{Quat, Vec3};
use rail_scene::{NodeId, SceneTree, Transform};
pub use lang::{compile, Host, Instance, Program, Value};
use std::rc::Rc;

/// What a script may touch during a callback.
pub struct ScriptCtx<'a> {
    pub tree: &'a mut SceneTree,
    pub node: NodeId,
    pub time: f64,
    pub input: Option<(&'a InputMap, &'a ActionState)>,
    /// Signals emitted by name this frame: `(node, name)`.
    pub emitted: &'a mut Vec<(NodeId, Rc<str>)>,
    /// Lines printed by scripts.
    pub log: &'a mut Vec<String>,
    /// Signals with arguments, connections, groups and requests (Rail Script v2).
    pub bus: &'a mut v2::api::Bus,
    /// The other scripts of the scene, so a script can call another node's
    /// functions and use its variables (`$Target.take_damage(10)`). None in
    /// tools and tests.
    pub world: Option<&'a mut ScriptWorld>,
    /// Turns scene files into nodes at once, so `spawn_scene()` can return
    /// the new node (set by the engine). Without it the scene is added at
    /// the end of the frame and `spawn_scene()` returns null.
    pub spawner: Option<&'a mut dyn Spawner>,
}

/// Makes scene files into nodes while a script runs (`spawn_scene`).
pub trait Spawner {
    /// Add the scene file `path` under `parent` now. Returns the new nodes
    /// (the scene's root first) and the parsed scene, whose scripts the
    /// host attaches.
    fn spawn(&mut self, tree: &mut SceneTree, path: &str, parent: NodeId) -> Result<(Vec<NodeId>, rail_scene::SceneDoc), String>;
    /// Read a file of the project (the new scene's scripts).
    fn read(&mut self, path: &str) -> Result<String, String>;
}

/// The spawner for a nested call (shorter borrow).
pub fn reborrow_spawner<'s>(s: &'s mut Option<&mut dyn Spawner>) -> Option<&'s mut dyn Spawner> {
    match s {
        Some(x) => Some(&mut **x),
        None => None,
    }
}

/// Behaviour attached to a node.
pub trait NodeScript {
    fn ready(&mut self, _ctx: &mut ScriptCtx) -> Result<(), String> {
        Ok(())
    }
    fn process(&mut self, _ctx: &mut ScriptCtx, _dt: f32) -> Result<(), String> {
        Ok(())
    }
    /// A signal named `name` was emitted by `from`.
    fn signal(&mut self, _ctx: &mut ScriptCtx, _from: NodeId, _name: &str) -> Result<(), String> {
        Ok(())
    }
    /// Every frame while the game is paused (`Game.set_paused(true)`), in
    /// place of `process` and `physics`.
    fn paused(&mut self, _ctx: &mut ScriptCtx, _dt: f32) -> Result<(), String> {
        Ok(())
    }
    /// Every frame after `process`.
    fn physics(&mut self, _ctx: &mut ScriptCtx, _dt: f32) -> Result<(), String> {
        Ok(())
    }
    /// An input action was pressed or released.
    fn input_event(&mut self, _ctx: &mut ScriptCtx, _action: &str, _pressed: bool) -> Result<(), String> {
        Ok(())
    }
    /// The node leaves the game (scene closed or the game stops).
    fn exit(&mut self, _ctx: &mut ScriptCtx) -> Result<(), String> {
        Ok(())
    }
    /// Call a script function by name (signal connections). Returns false if
    /// this script has no such function.
    fn call_method(&mut self, _ctx: &mut ScriptCtx, _method: &str, _args: &[v2::Val]) -> Result<bool, String> {
        Ok(false)
    }
    /// Call a script function by name for another script
    /// (`$Target.take_damage(10)`) and return its result. None: this script
    /// has no such function.
    /// A running Rail Script's variables, lent to calls that come back
    /// into it (None: such calls find it busy).
    fn share(&self) -> Option<Shared> {
        None
    }
    fn call_func(&mut self, ctx: &mut ScriptCtx, method: &str, args: &[v2::Val]) -> Result<Option<v2::Val>, String> {
        Ok(self.call_method(ctx, method, args)?.then_some(v2::Val::Null))
    }
    /// Does this script have the function `name`? (Rust plugins answer
    /// through `call_func` instead.)
    fn has_func(&self, _name: &str) -> bool {
        false
    }
    /// A variable of this script, read by another script (`$Target.health`).
    /// None: no such variable.
    fn get_var(&mut self, _ctx: &mut ScriptCtx, _name: &str) -> Result<Option<v2::Val>, String> {
        Ok(None)
    }
    /// Set a variable of this script from another script. False: no such
    /// variable.
    fn set_var(&mut self, _ctx: &mut ScriptCtx, _name: &str, _v: &v2::Val) -> Result<bool, String> {
        Ok(false)
    }
    /// A signal with arguments was emitted (resumes `await signal`).
    fn signal_args(&mut self, _ctx: &mut ScriptCtx, _from: NodeId, _name: &str, _args: &[v2::Val]) -> Result<(), String> {
        Ok(())
    }
    /// Engine hook for hot reload of Rail Script v2.
    #[doc(hidden)]
    fn as_v2(&mut self) -> Option<&mut V2Node> {
        None
    }
    /// Engine hook for hot reload; plugins keep the default.
    #[doc(hidden)]
    fn as_rail_script(&mut self) -> Option<&mut RailScriptNode> {
        None
    }
}

/// Host functions Rail Scripts can call on its node.
pub const SCENE_NATIVES: &[&str] = &[
    "pos", "set_pos", "global_pos", "rot_y", "set_rot_y", "scale", "set_scale", "visible", "set_visible", "time", "action", "emit", "name",
];

fn yaw_of(q: Quat) -> f64 {
    let f = q.rotate(Vec3::new(0.0, 0.0, -1.0));
    (-f.x).atan2(-f.z) as f64
}

struct SceneHost<'c, 'a> {
    ctx: &'c mut ScriptCtx<'a>,
}

impl Host for SceneHost<'_, '_> {
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let c = &mut *self.ctx;
        let local = c.tree.local(c.node).ok_or("node was removed")?;
        let v3 = |i: usize| args.get(i).and_then(|v| v.as_vec3()).ok_or_else(|| format!("argument {} must be a vec3", i + 1));
        let num = |i: usize| args.get(i).and_then(|v| v.as_num()).ok_or_else(|| format!("argument {} must be a number", i + 1));
        let set = |c: &mut ScriptCtx, t: Transform| c.tree.set_local(c.node, t);
        Ok(match name {
            "pos" => Value::Vec3(local.pos),
            "set_pos" => {
                set(c, Transform { pos: v3(0)?, ..local });
                Value::Nil
            }
            "global_pos" => Value::Vec3(c.tree.global(c.node).map(|m| m.transform_point(Vec3::ZERO)).unwrap_or(local.pos)),
            "rot_y" => Value::Num(yaw_of(local.rot)),
            "set_rot_y" => {
                set(c, Transform { rot: Quat::from_axis_angle(Vec3::Y, num(0)? as f32), ..local });
                Value::Nil
            }
            "scale" => Value::Vec3(local.scale),
            "set_scale" => {
                set(c, Transform { scale: v3(0)?, ..local });
                Value::Nil
            }
            "visible" => Value::Bool(c.tree.get(c.node).is_some_and(|n| n.visible)),
            "set_visible" => {
                let v = args.first().map(|v| v.truthy()).unwrap_or(true);
                c.tree.set_visible(c.node, v);
                Value::Nil
            }
            "time" => Value::Num(c.time),
            "action" => {
                let a = args.first().and_then(|v| v.as_str()).ok_or("action(name) needs a string")?;
                match c.input {
                    Some((map, st)) => Value::Bool(map.find(a).is_some_and(|act| st.held(act))),
                    None => Value::Bool(false),
                }
            }
            "emit" => {
                let s = args.first().and_then(|v| v.as_str()).ok_or("emit(name) needs a string")?;
                c.emitted.push((c.node, s.into()));
                Value::Nil
            }
            "name" => Value::Str(c.tree.get(c.node).map(|n| n.name.as_str()).unwrap_or("").into()),
            _ => return Err(format!("no host function '{name}'")),
        })
    }

    fn print(&mut self, text: &str) {
        let name = self.ctx.tree.get(self.ctx.node).map(|n| n.name.as_str().to_string()).unwrap_or_default();
        self.ctx.log.push(format!("[{name}] {text}"));
    }
}

/// Rail Script instance as a `NodeScript`.
pub struct RailScriptNode {
    pub instance: Option<Instance>,
    program: Rc<Program>,
}

impl RailScriptNode {
    pub fn new(program: Rc<Program>) -> Self {
        Self { instance: None, program }
    }
    fn inst(&mut self, ctx: &mut ScriptCtx) -> Result<&mut Instance, String> {
        if self.instance.is_none() {
            let mut h = SceneHost { ctx };
            self.instance = Some(Instance::new(self.program.clone(), &mut h)?);
        }
        Ok(self.instance.as_mut().expect("just created"))
    }
}

impl NodeScript for RailScriptNode {
    fn ready(&mut self, ctx: &mut ScriptCtx) -> Result<(), String> {
        let inst = self.inst(ctx)?;
        inst.call("ready", &[], &mut SceneHost { ctx }).map(|_| ())
    }
    fn process(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
        let inst = self.inst(ctx)?;
        inst.call("process", &[Value::Num(dt as f64)], &mut SceneHost { ctx }).map(|_| ())
    }
    fn signal(&mut self, ctx: &mut ScriptCtx, _from: NodeId, name: &str) -> Result<(), String> {
        let inst = self.inst(ctx)?;
        if inst.program.has_function("on_signal") {
            inst.call("on_signal", &[Value::Str(name.into())], &mut SceneHost { ctx })?;
        }
        Ok(())
    }
    fn as_rail_script(&mut self) -> Option<&mut RailScriptNode> {
        Some(self)
    }
}

/// A Rail Script (v2) running on a node.
pub struct V2Node {
    pub instance: Option<v2::Instance>,
    program: Rc<v2::Program>,
    /// Values saved in the scene for `@export` variables.
    exports: Vec<(String, rail_assets::Value)>,
    file: Rc<str>,
    src: Rc<str>,
    /// Variables carried over from before a hot reload.
    carried: Option<v2::Instance>,
    /// The instance's variables (made before it, so a call back into the
    /// script during its first call finds them).
    vars: v2::Vars,
}

impl V2Node {
    pub fn new(program: Rc<v2::Program>, exports: Vec<(String, rail_assets::Value)>, file: Rc<str>, src: Rc<str>) -> Self {
        let vars = std::rc::Rc::new(std::cell::RefCell::new(program.vars.iter().map(|v| v.default.clone()).collect()));
        Self { instance: None, program, exports, file, src, carried: None, vars }
    }

    pub fn program(&self) -> &Rc<v2::Program> {
        &self.program
    }

    fn with<T>(&mut self, ctx: &mut ScriptCtx, f: impl FnOnce(&mut v2::Instance, NodeId, &mut v2::api::SceneApi) -> Result<T, v2::ScriptError>) -> Result<T, String> {
        let me = ctx.node;
        let mut api = v2::api::SceneApi { ctx };
        if self.instance.is_none() {
            let mut inst = v2::Instance::new_in(self.program.clone(), self.vars.clone(), me, &mut api).map_err(|e| e.render(&self.file, &self.src))?;
            match self.carried.take() {
                Some(old) => old.carried_into(&mut inst),
                None => {
                    for p in inst.apply_exports(&self.exports) {
                        api.ctx.log.push(format!("WARNING {}: {p}", self.file));
                    }
                }
            }
            self.instance = Some(inst);
        }
        let inst = self.instance.as_mut().expect("just created");
        f(inst, me, &mut api).map_err(|e| e.render(&self.file, &self.src))
    }

    /// Swap in a new program; variables with the same name and type keep
    /// their values (exported ones included). `ready()` does not run again.
    pub fn reload(&mut self, program: Rc<v2::Program>, src: Rc<str>) {
        self.carried = self.instance.take();
        // New variables for the new program (the old ones are carried over).
        self.vars = std::rc::Rc::new(std::cell::RefCell::new(program.vars.iter().map(|v| v.default.clone()).collect()));
        self.program = program;
        self.src = src;
    }

    /// Current value of a variable (for tools and tests).
    pub fn var(&self, name: &str) -> Option<v2::Val> {
        let inst = self.instance.as_ref()?;
        inst.program.var(name).map(|i| inst.vars.borrow()[i].clone())
    }
}

impl v2::Instance {
    fn carried_into(&self, next: &mut v2::Instance) {
        self.carry_vars_into(next);
    }
}

impl NodeScript for V2Node {
    fn ready(&mut self, ctx: &mut ScriptCtx) -> Result<(), String> {
        let first = self.carried.is_none();
        self.with(ctx, |i, me, api| if first { i.call("ready", &[], me, api).map(|_| ()) } else { Ok(()) })
    }
    fn process(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
        self.with(ctx, |i, me, api| {
            i.tick(dt as f64, me, api)?;
            i.call("update", &[v2::Val::Float(dt as f64)], me, api).map(|_| ())
        })
    }
    fn paused(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
        if self.program.func("paused_update").is_none() {
            return Ok(());
        }
        self.with(ctx, |i, me, api| i.call("paused_update", &[v2::Val::Float(dt as f64)], me, api).map(|_| ()))
    }
    fn physics(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
        if self.program.func("physics_update").is_none() {
            return Ok(());
        }
        self.with(ctx, |i, me, api| i.call("physics_update", &[v2::Val::Float(dt as f64)], me, api).map(|_| ()))
    }
    fn input_event(&mut self, ctx: &mut ScriptCtx, action: &str, pressed: bool) -> Result<(), String> {
        if self.program.func("input").is_none() {
            return Ok(());
        }
        let ev = v2::Val::dict(vec![(v2::Val::str("action"), v2::Val::str(action)), (v2::Val::str("pressed"), v2::Val::Bool(pressed))]);
        self.with(ctx, |i, me, api| i.call("input", &[ev], me, api).map(|_| ()))
    }
    fn exit(&mut self, ctx: &mut ScriptCtx) -> Result<(), String> {
        if self.instance.is_none() || self.program.func("exit").is_none() {
            return Ok(());
        }
        self.with(ctx, |i, me, api| i.call("exit", &[], me, api).map(|_| ()))
    }
    fn call_method(&mut self, ctx: &mut ScriptCtx, method: &str, args: &[v2::Val]) -> Result<bool, String> {
        if self.program.func(method).is_none() {
            return Ok(false);
        }
        self.with(ctx, |i, me, api| i.call(method, args, me, api).map(|_| true))
    }
    fn call_func(&mut self, ctx: &mut ScriptCtx, method: &str, args: &[v2::Val]) -> Result<Option<v2::Val>, String> {
        if self.program.func(method).is_none() {
            return Ok(None);
        }
        self.with(ctx, |i, me, api| i.call(method, args, me, api).map(Some))
    }
    fn has_func(&self, name: &str) -> bool {
        self.program.func(name).is_some()
    }
    fn get_var(&mut self, ctx: &mut ScriptCtx, name: &str) -> Result<Option<v2::Val>, String> {
        let Some(k) = self.program.var(name) else { return Ok(None) };
        self.with(ctx, |i, _, _| Ok(Some(i.vars.borrow()[k].clone())))
    }
    fn set_var(&mut self, ctx: &mut ScriptCtx, name: &str, v: &v2::Val) -> Result<bool, String> {
        let Some(k) = self.program.var(name) else { return Ok(false) };
        let ty = self.program.vars[k].ty;
        let v = match (ty, v) {
            (v2::Ty::Float, v2::Val::Int(x)) => v2::Val::Float(*x as f64),
            _ => v.clone(),
        };
        if !ty.accepts(v.ty()) {
            return Err(format!("'{name}' is {} but the value is {}", ty.name(), v.ty().name()));
        }
        self.with(ctx, |i, _, _| {
            i.vars.borrow_mut()[k] = v;
            Ok(true)
        })
    }
    fn signal_args(&mut self, ctx: &mut ScriptCtx, from: NodeId, name: &str, args: &[v2::Val]) -> Result<(), String> {
        match &mut self.instance {
            Some(i) if i.waiting() > 0 => {}
            _ => return Ok(()),
        }
        self.with(ctx, |i, me, api| i.signal(from, name, args, me, api))
    }
    fn as_v2(&mut self) -> Option<&mut V2Node> {
        Some(self)
    }
    fn share(&self) -> Option<Shared> {
        Some(Shared { program: self.program.clone(), vars: self.vars.clone(), file: self.file.clone(), src: self.src.clone() })
    }
}

/// What a running Rail Script lends to a call that comes back into it.
#[derive(Clone)]
pub struct Shared {
    program: Rc<v2::Program>,
    vars: v2::Vars,
    file: Rc<str>,
    src: Rc<str>,
}

/// A script called back while it runs (A calls B, B calls A): its
/// functions run on the running script's own variables.
struct Reentered {
    inst: v2::Instance,
    file: Rc<str>,
    src: Rc<str>,
}

impl Reentered {
    fn run<T>(&mut self, ctx: &mut ScriptCtx, f: impl FnOnce(&mut v2::Instance, NodeId, &mut v2::api::SceneApi) -> Result<T, v2::ScriptError>) -> Result<T, String> {
        let me = ctx.node;
        let mut api = v2::api::SceneApi { ctx };
        let r = f(&mut self.inst, me, &mut api).map_err(|e| e.render(&self.file, &self.src))?;
        if self.inst.waiting() > 0 {
            return Err(format!("{}: a function called back while its script runs cannot use 'await'", self.file));
        }
        Ok(r)
    }
}

impl NodeScript for Reentered {
    fn call_method(&mut self, ctx: &mut ScriptCtx, method: &str, args: &[v2::Val]) -> Result<bool, String> {
        if self.inst.program.func(method).is_none() {
            return Ok(false);
        }
        self.run(ctx, |i, me, api| i.call(method, args, me, api).map(|_| true))
    }
    fn call_func(&mut self, ctx: &mut ScriptCtx, method: &str, args: &[v2::Val]) -> Result<Option<v2::Val>, String> {
        if self.inst.program.func(method).is_none() {
            return Ok(None);
        }
        self.run(ctx, |i, me, api| i.call(method, args, me, api).map(Some))
    }
    fn has_func(&self, name: &str) -> bool {
        self.inst.program.func(name).is_some()
    }
    fn get_var(&mut self, _ctx: &mut ScriptCtx, name: &str) -> Result<Option<v2::Val>, String> {
        Ok(self.inst.program.var(name).map(|k| self.inst.vars.borrow()[k].clone()))
    }
    fn set_var(&mut self, _ctx: &mut ScriptCtx, name: &str, v: &v2::Val) -> Result<bool, String> {
        let Some(k) = self.inst.program.var(name) else { return Ok(false) };
        let ty = self.inst.program.vars[k].ty;
        let v = match (ty, v) {
            (v2::Ty::Float, v2::Val::Int(x)) => v2::Val::Float(*x as f64),
            _ => v.clone(),
        };
        if !ty.accepts(v.ty()) {
            return Err(format!("'{name}' is {} but the value is {}", ty.name(), v.ty().name()));
        }
        self.inst.vars.borrow_mut()[k] = v;
        Ok(true)
    }
}

/// A compiled script of either language.
#[derive(Clone)]
enum Compiled {
    V1(Rc<Program>),
    V2(Rc<v2::Program>, Rc<str>),
}

type Factory = Box<dyn Fn() -> Box<dyn NodeScript>>;

/// A script on a node. `script` is None while it runs (a call that leads
/// back to it finds it busy).
pub struct Slot {
    pub node: NodeId,
    script: Option<Box<dyn NodeScript>>,
    ready: bool,
    /// While the script runs: its variables, for calls that come back.
    shared: Option<Shared>,
}

impl Slot {
    /// Take the script out to run it (lending its variables meanwhile).
    fn take(&mut self) -> Option<Box<dyn NodeScript>> {
        let s = self.script.take()?;
        self.shared = s.share();
        Some(s)
    }

    fn put(&mut self, s: Box<dyn NodeScript>) {
        self.script = Some(s);
        self.shared = None;
    }
}

/// Calls from one script into another may nest this deep.
pub const MAX_SCRIPT_CALL_DEPTH: u32 = 32;

/// The scripts of a scene, with the compiled programs and the Rust plugin
/// factories. Scripts reach it through `ScriptCtx::world` to call each
/// other.
#[derive(Default)]
pub struct ScriptWorld {
    factories: Vec<(String, Factory)>,
    programs: Vec<(String, Compiled)>,
    slots: Vec<Slot>,
    /// How deep script-to-script calls are nested right now.
    pub depth: u32,
}

/// What `ScriptWorld::with_script` found.
pub enum ScriptAt<T> {
    /// The node has no script.
    None,
    /// The node's script is running (it is somewhere up this call chain).
    Busy,
    Ran(T),
}

impl ScriptWorld {
    /// The slot of the script on `node`.
    pub fn slot_of(&self, node: NodeId) -> Option<usize> {
        self.slots.iter().position(|s| s.node == node)
    }

    /// Does the script on `node` have the function `name` (a running Rail
    /// Script answers from its program; false without a script)?
    pub fn has_func(&self, node: NodeId, name: &str) -> bool {
        let Some(slot) = self.slot_of(node).map(|i| &self.slots[i]) else { return false };
        match (&slot.script, &slot.shared) {
            (Some(s), _) => s.has_func(name),
            (None, Some(sh)) => sh.program.func(name).is_some(),
            (None, None) => false,
        }
    }

    /// Names of the functions of the Rail Script on `node` (for messages).
    pub fn func_names(&mut self, node: NodeId) -> Vec<String> {
        let Some(i) = self.slot_of(node) else { return Vec::new() };
        match self.slots[i].script.as_mut().and_then(|s| s.as_v2()) {
            Some(v) => v.program().funcs.iter().filter(|f| !f.name.starts_with('<')).map(|f| f.name.clone()).collect(),
            None => Vec::new(),
        }
    }

    /// Names of the variables of the Rail Script on `node` (for messages).
    pub fn var_names(&mut self, node: NodeId) -> Vec<String> {
        let Some(i) = self.slot_of(node) else { return Vec::new() };
        match self.slots[i].script.as_mut().and_then(|s| s.as_v2()) {
            Some(v) => v.program().vars.iter().map(|x| x.name.clone()).collect(),
            None => Vec::new(),
        }
    }

    fn store(&mut self, key: &str, c: Compiled) {
        match self.programs.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = c,
            None => self.programs.push((key.to_string(), c)),
        }
    }

    /// Compile a script of either language; errors are rendered with the
    /// line, a caret and a hint.
    fn compile_any(&mut self, key: &str, src: &str) -> Result<Compiled, String> {
        let c = if v2::is_v2(src) {
            let mut p = v2::compile_source(src).map_err(|e| e.render(key, src))?;
            p.file = key.into();
            Compiled::V2(Rc::new(p), src.into())
        } else {
            Compiled::V1(Rc::new(compile(src, SCENE_NATIVES).map_err(|e| format!("{key}: {e}"))?))
        };
        self.store(key, c.clone());
        Ok(c)
    }

    pub fn attach(&mut self, node: NodeId, script: Box<dyn NodeScript>) {
        self.slots.push(Slot { node, script: Some(script), ready: false, shared: None });
    }

    pub fn attach_source(&mut self, node: NodeId, key: &str, src: &str, exports: Vec<(String, rail_assets::Value)>) -> Result<(), String> {
        match self.compile_any(key, src)? {
            Compiled::V1(p) => self.attach(node, Box::new(RailScriptNode::new(p))),
            Compiled::V2(p, s) => self.attach(node, Box::new(V2Node::new(p, exports, key.into(), s))),
        }
        Ok(())
    }

    pub fn attach_plugin(&mut self, node: NodeId, name: &str) -> Result<(), String> {
        let f = self.factories.iter().find(|(n, _)| n == name).ok_or_else(|| format!("no plugin named '{name}'"))?;
        let s = (f.1)();
        self.attach(node, s);
        Ok(())
    }

    /// Attach scripts declared in scene data (see `ScriptHost::attach_from_scene`);
    /// saved groups go to `groups`.
    pub fn attach_from_scene(&mut self, doc: &rail_scene::SceneDoc, ids: &[NodeId], groups: &mut Vec<(NodeId, Rc<str>)>, read: &mut dyn FnMut(&str) -> Result<String, String>) -> Result<usize, String> {
        let mut n = 0;
        for (i, data) in &doc.data {
            if let (Some(rail_assets::Value::List(gs)), Some(node)) = (data.get("groups"), ids.get(*i)) {
                for g in gs.iter().filter_map(|g| g.as_str()) {
                    groups.push((*node, g.into()));
                }
            }
        }
        for (i, data) in &doc.data {
            if data.name() != Some("Script") {
                continue;
            }
            let node = *ids.get(*i).ok_or("scene ids do not match the document")?;
            if let Some(p) = data.get("plugin").and_then(|v| v.as_str()) {
                self.attach_plugin(node, p)?;
            } else if let Some(f) = data.get("file").and_then(|v| v.as_str()) {
                let src = read(f)?;
                self.attach_source(node, f, &src, exports_of(data))?;
            } else if let Some(src) = data.get("source").and_then(|v| v.as_str()) {
                self.attach_source(node, &format!("inline#{i}"), src, exports_of(data))?;
            } else {
                // Only groups / editor data, no script to run.
                continue;
            }
            n += 1;
        }
        Ok(n)
    }

    fn script_mut(&mut self, node: NodeId) -> Option<&mut Box<dyn NodeScript>> {
        self.slots.iter_mut().find(|s| s.node == node).and_then(|s| s.script.as_mut())
    }
}

/// Run `f` on the script of `node` from inside another script's call
/// (`ctx` is the caller's): the script is taken out of its slot while it
/// runs, with a context for its own node.
pub fn with_script<T>(ctx: &mut ScriptCtx, node: NodeId, f: impl FnOnce(&mut dyn NodeScript, &mut ScriptCtx) -> Result<T, String>) -> Result<ScriptAt<T>, String> {
    let Some(world) = ctx.world.as_deref_mut() else { return Ok(ScriptAt::None) };
    let Some(i) = world.slot_of(node) else { return Ok(ScriptAt::None) };
    // Running (up this call chain): a Rail Script lends its variables.
    // `lent`: a call back into the running script (its slot stays as it is).
    let (mut s, lent): (Box<dyn NodeScript>, bool) = match world.slots[i].take() {
        Some(s) => (s, false),
        None => match world.slots[i].shared.clone() {
            Some(sh) => (Box::new(Reentered { inst: v2::Instance::sharing(sh.program, sh.vars), file: sh.file, src: sh.src }), true),
            None => return Ok(ScriptAt::Busy),
        },
    };
    if world.depth >= MAX_SCRIPT_CALL_DEPTH {
        if !lent {
            world.slots[i].put(s);
        }
        return Err(format!("scripts call each other more than {MAX_SCRIPT_CALL_DEPTH} levels deep"));
    }
    world.depth += 1;
    let r = {
        let mut inner = ScriptCtx {
            tree: &mut *ctx.tree,
            node,
            time: ctx.time,
            input: ctx.input,
            emitted: &mut *ctx.emitted,
            log: &mut *ctx.log,
            bus: &mut *ctx.bus,
            world: Some(&mut *world),
            spawner: reborrow_spawner(&mut ctx.spawner),
        };
        f(&mut *s, &mut inner)
    };
    world.depth -= 1;
    // Slots are only added while scripts run, so `i` is still this one.
    // A call back into a running script leaves its slot as it was.
    if !lent {
        world.slots[i].put(s);
    }
    r.map(ScriptAt::Ran)
}

/// Owns the scripts of a scene and drives their callbacks.
pub struct ScriptHost {
    /// The scripts, programs and plugins.
    pub world: ScriptWorld,
    /// Rail Script v2: signals with arguments, connections, groups, requests.
    pub bus: v2::api::Bus,
    emitted: Vec<(NodeId, Rc<str>)>,
    pub log: Vec<String>,
    pub errors: Vec<String>,
    pub time: f64,
}

impl Default for ScriptHost {
    fn default() -> Self {
        Self::new()
    }
}

type Input<'i> = Option<(&'i InputMap, &'i ActionState)>;

impl ScriptHost {
    pub fn new() -> Self {
        Self { world: ScriptWorld::default(), bus: v2::api::Bus::default(), emitted: Vec::with_capacity(64), log: Vec::new(), errors: Vec::new(), time: 0.0 }
    }

    /// Register a Rust plugin under a name usable from scene files.
    pub fn register(&mut self, name: &str, f: impl Fn() -> Box<dyn NodeScript> + 'static) {
        self.world.factories.push((name.to_string(), Box::new(f)));
    }

    /// Compile (or reuse) a program of the older brace syntax, keyed by `key`.
    pub fn program(&mut self, key: &str, src: &str) -> Result<Rc<Program>, String> {
        let p = Rc::new(compile(src, SCENE_NATIVES).map_err(|e| format!("{key}: {e}"))?);
        self.world.store(key, Compiled::V1(p.clone()));
        Ok(p)
    }

    /// Attach a script file's source to a node (either language).
    pub fn attach_source(&mut self, node: NodeId, key: &str, src: &str, exports: Vec<(String, rail_assets::Value)>) -> Result<(), String> {
        self.world.attach_source(node, key, src, exports)
    }

    pub fn attach(&mut self, node: NodeId, script: Box<dyn NodeScript>) {
        self.world.attach(node, script);
    }

    pub fn attach_plugin(&mut self, node: NodeId, name: &str) -> Result<(), String> {
        self.world.attach_plugin(node, name)
    }

    pub fn attach_rail_script(&mut self, node: NodeId, program: Rc<Program>) {
        self.attach(node, Box::new(RailScriptNode::new(program)));
    }

    /// Attach scripts declared in scene data (`Script(plugin: ..)` /
    /// `Script(file: ..)` / `Script(source: ..)`); `read` loads files.
    pub fn attach_from_scene(&mut self, doc: &rail_scene::SceneDoc, ids: &[NodeId], read: &mut dyn FnMut(&str) -> Result<String, String>) -> Result<usize, String> {
        self.world.attach_from_scene(doc, ids, &mut self.bus.groups, read)
    }

    /// Replace the program of every Rail Script node using `key` (hot reload);
    /// their `var` state restarts.
    pub fn reload_program(&mut self, key: &str, src: &str) -> Result<usize, String> {
        let old = self.world.programs.iter().find(|(k, _)| k == key).map(|(_, p)| p.clone()).ok_or_else(|| format!("{key} is not loaded"))?;
        let new = self.world.compile_any(key, src)?;
        let mut n = 0;
        for slot in self.world.slots.iter_mut() {
            let Some(s) = slot.script.as_mut() else { continue };
            match (&old, &new) {
                (Compiled::V1(old), Compiled::V1(new)) => {
                    if let Some(rail) = s.as_rail_script() {
                        if Rc::ptr_eq(&rail.program, old) {
                            *rail = RailScriptNode::new(new.clone());
                            slot.ready = false;
                            n += 1;
                        }
                    }
                }
                (Compiled::V2(old, _), Compiled::V2(new, text)) => {
                    if let Some(node) = s.as_v2() {
                        if Rc::ptr_eq(node.program(), old) {
                            node.reload(new.clone(), text.clone());
                            n += 1;
                        }
                    }
                }
                _ => {
                    if s.as_v2().is_some() || s.as_rail_script().is_some() {
                        return Err(format!("{key}: the script changed between the old brace syntax and Rail Script; restart the game to use it"));
                    }
                }
            }
        }
        Ok(n)
    }

    /// The Rail Script (v2) node on `node`, if any.
    pub fn v2_node(&mut self, node: NodeId) -> Option<&mut V2Node> {
        self.world.script_mut(node).and_then(|s| s.as_v2())
    }

    /// Run `f` on the script in slot `i` with a context for its node; the
    /// script is out of its slot meanwhile (calls back into it find it
    /// busy). Errors go to `errors`.
    fn run_slot(&mut self, i: usize, tree: &mut SceneTree, input: Input<'_>, spawner: &mut Option<&mut dyn Spawner>, f: impl FnOnce(&mut dyn NodeScript, &mut ScriptCtx, &mut bool, &mut Vec<String>)) {
        let Some(slot) = self.world.slots.get_mut(i) else { return };
        let node = slot.node;
        let mut ready = slot.ready;
        let Some(mut s) = slot.take() else { return };
        if tree.contains(node) {
            let mut ctx = ScriptCtx { tree, node, time: self.time, input, emitted: &mut self.emitted, log: &mut self.log, bus: &mut self.bus, world: Some(&mut self.world), spawner: reborrow_spawner(spawner) };
            f(&mut *s, &mut ctx, &mut ready, &mut self.errors);
        }
        let slot = &mut self.world.slots[i];
        slot.put(s);
        slot.ready = ready;
    }

    /// Move tween_property() animations on by `dt`; finished ones say
    /// tween_finished(property) on their node.
    fn step_tweens(&mut self, tree: &mut SceneTree, dt: f32, spawner: &mut Option<&mut dyn Spawner>) {
        use v2::vm::Api;
        let mut i = 0;
        while i < self.bus.tweens.len() {
            self.bus.tweens[i].time += dt;
            let tw = self.bus.tweens[i].clone();
            if !tree.contains(tw.node) {
                self.bus.tweens.remove(i);
                continue;
            }
            let done = tw.time >= tw.duration;
            let v = if done { tw.to.clone() } else { tw.value() };
            let r = {
                let mut ctx = ScriptCtx { tree, node: tw.node, time: self.time, input: None, emitted: &mut self.emitted, log: &mut self.log, bus: &mut self.bus, world: Some(&mut self.world), spawner: reborrow_spawner(spawner) };
                let mut api = v2::api::SceneApi { ctx: &mut ctx };
                api.set_prop(tw.node, &tw.prop, &v)
            };
            if let Err(e) = r {
                self.errors.push(format!("tween_property(\"{}\"): {e}", tw.prop));
                self.bus.tweens.remove(i);
                continue;
            }
            if done {
                self.bus.tweens.remove(i);
                self.bus.incoming.push((tw.node, "tween_finished".into(), vec![v2::Val::str(&tw.prop)]));
                continue;
            }
            i += 1;
        }
    }

    /// Call `exit()` on every script (the scene closes or the game stops).
    pub fn shutdown(&mut self, tree: &mut SceneTree) {
        for i in 0..self.world.slots.len() {
            self.run_slot(i, tree, None, &mut None, |s, ctx, _, errors| {
                if let Err(e) = s.exit(ctx) {
                    errors.push(e);
                }
            });
        }
    }

    pub fn len(&self) -> usize {
        self.world.slots.len()
    }

    /// `var` values of the Rail Script on `node` (empty before its first frame
    /// or for Rust plugins). For live inspection in tools.
    pub fn script_vars(&mut self, node: NodeId) -> Vec<(String, Value)> {
        if let Some(inst) = self.world.script_mut(node).and_then(|s| s.as_rail_script()).and_then(|e| e.instance.as_ref()) {
            return inst.program.global_names().map(str::to_string).zip(inst.globals.iter().cloned()).collect();
        }
        Vec::new()
    }

    /// A variable of the Rail Script (v2) on `node`.
    pub fn v2_var(&mut self, node: NodeId, name: &str) -> Option<v2::Val> {
        self.v2_node(node).and_then(|v| v.var(name))
    }

    /// Set a variable of the Rail Script (v2) on `node` (tools and tests);
    /// false without one of that name.
    pub fn set_v2_var(&mut self, node: NodeId, name: &str, v: v2::Val) -> bool {
        let Some(inst) = self.v2_node(node).and_then(|n| n.instance.as_ref()) else { return false };
        let Some(k) = inst.program.var(name) else { return false };
        inst.vars.borrow_mut()[k] = v;
        true
    }

    /// Set a `var` of the Rail Script on `node` while it runs.
    pub fn set_script_var(&mut self, node: NodeId, name: &str, v: Value) -> bool {
        if let Some(inst) = self.world.script_mut(node).and_then(|s| s.as_rail_script()).and_then(|e| e.instance.as_mut()) {
            if let Some(i) = inst.program.global_names().position(|g| g == name) {
                inst.globals[i] = v;
                return true;
            }
        }
        false
    }

    pub fn is_empty(&self) -> bool {
        self.world.slots.is_empty()
    }

    /// The debugger was asked to go on: the paused call continues (it may
    /// stop again at the next step). Errors are collected.
    pub fn debug_resume(&mut self, tree: &mut SceneTree, input: Option<(&InputMap, &ActionState)>) {
        let paused = |s: &mut Slot| s.script.as_mut().and_then(|s| s.as_v2()).is_some_and(|v| v.instance.as_ref().is_some_and(|i| i.debug_paused()));
        if let Some(i) = self.world.slots.iter_mut().position(paused) {
            self.run_slot(i, tree, input, &mut None, |s, ctx, _, errors| {
                if let Some(v) = s.as_v2() {
                    if let Err(e) = v.with(ctx, |i, me, api| i.resume_debug(me, api).map(|_| ())) {
                        errors.push(e);
                    }
                }
            });
        }
        // A pause whose call is gone (the node was removed): forget it.
        if v2::debug::is_paused() && !self.world.slots.iter_mut().any(paused) {
            v2::debug::reset();
        }
    }

    /// Run `ready` (once per script), then `process`, then deliver signals
    /// emitted this frame to every script. Errors are collected, not fatal.
    pub fn update(&mut self, tree: &mut SceneTree, dt: f32, input: Option<(&InputMap, &ActionState)>) {
        self.update_with(tree, dt, input, None);
    }

    /// `update` with a spawner, so `spawn_scene()` makes the new nodes at
    /// once (and scripts get them back).
    pub fn update_with(&mut self, tree: &mut SceneTree, dt: f32, input: Option<(&InputMap, &ActionState)>, mut spawner: Option<&mut dyn Spawner>) {
        self.time += dt as f64;
        self.emitted.clear();
        self.bus.signals.clear();
        // Engine signals (areas) from the last frame go out with this frame's.
        let incoming = std::mem::take(&mut self.bus.incoming);
        self.bus.signals.extend(incoming);
        self.bus.dt = dt;
        self.world.slots.retain(|s| tree.contains(s.node));
        self.world.depth = 0;
        if !self.bus.game_paused {
            self.step_tweens(tree, dt, &mut spawner);
        }
        // Input actions that changed this frame, for input(event).
        let mut edges: Vec<(&'static str, bool)> = Vec::new();
        if let Some((map, st)) = input {
            for i in 0..map.len() {
                let a = rail_input::Action(i as u8);
                if st.pressed(a) {
                    edges.push((map.name(a), true));
                } else if st.released(a) {
                    edges.push((map.name(a), false));
                }
            }
        }
        // Scenes spawned during this loop add slots at the end; they get
        // ready() and their first frame in the same loop.
        let mut i = 0;
        while i < self.world.slots.len() {
            let edges = &edges;
            self.run_slot(i, tree, input, &mut spawner, |s, ctx, ready, errors| {
                if !*ready {
                    *ready = true;
                    if let Err(e) = s.ready(ctx) {
                        errors.push(e);
                    }
                }
                for (action, pressed) in edges {
                    if let Err(e) = s.input_event(ctx, action, *pressed) {
                        errors.push(e);
                    }
                }
                if ctx.bus.game_paused {
                    if let Err(e) = s.paused(ctx, dt) {
                        errors.push(e);
                    }
                    return;
                }
                if let Err(e) = s.process(ctx, dt) {
                    errors.push(e);
                }
                if let Err(e) = s.physics(ctx, dt) {
                    errors.push(e);
                }
            });
            i += 1;
        }
        // Signals with arguments: connections first, then waiting coroutines.
        let mut k = 0;
        while k < self.bus.signals.len() {
            let (from, name, args) = self.bus.signals[k].clone();
            let targets: Vec<(NodeId, Rc<str>)> = self.bus.connections.iter().filter(|c| c.from == from && *c.signal == *name).map(|c| (c.to, c.method.clone())).collect();
            let mut i = 0;
            while i < self.world.slots.len() {
                let node = self.world.slots[i].node;
                let (targets, name, args) = (&targets, &name, &args);
                self.run_slot(i, tree, input, &mut spawner, |s, ctx, _, errors| {
                    for (to, method) in targets {
                        if *to == node {
                            match s.call_method(ctx, method, args) {
                                Ok(true) => {}
                                Ok(false) => errors.push(format!("signal '{name}' is connected to '{method}', but that node's script has no such function")),
                                Err(e) => errors.push(e),
                            }
                        }
                    }
                    if let Err(e) = s.signal_args(ctx, from, name, args) {
                        errors.push(e);
                    }
                });
                i += 1;
            }
            k += 1;
            if k > 1024 {
                self.errors.push("signal storm: more than 1024 signals in one frame".into());
                break;
            }
        }
        // Calls the engine asked for (animation events).
        let calls = std::mem::take(&mut self.bus.calls);
        for (to, method, args) in calls {
            let mut found = false;
            let mut i = 0;
            while i < self.world.slots.len() {
                if self.world.slots[i].node == to {
                    let (method, args, found) = (&method, &args, &mut found);
                    self.run_slot(i, tree, input, &mut spawner, |s, ctx, _, errors| match s.call_method(ctx, method, args) {
                        Ok(true) => *found = true,
                        Ok(false) => {}
                        Err(e) => {
                            *found = true;
                            errors.push(e);
                        }
                    });
                }
                i += 1;
            }
            if !found {
                let name = tree.get(to).map(|n| n.name.as_str().to_string()).unwrap_or_default();
                self.errors.push(format!("animation event: '{name}' has no script function '{method}'"));
            }
        }
        let mut k = 0;
        while k < self.emitted.len() {
            let (from, name) = self.emitted[k].clone();
            let mut i = 0;
            while i < self.world.slots.len() {
                let name = &name;
                self.run_slot(i, tree, input, &mut spawner, |s, ctx, _, errors| {
                    if let Err(e) = s.signal(ctx, from, name) {
                        errors.push(e);
                    }
                });
                i += 1;
            }
            k += 1;
            if k > 1024 {
                self.errors.push("signal storm: more than 1024 signals in one frame".into());
                break;
            }
        }
    }
}

fn exports_of(data: &rail_assets::Value) -> Vec<(String, rail_assets::Value)> {
    match data.get("exports") {
        Some(rail_assets::Value::Struct(_, f)) | Some(rail_assets::Value::Map(f)) => f.clone(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_scene::{NodeKind, SceneDoc};

    struct Spinner {
        speed: f32,
    }
    impl NodeScript for Spinner {
        fn process(&mut self, ctx: &mut ScriptCtx, dt: f32) -> Result<(), String> {
            let mut t = ctx.tree.local(ctx.node).ok_or("gone")?;
            t.pos.x += self.speed * dt;
            ctx.tree.set_local(ctx.node, t);
            Ok(())
        }
        fn signal(&mut self, _ctx: &mut ScriptCtx, _from: NodeId, name: &str) -> Result<(), String> {
            if name == "faster" {
                self.speed *= 2.0;
            }
            Ok(())
        }
    }

    const DOOR: &str = r#"
        var opened = false
        fn ready() { print("door ready") }
        fn process(dt) {
            if not opened and time() > 0.5 {
                opened = true
                set_pos(pos() + vec3(0, 3, 0))
                emit("faster")
            }
            set_rot_y(rot_y() + dt)
        }
    "#;

    #[test]
    fn plugins_and_rail_script_from_a_scene_file() {
        let src = r#"Scene(name: "s", nodes: [
            (name: "root", kind: Node3D),
            (name: "spinner", kind: Node3D, data: Script(plugin: "Spinner")),
            (name: "door", kind: Node3D, data: Script(file: "door.rail")),
            (name: "plain", kind: Node3D),
        ])"#;
        let mut lib = rail_scene::MeshLibrary::new(".");
        let mut store = rail_render_store();
        let doc = SceneDoc::parse(src, &mut lib.bind(&mut store)).unwrap();
        let mut tree = SceneTree::new(16);
        let root = tree.root();
        let ids = doc.instantiate(&mut tree, root).unwrap();
        let mut host = ScriptHost::new();
        host.register("Spinner", || Box::new(Spinner { speed: 1.0 }));
        let n = host.attach_from_scene(&doc, &ids, &mut |f| if f == "door.rail" { Ok(DOOR.to_string()) } else { Err("no file".into()) }).unwrap();
        assert_eq!(n, 2);
        for _ in 0..60 {
            host.update(&mut tree, 1.0 / 60.0, None);
        }
        assert!(host.errors.is_empty(), "{:?}", host.errors);
        assert_eq!(host.log, vec!["[door] door ready"]);
        let door = tree.local(ids[2]).unwrap();
        assert_eq!(door.pos.y, 3.0);
        assert!((yaw_of(door.rot) - 1.0).abs() < 0.02);
        // Spinner: 0.5 s at speed 1, then doubled by the door's signal.
        let x = tree.local(ids[1]).unwrap().pos.x;
        assert!((x - 1.5).abs() < 0.05, "spinner x {x}");
        assert!(matches!(tree.get(ids[3]).unwrap().kind, NodeKind::Node3D));

        // Hot reload: new source, state restarts, ready runs again.
        let swapped = host.reload_program("door.rail", "fn ready() { print(\"v2\") }").unwrap();
        assert_eq!(swapped, 1);
        host.update(&mut tree, 1.0 / 60.0, None);
        assert_eq!(host.log.last().unwrap(), "[door] v2");
        // Bad reload keeps the old program and reports the error.
        assert!(host.reload_program("door.rail", "fn ready( {").unwrap_err().contains("door.rail"));
    }

    #[test]
    fn script_errors_are_collected_not_fatal() {
        let mut tree = SceneTree::new(4);
        let root = tree.root();
        let n = tree.add(root, "n", NodeKind::Node3D, Transform::IDENTITY).unwrap();
        let mut host = ScriptHost::new();
        let p = host.program("bad", "fn process(dt) { set_pos(1) }").unwrap();
        host.attach_rail_script(n, p);
        host.update(&mut tree, 0.016, None);
        assert_eq!(host.errors.len(), 1);
        assert!(host.errors[0].contains("set_pos") && host.errors[0].contains("vec3"), "{}", host.errors[0]);
        assert!(host.attach_plugin(n, "Nope").is_err());
        assert!(host.program("x", "fn a() { nope() }").is_err());
    }

    fn rail_render_store() -> rail_render::MeshStore {
        rail_render::MeshStore::new()
    }
}

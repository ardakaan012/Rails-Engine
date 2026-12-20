//! The script debugger: breakpoints, stepping and what a paused script
//! shows (call stack, variables).
//!
//! Breakpoints and step requests live in a per-thread [`Debugger`]: the
//! editor sets them and the VM, running on the same thread (the Game tab),
//! checks them each time execution reaches a new line. A hit parks the
//! fiber (like `await`) and records a [`Paused`] picture; the game stops
//! stepping until the editor asks to continue or step.

use super::compile::Program;
use super::value::Val;
use rail_scene::NodeId;
use std::cell::RefCell;

/// Calls, innermost last: (function, file, line).
pub type Stack = Vec<(String, String, u32)>;
/// Variables: (name, value as text).
pub type Vars = Vec<(String, String)>;

/// How to go on from a pause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Run until the next breakpoint.
    Continue,
    /// Stop at the next line of this function (or its caller).
    Over,
    /// Stop at the next line run anywhere (inside calls too).
    Into,
    /// Stop when this function has returned.
    Out,
}

/// A paused script, as the editor shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paused {
    pub file: String,
    pub line: u32,
    pub node: Option<NodeId>,
    /// Innermost last: (function, file, line).
    pub stack: Vec<(String, String, u32)>,
    /// The paused function's local variables: (name, value).
    pub locals: Vec<(String, String)>,
    /// The script's own variables: (name, value).
    pub members: Vec<(String, String)>,
    /// Stopped by a breakpoint (else by a step).
    pub at_breakpoint: bool,
}

#[derive(Default)]
pub struct Debugger {
    /// Breakpoints: (file, line).
    pub breakpoints: Vec<(String, u32)>,
    /// Where execution is stopped (None: running).
    pub paused: Option<Paused>,
    /// Asked by the editor while paused; taken by the engine.
    pub resume: Option<Step>,
    /// After a resume: stop again here (step), at call depth (frames).
    armed: Option<(Step, usize, String, u32)>,
}

thread_local! {
    static DEBUGGER: RefCell<Debugger> = RefCell::new(Debugger::default());
}

/// Run `f` with this thread's debugger.
pub fn with<T>(f: impl FnOnce(&mut Debugger) -> T) -> T {
    DEBUGGER.with(|d| f(&mut d.borrow_mut()))
}

/// Is anything set that the VM must check (a breakpoint or a step)?
pub fn active() -> bool {
    DEBUGGER.with(|d| {
        let d = d.borrow();
        !d.breakpoints.is_empty() || d.armed.is_some()
    })
}

pub fn set_breakpoints(list: Vec<(String, u32)>) {
    with(|d| d.breakpoints = list);
}

pub fn paused() -> Option<Paused> {
    with(|d| d.paused.clone())
}

pub fn is_paused() -> bool {
    with(|d| d.paused.is_some())
}

/// The editor asks to go on (`Continue`) or step.
pub fn request(step: Step) {
    with(|d| {
        if d.paused.is_some() {
            d.resume = Some(step);
        }
    });
}

/// Forget a pause and any step (the game stopped or reloaded).
pub fn reset() {
    with(|d| {
        d.paused = None;
        d.resume = None;
        d.armed = None;
    });
}

/// The engine resumes a paused fiber: arm the step it should stop at.
pub(crate) fn begin_resume(depth: usize) -> Option<Step> {
    with(|d| {
        let step = d.resume.take()?;
        let p = d.paused.take()?;
        d.armed = match step {
            Step::Continue => None,
            s => Some((s, depth, p.file, p.line)),
        };
        // The line it stopped on must not stop it again at once.
        Some(step)
    })
}

/// The VM reached a new line: stop here? `depth` = frames on the fiber.
pub(crate) fn should_break(file: &str, line: u32, depth: usize, resumed_at: Option<(usize, u32)>) -> Option<bool> {
    with(|d| {
        if let Some((step, at_depth, ref f, l)) = d.armed {
            let moved = !(f == file && l == line && depth == at_depth);
            let hit = match step {
                Step::Into => moved,
                Step::Over => moved && depth <= at_depth,
                Step::Out => depth < at_depth,
                Step::Continue => false,
            };
            if hit {
                d.armed = None;
                return Some(false);
            }
        }
        if resumed_at == Some((depth, line)) {
            return None;
        }
        d.breakpoints.iter().any(|(f, l)| *l == line && f == file).then_some(true)
    })
}

/// A function returned to depth `depth`: a step out of it stops at the
/// caller's next line; a step over the last line of a function too.
pub(crate) fn returned(depth: usize) {
    with(|d| {
        if let Some((Step::Out | Step::Over, at, ..)) = &mut d.armed {
            if depth < *at {
                *at = depth;
                if let Some(a) = d.armed.as_mut() {
                    a.0 = Step::Into;
                }
            }
        }
    });
}

/// Record where a fiber stopped.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record(prog: &Program, node: NodeId, line: u32, at_breakpoint: bool, stack: Vec<(String, String, u32)>, locals: Vec<(String, String)>, vars: &[Val]) {
    let members = prog.vars.iter().zip(vars).map(|(v, x)| (v.name.clone(), show(x))).collect();
    with(|d| {
        d.paused = Some(Paused { file: prog.file.to_string(), line, node: Some(node), stack, locals, members, at_breakpoint });
    });
}

/// A value as the debugger shows it (long ones cut).
pub fn show(v: &Val) -> String {
    let mut s = format!("{v}");
    if s.len() > 200 {
        let mut end = 200;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
        s.push('…');
    }
    s
}

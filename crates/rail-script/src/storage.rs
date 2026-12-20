//! Game files: `user://` (the game's save folder, read and write) and
//! `res://` (the game's own files, read only).
//!
//! `user://` is a folder of the game's own in the system's place for
//! application data:
//!
//! | System  | Folder                                        |
//! |---------|-----------------------------------------------|
//! | Windows | `%APPDATA%\<folder>\`                         |
//! | Linux   | `$XDG_DATA_HOME/<folder>/` (`~/.local/share`) |
//! | macOS   | `~/Library/Application Support/<folder>/`     |
//!
//! `<folder>` is the project's `user_dir:` or else its name. Paths cannot
//! leave these folders (no `..`, no drive or absolute paths). Writes go to
//! a temporary file first and then replace the old one, so a crash while
//! saving never leaves a half-written save.
//!
//! Values are saved as RON text, readable and fixable by hand:
//! numbers (whole floats as `Float(2)`, so they come back as floats),
//! text, `true`/`false`, `()` for null, lists, `{"key": value}` for
//! dictionaries with text keys (`Dict([(key, value), ..])` for others),
//! `Vec2(x, y)`, `Vec3(x, y, z)` and `Color(r, g, b, a)`.

use crate::v2::Val;
use rail_assets::{parse_ron, to_ron, Value};
use rail_math::{Vec2, Vec3};
use std::path::{Path, PathBuf};

/// Files larger than this are not read (a save is small; this is a guard
/// against reading something that is not one).
pub const MAX_FILE: u64 = 64 << 20;

/// Where `res://` and `user://` point.
#[derive(Clone, Debug, PartialEq)]
pub struct Storage {
    res: PathBuf,
    user: Option<PathBuf>,
}

impl Default for Storage {
    fn default() -> Self {
        Storage { res: PathBuf::from("."), user: None }
    }
}

/// The system's folder for application data (see the module docs).
pub fn data_root() -> Option<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(windows) {
        var("APPDATA").or_else(|| var("USERPROFILE").map(|h| h.join("AppData").join("Roaming")))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library").join("Application Support"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local").join("share")))
    }
}

/// A folder name made safe for every system ("My Game: 2" → "My Game_ 2").
pub fn folder_name(name: &str) -> String {
    let s: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') { c } else { '_' }).collect();
    let s = s.trim().trim_matches('.').trim();
    if s.is_empty() {
        "Rail game".into()
    } else {
        s.chars().take(64).collect()
    }
}

/// The `user://` folder of a game whose save folder name is `name`.
pub fn user_folder(name: &str) -> Option<PathBuf> {
    data_root().map(|r| r.join(folder_name(name)))
}

impl Storage {
    /// `res`: the game's folder. `user`: its save folder (None: saving is
    /// not set up, e.g. a scene run without a project).
    pub fn new(res: impl Into<PathBuf>, user: Option<PathBuf>) -> Storage {
        Storage { res: res.into(), user }
    }

    pub fn res_dir(&self) -> &Path {
        &self.res
    }

    pub fn user_dir(&self) -> Option<&Path> {
        self.user.as_deref()
    }

    /// The real path of `user://...` or `res://...`. `write`: refuse `res://`.
    pub fn resolve(&self, path: &str, write: bool) -> Result<PathBuf, String> {
        let (root, rest) = if let Some(r) = path.strip_prefix("user://") {
            (self.user.as_deref().ok_or_else(|| format!("{path}: user:// is not set up (run the game from its project, which names the save folder)"))?, r)
        } else if let Some(r) = path.strip_prefix("res://") {
            if write {
                return Err(format!("{path}: res:// is the game's own files and cannot be written; save to user:// instead"));
            }
            (self.res.as_path(), r)
        } else {
            return Err(format!("\"{path}\": paths start with user:// (saves) or res:// (the game's files), like \"user://save.ron\""));
        };
        let mut out = root.to_path_buf();
        for part in rest.split(['/', '\\']).filter(|p| !p.is_empty()) {
            if part == ".." || part == "." || part.contains(':') || part.contains('\0') {
                return Err(format!("{path}: '{part}' is not allowed in a path (files stay inside the game's folders)"));
            }
            out.push(part);
        }
        Ok(out)
    }

    /// Write text, replacing the file in one step (see the module docs).
    pub fn write_text(&self, path: &str, text: &str) -> Result<(), String> {
        let p = self.resolve(path, true)?;
        if rest_is_empty(path) {
            return Err(format!("{path}: give a file name, like user://save.ron"));
        }
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{path}: {e}"))?;
        }
        let mut tmp = p.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text).map_err(|e| format!("{path}: {e}"))?;
        std::fs::rename(&tmp, &p).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{path}: {e}")
        })
    }

    /// Read a text file; `Ok(None)` when it does not exist.
    pub fn read_text(&self, path: &str) -> Result<Option<String>, String> {
        let p = self.resolve(path, false)?;
        let meta = match std::fs::metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{path}: {e}")),
        };
        if meta.is_dir() {
            return Err(format!("{path} is a folder"));
        }
        if meta.len() > MAX_FILE {
            return Err(format!("{path} is too large to be a save ({} MB)", meta.len() >> 20));
        }
        std::fs::read_to_string(&p).map(Some).map_err(|e| format!("{path}: {e}"))
    }

    pub fn exists(&self, path: &str) -> Result<bool, String> {
        Ok(self.resolve(path, false)?.exists())
    }

    /// Delete a `user://` file (or empty folder); `Ok(false)` if not there.
    pub fn remove(&self, path: &str) -> Result<bool, String> {
        let p = self.resolve(path, true)?;
        if rest_is_empty(path) {
            return Err(format!("{path}: the save folder itself cannot be removed"));
        }
        let r = if p.is_dir() { std::fs::remove_dir(&p) } else { std::fs::remove_file(&p) };
        match r {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("{path}: {e}")),
        }
    }

    /// Names in a folder, sorted; folders end with `/`. Empty when the
    /// folder does not exist.
    pub fn list(&self, dir: &str) -> Result<Vec<String>, String> {
        let p = self.resolve(dir, false)?;
        let rd = match std::fs::read_dir(&p) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("{dir}: {e}")),
        };
        let mut out: Vec<String> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                // Half-written files of a save in progress are not listed.
                if name.ends_with(".tmp") {
                    return None;
                }
                Some(if e.path().is_dir() { format!("{name}/") } else { name })
            })
            .collect();
        out.sort();
        Ok(out)
    }

    /// Save a script value as RON text.
    pub fn write_val(&self, path: &str, v: &Val) -> Result<(), String> {
        let text = to_ron(&to_save(v).map_err(|e| format!("{path}: {e}"))?);
        self.write_text(path, &text)
    }

    /// Read a saved value; `Ok(None)` when the file does not exist.
    pub fn read_val(&self, path: &str) -> Result<Option<Val>, String> {
        let Some(text) = self.read_text(path)? else { return Ok(None) };
        let v = parse_ron(&text).map_err(|e| format!("{path}: {e}"))?;
        from_save(&v).map(Some).map_err(|e| format!("{path}: {e}"))
    }
}

fn rest_is_empty(path: &str) -> bool {
    let rest = path.strip_prefix("user://").or_else(|| path.strip_prefix("res://")).unwrap_or(path);
    rest.split(['/', '\\']).all(|p| p.is_empty())
}

fn nums(v: &[f64]) -> Value {
    Value::Tuple(None, v.iter().map(|x| Value::Num(*x)).collect())
}

fn named(name: &str, v: &[f32]) -> Value {
    match nums(&v.iter().map(|x| *x as f64).collect::<Vec<_>>()) {
        Value::Tuple(_, items) => Value::Tuple(Some(name.into()), items),
        other => other,
    }
}

/// A script value as save-file data (see the module docs).
pub fn to_save(v: &Val) -> Result<Value, String> {
    to_save_at(v, 0)
}

fn to_save_at(v: &Val, depth: usize) -> Result<Value, String> {
    if depth > 64 {
        return Err("the value is nested too deep (or contains itself)".into());
    }
    let finite = |x: f64| if x.is_finite() { Ok(x) } else { Err(format!("{x} cannot be saved (not a finite number)")) };
    Ok(match v {
        Val::Null => Value::Unit,
        Val::Bool(b) => Value::Bool(*b),
        Val::Int(i) => Value::Num(*i as f64),
        Val::Float(f) => {
            let f = finite(*f)?;
            if f.fract() == 0.0 {
                Value::Tuple(Some("Float".into()), vec![Value::Num(f)])
            } else {
                Value::Num(f)
            }
        }
        Val::Str(s) => Value::Str(s.to_string()),
        Val::Vec2(p) => named("Vec2", &[p.x, p.y]),
        Val::Vec3(p) => named("Vec3", &[p.x, p.y, p.z]),
        Val::Color(c) => named("Color", c),
        Val::Array(a) => Value::List(a.borrow().iter().map(|x| to_save_at(x, depth + 1)).collect::<Result<_, _>>()?),
        Val::Dict(d) => {
            let d = d.borrow();
            if d.iter().all(|(k, _)| matches!(k, Val::Str(_))) {
                Value::Map(d.iter().map(|(k, x)| Ok((k.to_text(), to_save_at(x, depth + 1)?))).collect::<Result<_, String>>()?)
            } else {
                let pairs = d.iter().map(|(k, x)| Ok(Value::Tuple(None, vec![to_save_at(k, depth + 1)?, to_save_at(x, depth + 1)?]))).collect::<Result<_, String>>()?;
                Value::Tuple(Some("Dict".into()), vec![Value::List(pairs)])
            }
        }
        Val::Node(_) => return Err("a node cannot be saved (save its name or what you need of it)".into()),
        Val::Signal(..) => return Err("a signal cannot be saved".into()),
    })
}

/// Save-file data back to a script value.
pub fn from_save(v: &Value) -> Result<Val, String> {
    let floats = |items: &[Value], n: usize, what: &str| -> Result<Vec<f32>, String> {
        let f: Option<Vec<f32>> = items.iter().map(|x| x.as_f32()).collect();
        match f {
            Some(f) if f.len() == n => Ok(f),
            _ => Err(format!("{what}(..) needs {n} numbers")),
        }
    };
    Ok(match v {
        Value::Unit => Val::Null,
        Value::Bool(b) => Val::Bool(*b),
        Value::Num(n) if n.fract() == 0.0 && n.abs() < 9.0e15 => Val::Int(*n as i64),
        Value::Num(n) => Val::Float(*n),
        Value::Str(s) => Val::str(s),
        Value::Ident(i) if i == "null" || i == "None" => Val::Null,
        Value::Ident(i) => return Err(format!("unknown word '{i}' (text needs quotes)")),
        Value::List(items) => Val::array(items.iter().map(from_save).collect::<Result<_, _>>()?),
        Value::Map(m) => Val::dict(m.iter().map(|(k, x)| Ok((Val::str(k), from_save(x)?))).collect::<Result<_, String>>()?),
        Value::Struct(None, m) => Val::dict(m.iter().map(|(k, x)| Ok((Val::str(k), from_save(x)?))).collect::<Result<_, String>>()?),
        Value::Tuple(Some(name), items) => match name.as_str() {
            "Float" => Val::Float(items.first().and_then(|x| x.as_f64()).ok_or("Float(..) needs a number")?),
            "Vec2" => {
                let f = floats(items, 2, "Vec2")?;
                Val::Vec2(Vec2::new(f[0], f[1]))
            }
            "Vec3" => {
                let f = floats(items, 3, "Vec3")?;
                Val::Vec3(Vec3::new(f[0], f[1], f[2]))
            }
            "Color" => {
                let mut f = floats(items, items.len().clamp(3, 4), "Color")?;
                if f.len() == 3 {
                    f.push(1.0);
                }
                Val::Color([f[0], f[1], f[2], f[3]])
            }
            "Dict" => {
                let pairs = items.first().map(|l| l.items()).unwrap_or(&[]);
                let mut out = Vec::with_capacity(pairs.len());
                for p in pairs {
                    match p {
                        Value::Tuple(None, kv) if kv.len() == 2 => out.push((from_save(&kv[0])?, from_save(&kv[1])?)),
                        _ => return Err("Dict([..]) holds (key, value) pairs".into()),
                    }
                }
                Val::dict(out)
            }
            other => return Err(format!("unknown value {other}(..)")),
        },
        Value::Tuple(None, items) => Val::array(items.iter().map(from_save).collect::<Result<_, _>>()?),
        Value::Struct(Some(name), _) => return Err(format!("unknown value {name}(..)")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rail-storage-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn values_round_trip_exactly() {
        let inner = Val::dict(vec![(Val::str("hp"), Val::Float(100.0)), (Val::str("speed"), Val::Float(2.5))]);
        let v = Val::dict(vec![
            (Val::str("version"), Val::Int(3)),
            (Val::str("name"), Val::str("Arda \"the\" brave\nline 2")),
            (Val::str("pos"), Val::Vec3(Vec3::new(1.5, -2.0, 0.25))),
            (Val::str("aim"), Val::Vec2(Vec2::new(0.1, 7.0))),
            (Val::str("tint"), Val::Color([1.0, 0.5, 0.25, 1.0])),
            (Val::str("items"), Val::array(vec![Val::Int(1), Val::str("key"), Val::Null, Val::Bool(true)])),
            (Val::str("stats"), inner),
            (Val::str("big"), Val::Int(-123_456_789_012)),
        ]);
        let text = to_ron(&to_save(&v).unwrap());
        let back = from_save(&parse_ron(&text).unwrap()).unwrap();
        assert_eq!(back.to_text(), v.to_text(), "{text}");
        // Whole floats stay floats, ints stay ints.
        let Val::Dict(d) = &back else { panic!() };
        let d = d.borrow();
        let get = |k: &str| d.iter().find(|(x, _)| x.as_str() == Some(k)).unwrap().1.clone();
        assert!(matches!(get("version"), Val::Int(3)));
        let Val::Dict(s) = get("stats") else { panic!() };
        assert!(matches!(s.borrow()[0].1, Val::Float(f) if f == 100.0));
        assert!(text.contains("Float(100)") && text.contains("Vec3(1.5, -2, 0.25)"), "{text}");

        // Other keys than text.
        let odd = Val::dict(vec![(Val::Int(1), Val::str("one")), (Val::Vec2(Vec2::new(1.0, 2.0)), Val::Bool(false))]);
        let text = to_ron(&to_save(&odd).unwrap());
        assert_eq!(from_save(&parse_ron(&text).unwrap()).unwrap().to_text(), odd.to_text(), "{text}");

        assert!(to_save(&Val::Node(rail_scene::SceneTree::new(4).root())).unwrap_err().contains("node"));
        assert!(to_save(&Val::Float(f64::NAN)).is_err());
        let a = Val::array(Vec::new());
        if let Val::Array(x) = &a {
            x.borrow_mut().push(a.clone());
        }
        assert!(to_save(&a).unwrap_err().contains("deep"), "a list inside itself");
        if let Val::Array(x) = &a {
            x.borrow_mut().clear(); // break the cycle
        }
    }

    #[test]
    fn files_stay_inside_and_writes_replace() {
        let dir = tmp("files");
        let st = Storage::new(dir.join("game"), Some(dir.join("user")));
        std::fs::create_dir_all(dir.join("game/data")).unwrap();
        std::fs::write(dir.join("game/data/levels.ron"), "[1, 2, 3]").unwrap();

        assert_eq!(st.read_val("res://data/levels.ron").unwrap().unwrap().to_text(), "[1, 2, 3]");
        assert!(st.write_text("res://data/levels.ron", "x").unwrap_err().contains("cannot be written"));
        for bad in ["user://../x.ron", "user://a/../../x", "user://C:/x", "save.ron", "C:\\x.ron", "/etc/passwd", "user://"] {
            assert!(st.write_text(bad, "x").is_err(), "{bad}");
        }
        assert!(st.read_text("res://../secret").is_err());

        assert!(st.read_val("user://save.ron").unwrap().is_none(), "no save yet");
        assert_eq!(st.list("user://slots").unwrap(), Vec::<String>::new());
        let v = Val::dict(vec![(Val::str("coins"), Val::Int(5))]);
        st.write_val("user://slots/1.ron", &v).unwrap();
        st.write_val("user://slots/2.ron", &v).unwrap();
        st.write_text("user://settings.ron", "(volume: 0.5)").unwrap();
        assert!(dir.join("user/slots/1.ron").is_file(), "folders are made as needed");
        assert_eq!(st.list("user://").unwrap(), vec!["settings.ron".to_string(), "slots/".to_string()]);
        assert_eq!(st.list("user://slots").unwrap(), vec!["1.ron".to_string(), "2.ron".to_string()]);
        // Overwrite: the new content, no temporary file left.
        st.write_val("user://slots/1.ron", &Val::Int(7)).unwrap();
        assert_eq!(st.read_val("user://slots/1.ron").unwrap().unwrap().to_text(), "7");
        assert!(!dir.join("user/slots/1.ron.tmp").exists());
        // A struct written by hand reads as a dictionary.
        assert_eq!(st.read_val("user://settings.ron").unwrap().unwrap().to_text(), Val::dict(vec![(Val::str("volume"), Val::Float(0.5))]).to_text());
        assert!(st.exists("user://slots/2.ron").unwrap() && st.remove("user://slots/2.ron").unwrap());
        assert!(!st.remove("user://slots/2.ron").unwrap());
        assert!(st.remove("user://").is_err());
        std::fs::write(dir.join("user/broken.ron"), "(coins: ").unwrap();
        assert!(st.read_val("user://broken.ron").is_err());

        // No save folder: a clear error.
        let none = Storage::new(&dir, None);
        assert!(none.write_text("user://x.ron", "1").unwrap_err().contains("not set up"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_names_are_safe() {
        assert_eq!(folder_name("My Game: Part 2"), "My Game_ Part 2");
        assert_eq!(folder_name("../.."), "_");
        assert_eq!(folder_name("  "), "Rail game");
        assert_eq!(folder_name("Oyunum ğüş"), "Oyunum ğüş");
    }
}

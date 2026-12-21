//! Read and write binary glTF (.glb): the JSON as a `Value`, the BIN chunk
//! as bytes, and helpers for accessors.

use rail_assets::Value;

pub struct Glb {
    pub json: Value,
    pub bin: Vec<u8>,
}

impl Glb {
    pub fn read(path: &str) -> Result<Glb, String> {
        let d = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        if d.len() < 20 || &d[0..4] != b"glTF" {
            return Err(format!("{path}: not a .glb file"));
        }
        let u32_at = |o: usize| u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]) as usize;
        let jl = u32_at(12);
        let json = rail_assets::parse_json(&d[20..20 + jl]).map_err(|e| format!("{path}: JSON: {e:?}"))?;
        let off = 20 + jl;
        let bin = if d.len() >= off + 8 { d[off + 8..off + 8 + u32_at(off)].to_vec() } else { Vec::new() };
        Ok(Glb { json, bin })
    }

    pub fn write(&self, path: &str) -> Result<(), String> {
        let mut js = String::new();
        write_json(&mut js, &self.json);
        let mut js = js.into_bytes();
        while js.len() % 4 != 0 {
            js.push(b' ');
        }
        let mut bin = self.bin.clone();
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let mut out = Vec::with_capacity(28 + js.len() + bin.len());
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&((12 + 8 + js.len() + 8 + bin.len()) as u32).to_le_bytes());
        out.extend_from_slice(&(js.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&js);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        std::fs::write(path, out).map_err(|e| format!("{path}: {e}"))
    }

    pub fn list(&self, key: &str) -> &[Value] {
        self.json.get(key).map_or(&[], |v| v.items())
    }

    /// Where accessor `i`'s elements are: (byte offset, stride, component
    /// type, components, count).
    pub fn layout(&self, i: usize) -> Result<(usize, usize, u32, usize, usize), String> {
        let a = self.list("accessors").get(i).ok_or("bad accessor")?;
        let bv = self.list("bufferViews").get(a.get("bufferView").and_then(|v| v.as_usize()).ok_or("accessor without bufferView")?).ok_or("bad bufferView")?;
        let ct = a.get("componentType").and_then(|v| v.as_u32()).ok_or("componentType")?;
        let n = match a.get("type").and_then(|v| v.as_str()) {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            Some("MAT4") => 16,
            t => return Err(format!("accessor type {t:?}")),
        };
        let size = match ct {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            _ => 4,
        };
        let off = bv.get("byteOffset").and_then(|v| v.as_usize()).unwrap_or(0) + a.get("byteOffset").and_then(|v| v.as_usize()).unwrap_or(0);
        let stride = bv.get("byteStride").and_then(|v| v.as_usize()).filter(|s| *s > 0).unwrap_or(size * n);
        Ok((off, stride, ct, n, a.get("count").and_then(|v| v.as_usize()).unwrap_or(0)))
    }

    /// Accessor `i` as numbers (normalized integers stay raw), `n` per element.
    pub fn read_acc(&self, i: usize) -> Result<(Vec<f64>, usize), String> {
        let (off, stride, ct, n, count) = self.layout(i)?;
        let mut out = Vec::with_capacity(count * n);
        for e in 0..count {
            for c in 0..n {
                out.push(self.comp(off + e * stride, ct, c));
            }
        }
        Ok((out, n))
    }

    fn comp(&self, at: usize, ct: u32, c: usize) -> f64 {
        let b = &self.bin;
        match ct {
            5120 => b[at + c] as i8 as f64,
            5121 => b[at + c] as f64,
            5122 => i16::from_le_bytes([b[at + 2 * c], b[at + 2 * c + 1]]) as f64,
            5123 => u16::from_le_bytes([b[at + 2 * c], b[at + 2 * c + 1]]) as f64,
            5125 => u32::from_le_bytes([b[at + 4 * c], b[at + 4 * c + 1], b[at + 4 * c + 2], b[at + 4 * c + 3]]) as f64,
            _ => f32::from_le_bytes([b[at + 4 * c], b[at + 4 * c + 1], b[at + 4 * c + 2], b[at + 4 * c + 3]]) as f64,
        }
    }

    /// Write element `e` of accessor `i` (same component type as stored).
    pub fn write_elem(&mut self, i: usize, e: usize, vals: &[f64]) -> Result<(), String> {
        let (off, stride, ct, n, _) = self.layout(i)?;
        let at = off + e * stride;
        for (c, &v) in vals.iter().enumerate().take(n) {
            match ct {
                5121 => self.bin[at + c] = v.round().clamp(0.0, 255.0) as u8,
                5123 => self.bin[at + 2 * c..at + 2 * c + 2].copy_from_slice(&(v.round().clamp(0.0, 65535.0) as u16).to_le_bytes()),
                5125 => self.bin[at + 4 * c..at + 4 * c + 4].copy_from_slice(&(v.round().max(0.0) as u32).to_le_bytes()),
                5126 => self.bin[at + 4 * c..at + 4 * c + 4].copy_from_slice(&(v as f32).to_le_bytes()),
                _ => return Err(format!("cannot write component type {ct}")),
            }
        }
        Ok(())
    }

    /// Add raw bytes as a new bufferView (4-byte aligned); its index.
    pub fn add_view(&mut self, bytes: &[u8]) -> usize {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        let off = self.bin.len();
        self.bin.extend_from_slice(bytes);
        let v = Value::Map(vec![("buffer".into(), Value::num(0)), ("byteOffset".into(), Value::num(off as f64)), ("byteLength".into(), Value::num(bytes.len() as f64))]);
        let n = push(&mut self.json, "bufferViews", v);
        if let Some(Value::Map(b)) = list_mut(&mut self.json, "buffers").and_then(|l| l.first_mut()) {
            set(b, "byteLength", Value::num(self.bin.len() as f64));
        }
        n
    }

    /// Add float data as a new accessor; its index.
    pub fn add_floats(&mut self, vals: &[f32], ty: &str) -> usize {
        let bytes: Vec<u8> = vals.iter().flat_map(|v| v.to_le_bytes()).collect();
        let per = match ty {
            "VEC3" => 3,
            "VEC4" => 4,
            "MAT4" => 16,
            _ => 1,
        };
        let view = self.add_view(&bytes);
        let a = Value::Map(vec![
            ("bufferView".into(), Value::num(view as f64)),
            ("componentType".into(), Value::num(5126)),
            ("count".into(), Value::num((vals.len() / per) as f64)),
            ("type".into(), Value::str(ty)),
        ]);
        push(&mut self.json, "accessors", a)
    }
}

/// The list under `key` of a JSON object.
pub fn list_mut<'a>(v: &'a mut Value, key: &str) -> Option<&'a mut Vec<Value>> {
    match v {
        Value::Map(f) => f.iter_mut().find(|(k, _)| k == key).and_then(|(_, v)| match v {
            Value::List(l) => Some(l),
            _ => None,
        }),
        _ => None,
    }
}

/// Append to the list under `key` (made if missing); the new index.
pub fn push(v: &mut Value, key: &str, item: Value) -> usize {
    if list_mut(v, key).is_none() {
        if let Value::Map(f) = v {
            f.push((key.to_string(), Value::List(Vec::new())));
        }
    }
    let l = list_mut(v, key).expect("list made above");
    l.push(item);
    l.len() - 1
}

pub fn set(f: &mut Vec<(String, Value)>, key: &str, v: Value) {
    match f.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = v,
        None => f.push((key.to_string(), v)),
    }
}

/// JSON text of a value (objects from `Map`/`Struct`, arrays from lists).
pub fn write_json(s: &mut String, v: &Value) {
    use std::fmt::Write as _;
    match v {
        Value::Unit => s.push_str("null"),
        Value::Bool(b) => s.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) => {
            if n.fract() == 0.0 && n.abs() < 1e15 {
                let _ = write!(s, "{}", *n as i64);
            } else {
                let _ = write!(s, "{n}");
            }
        }
        Value::Str(t) | Value::Ident(t) => {
            s.push('"');
            for c in t.chars() {
                match c {
                    '"' => s.push_str("\\\""),
                    '\\' => s.push_str("\\\\"),
                    '\n' => s.push_str("\\n"),
                    c if (c as u32) < 0x20 => {
                        let _ = write!(s, "\\u{:04x}", c as u32);
                    }
                    c => s.push(c),
                }
            }
            s.push('"');
        }
        Value::List(l) | Value::Tuple(_, l) => {
            s.push('[');
            for (i, x) in l.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                write_json(s, x);
            }
            s.push(']');
        }
        Value::Map(f) | Value::Struct(_, f) => {
            s.push('{');
            for (i, (k, x)) in f.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                write_json(s, &Value::Str(k.clone()));
                s.push(':');
                write_json(s, x);
            }
            s.push('}');
        }
    }
}

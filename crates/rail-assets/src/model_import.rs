//! Model import settings, kept next to the model in `<model>.import`
//! (like an image's): its size and which way is up. The model file itself
//! is never changed.
//!
//! ```text
//! ModelImport(scale: 0.01, up: Z)
//! ```
//!
//! `scale` multiplies the whole model (a model made in centimeters: 0.01).
//! `up: Z` turns a model made with Z up (3ds Max, some exporters) so its up
//! is Rail's +Y. Skinned models are turned and scaled above their skeleton,
//! so the bones, their animations and the parts that do not move all fit.

use crate::value::Value;
use rail_math::{Mat4, Quat, Vec3};
use rail_render::Mesh;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpAxis {
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelImport {
    pub scale: f32,
    pub up: UpAxis,
}

impl Default for ModelImport {
    fn default() -> Self {
        Self { scale: 1.0, up: UpAxis::Y }
    }
}

/// `<model path>.import`
pub fn sidecar_path(model_path: &str) -> String {
    format!("{model_path}.import")
}

impl ModelImport {
    pub fn is_default(&self) -> bool {
        *self == ModelImport::default()
    }

    pub fn parse(src: &str) -> Result<ModelImport, String> {
        let v = crate::parse_ron(src).map_err(|e| e.to_string())?;
        if v.name() != Some("ModelImport") {
            return Err("a model import file must contain ModelImport(..)".into());
        }
        let d = ModelImport::default();
        let scale = match v.get("scale") {
            None => d.scale,
            Some(s) => s.as_f32().filter(|x| x.is_finite() && *x > 0.0).ok_or("scale must be a number above 0")?,
        };
        let up = match v.get("up").and_then(|u| u.as_ident().or_else(|| u.as_str())) {
            None => d.up,
            Some("Y" | "y") => UpAxis::Y,
            Some("Z" | "z") => UpAxis::Z,
            Some(o) => return Err(format!("unknown up axis '{o}' (Y or Z)")),
        };
        Ok(ModelImport { scale, up })
    }

    pub fn to_ron(&self) -> String {
        crate::to_ron(&Value::st("ModelImport", vec![("scale", Value::num(self.scale)), ("up", Value::ident(if self.up == UpAxis::Z { "Z" } else { "Y" }))]))
    }

    /// Settings for a model file: its `.import` file, or the defaults.
    pub fn read(model_path: &str) -> Result<ModelImport, String> {
        match std::fs::read_to_string(sidecar_path(model_path)) {
            Ok(src) => ModelImport::parse(&src).map_err(|e| format!("{}: {e}", sidecar_path(model_path))),
            Err(_) => Ok(ModelImport::default()),
        }
    }

    /// Write the settings; the defaults remove the file.
    pub fn write(&self, model_path: &str) -> Result<(), String> {
        let p = sidecar_path(model_path);
        if self.is_default() {
            let _ = std::fs::remove_file(&p);
            return Ok(());
        }
        std::fs::write(&p, self.to_ron()).map_err(|e| format!("{p}: {e}"))
    }

    /// The transform the settings stand for.
    pub fn matrix(&self) -> Mat4 {
        let turn = match self.up {
            UpAxis::Y => Quat::IDENTITY,
            // Z up → Y up: -90° about X (+Z goes to +Y, +Y to -Z).
            UpAxis::Z => Quat::from_axis_angle(Vec3::X, -std::f32::consts::FRAC_PI_2),
        };
        Mat4::from_trs(Vec3::ZERO, turn, Vec3::splat(self.scale))
    }

    /// Apply to a plain mesh (OBJ, or a model without a skeleton).
    pub fn apply_mesh(&self, mesh: &mut Mesh) {
        if self.is_default() {
            return;
        }
        let m = self.matrix();
        for (i, v) in mesh.vertices.iter_mut().enumerate() {
            // Skinned vertices are moved by their bones (see `apply_model`).
            if mesh.skin.get(i).is_some_and(|w| w.weights.iter().any(|&x| x > 0.0)) {
                continue;
            }
            v.pos = m.transform_point(v.pos);
            v.normal = m.transform_vector(v.normal).normalize_or_zero();
            if let Some(t) = mesh.tangents.get_mut(i) {
                let d = m.transform_vector(rail_math::Vec3::new(t.x, t.y, t.z)).normalize_or_zero();
                *t = rail_math::Vec4::new(d.x, d.y, d.z, t.w);
            }
        }
        mesh.recompute_bounds();
    }

    /// Apply to a glTF model: the parts that do not move, and the
    /// skeleton's root bones (everything above them).
    pub fn apply_model(&self, model: &mut crate::gltf::Model) {
        if self.is_default() {
            return;
        }
        self.apply_mesh(&mut model.mesh);
        if let Some(sk) = model.skeleton.as_mut() {
            let m = self.matrix();
            for b in sk.bones.iter_mut().filter(|b| b.parent.is_none()) {
                b.pre = m * b.pre;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_parse_write_and_transform() {
        let s = ModelImport::parse("ModelImport(scale: 0.01, up: Z)").unwrap();
        assert_eq!(s, ModelImport { scale: 0.01, up: UpAxis::Z });
        assert_eq!(ModelImport::parse(&s.to_ron()).unwrap(), s);
        assert!(ModelImport::parse("ModelImport(scale: 0)").is_err());
        assert!(ModelImport::parse("ModelImport(up: X)").is_err());
        assert!(ModelImport::parse("TextureImport()").is_err());
        // Z up: a point 100 cm up along Z ends 1 m up along Y.
        let p = s.matrix().transform_point(Vec3::new(0.0, 0.0, 100.0));
        assert!((p - Vec3::new(0.0, 1.0, 0.0)).length() < 1e-5, "{p:?}");
        let mut mesh = Mesh::new();
        mesh.push_quad(Vec3::ZERO, Vec3::new(100.0, 0.0, 0.0), Vec3::new(100.0, 0.0, 100.0), Vec3::new(0.0, 0.0, 100.0), Vec3::ONE);
        let mut mesh = mesh.finish();
        s.apply_mesh(&mut mesh);
        assert!(mesh.vertices.iter().all(|v| v.pos.z.abs() < 1e-4 && v.pos.x <= 1.0001 && v.pos.y <= 1.0001));
        assert!(mesh.vertices.iter().all(|v| (v.normal - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-4), "the normal turned with the model: {:?}", mesh.vertices[0].normal);
        // Written next to a file; the defaults remove it.
        let dir = std::env::temp_dir().join(format!("rail-model-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("m.glb").to_string_lossy().into_owned();
        s.write(&model).unwrap();
        assert_eq!(ModelImport::read(&model).unwrap(), s);
        ModelImport::default().write(&model).unwrap();
        assert!(!std::path::Path::new(&sidecar_path(&model)).exists());
        assert_eq!(ModelImport::read(&model).unwrap(), ModelImport::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

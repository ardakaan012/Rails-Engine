//! WorldEnvironment nodes in the editor: the panorama image of their sky
//! and the color table (LUT) of their color grading.

use crate::scene::EditScene;
use rail_scene::{NodeId, NodeKind, Sky};

impl EditScene {
    /// The image of a WorldEnvironment's panorama sky.
    pub fn sky_panorama_path(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id)? {
            NodeKind::WorldEnvironment { sky: Sky::Panorama { texture }, .. } => self.lib.texture_path(rail_render::TextureHandle(texture)).map(str::to_string),
            _ => None,
        }
    }

    /// Make a WorldEnvironment's sky the panorama image `path` (a PNG), or
    /// (None) the default gradient.
    pub fn set_sky_panorama(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(NodeKind::WorldEnvironment { energy, look, .. }) = self.kind_of(id) else { return Err("not a WorldEnvironment".into()) };
        let sky = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Sky::Panorama { texture: self.lib.texture(p)?.0 },
            None => Sky::DEFAULT,
        };
        self.set_kind(id, NodeKind::WorldEnvironment { sky, energy, look }, key);
        Ok(())
    }

    /// The color table image of a WorldEnvironment's color grading.
    pub fn grade_lut_path(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id)? {
            NodeKind::WorldEnvironment { look, .. } => look.grade.lut.and_then(|t| self.lib.texture_path(t)).map(str::to_string),
            _ => None,
        }
    }

    /// Use the color table `path` (a PNG strip, 16 slices of 16×16 = 256×16)
    /// for a WorldEnvironment's color grading, or none.
    pub fn set_grade_lut(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(NodeKind::WorldEnvironment { sky, energy, mut look }) = self.kind_of(id) else { return Err("not a WorldEnvironment".into()) };
        look.grade.lut = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => {
                let h = self.lib.texture(p)?;
                let ok = self.lib.textures().get(h).is_some_and(|i| i.h > 1 && i.w == i.h * i.h);
                if !ok {
                    return Err(format!("{p}: a color table is N slices of N×N side by side (e.g. 256×16)"));
                }
                Some(h)
            }
            None => None,
        };
        self.set_kind(id, NodeKind::WorldEnvironment { sky, energy, look }, key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::nodes::NewNode;
    use crate::SceneTemplate;
    use rail_scene::{NodeKind, Sky};

    #[test]
    fn environments_get_panoramas() {
        let dir = std::env::temp_dir().join(format!("rail-edit-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A 2×1 PNG.
        let png = rail_assets::png::encode(&[0xffff_0000, 0xff00_00ff], 2, 1);
        std::fs::write(dir.join("sky.png"), png).unwrap();
        let mut s = crate::scene::EditScene::new(SceneTemplate::ThreeD, &dir);
        let root = s.root;
        let e = s.add_node(root, NewNode::WorldEnvironment).unwrap();
        assert!(matches!(s.kind_of(e), Some(NodeKind::WorldEnvironment { sky: Sky::Gradient { .. }, energy, .. }) if energy == 1.0));
        s.set_sky_panorama(e, Some("sky.png"), 3).unwrap();
        s.end_change();
        assert_eq!(s.sky_panorama_path(e).as_deref(), Some("sky.png"));
        let ron = s.to_ron();
        assert!(ron.contains(r#"sky: Panorama("sky.png")"#) && ron.contains("tonemap: Aces") && ron.contains("fxaa: true"), "{ron}");
        // A color table: 256×16 (the identity: rows are green; across,
        // slices of blue with red inside each); a wrong size is refused.
        let mut strip = vec![0u32; 256 * 16];
        for g in 0..16u32 {
            for b in 0..16u32 {
                for r in 0..16u32 {
                    strip[(g * 256 + b * 16 + r) as usize] = 0xff00_0000 | ((r * 17) << 16) | ((g * 17) << 8) | (b * 17);
                }
            }
        }
        std::fs::write(dir.join("lut.png"), rail_assets::png::encode(&strip, 256, 16)).unwrap();
        assert!(s.set_grade_lut(e, Some("sky.png"), 5).is_err());
        s.set_grade_lut(e, Some("lut.png"), 6).unwrap();
        s.end_change();
        assert_eq!(s.grade_lut_path(e).as_deref(), Some("lut.png"));
        assert!(s.to_ron().contains(r#"grade_lut: "lut.png""#), "{}", s.to_ron());
        s.set_grade_lut(e, None, 7).unwrap();
        s.end_change();
        assert_eq!(s.grade_lut_path(e), None);
        s.set_sky_panorama(e, None, 4).unwrap();
        assert_eq!(s.kind_of(e), Some(NodeKind::WorldEnvironment { sky: Sky::DEFAULT, energy: 1.0, look: rail_render::Look::MODERN }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! WorldEnvironment nodes in the editor: the panorama image of their sky.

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
        s.set_sky_panorama(e, None, 4).unwrap();
        assert_eq!(s.kind_of(e), Some(NodeKind::WorldEnvironment { sky: Sky::DEFAULT, energy: 1.0, look: rail_render::Look::MODERN }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

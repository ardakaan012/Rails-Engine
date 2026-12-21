//! Sprite2D editing: its image file and the size it is drawn at.

use crate::scene::EditScene;
use rail_scene::NodeId;

impl EditScene {
    /// Image file of a Sprite2D (None: a colored rectangle).
    pub fn sprite_texture_path(&self, id: NodeId) -> Option<String> {
        let (texture, ..) = self.kind_of(id)?.sprite()?;
        if texture == u32::MAX {
            return None;
        }
        self.lib.texture_path(rail_render::TextureHandle(texture)).map(str::to_string)
    }

    /// Show an image file (PNG) in a Sprite2D (None = a colored rectangle).
    /// A new image starts with the whole picture (one frame) and white
    /// color, so it shows as drawn.
    pub fn set_sprite_texture(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(mut kind) = self.kind_of(id).filter(|k| k.sprite().is_some()) else { return Err("not a Sprite2D".into()) };
        let fresh = self.sprite_texture_path(id).is_none();
        let t = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => Some(self.lib.texture(p)?.0),
            None => None,
        };
        if let Some((texture, _, color, sheet)) = kind.sprite_mut() {
            match t {
                Some(t) => {
                    *texture = t;
                    if fresh {
                        *color = rail_math::Vec3::ONE;
                        sheet.frame = 0;
                    }
                }
                None => *texture = u32::MAX,
            }
        }
        self.set_kind(id, kind, key);
        Ok(())
    }

    /// Image file of a Sprite3D or Decal.
    pub fn sprite3d_texture_path(&self, id: NodeId) -> Option<String> {
        let (rail_scene::NodeKind::Sprite3D { texture, .. } | rail_scene::NodeKind::Decal { texture, .. }) = self.kind_of(id)? else { return None };
        (texture != u32::MAX).then(|| self.lib.texture_path(rail_render::TextureHandle(texture)).map(str::to_string)).flatten()
    }

    /// Show an image file in a Sprite3D or Decal (None: nothing).
    pub fn set_sprite3d_texture(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let kind = self.kind_of(id);
        if !matches!(kind, Some(rail_scene::NodeKind::Sprite3D { .. } | rail_scene::NodeKind::Decal { .. })) {
            return Err("not a Sprite3D or Decal".into());
        }
        let texture = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => self.lib.texture(p)?.0,
            None => u32::MAX,
        };
        let kind = match kind {
            Some(rail_scene::NodeKind::Sprite3D { pixel_size, color, billboard, sheet, .. }) => rail_scene::NodeKind::Sprite3D { texture, pixel_size, color, billboard, sheet },
            Some(rail_scene::NodeKind::Decal { size, color, sheet, .. }) => rail_scene::NodeKind::Decal { texture, size, color, sheet },
            _ => unreachable!(),
        };
        self.set_kind(id, kind, key);
        Ok(())
    }

    /// The size (pixels, before the node's scale) a Sprite2D is drawn at:
    /// its frame of the image, or its Size without one.
    pub fn sprite_extent(&self, id: NodeId) -> Option<rail_math::Vec2> {
        rail_scene::sprite_extent(&self.kind_of(id)?, self.lib.texture_store())
    }

    /// Pixel size of a Sprite2D's whole image (None without one).
    pub fn sprite_image_size(&self, id: NodeId) -> Option<(u32, u32)> {
        let (texture, ..) = self.kind_of(id)?.sprite()?;
        self.lib.texture_store().get(rail_render::TextureHandle(texture)).filter(|_| texture != u32::MAX).map(|i| (i.w, i.h))
    }
}

impl EditScene {
    /// The animations file of an AnimatedSprite2D.
    pub fn sprite_frames_path(&self, id: NodeId) -> Option<String> {
        let rail_scene::NodeKind::AnimatedSprite2D { frames, .. } = self.kind_of(id)? else { return None };
        self.lib.sprite_frames_path(frames).map(str::to_string)
    }

    /// The animations of an AnimatedSprite2D (None without a file).
    pub fn sprite_frames_of(&self, id: NodeId) -> Option<std::sync::Arc<rail_scene::SpriteFrames>> {
        let rail_scene::NodeKind::AnimatedSprite2D { frames, .. } = self.kind_of(id)? else { return None };
        self.lib.sprite_frames_data(frames).cloned()
    }

    /// Use the animations file `path` (None = none).
    pub fn set_sprite_frames_file(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(rail_scene::NodeKind::AnimatedSprite2D { texture, size, color, sheet, playback, .. }) = self.kind_of(id) else { return Err("not an AnimatedSprite2D".into()) };
        let frames = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => self.lib.sprite_frames(p)?,
            None => rail_scene::SpriteFramesHandle::default(),
        };
        self.set_kind(id, rail_scene::NodeKind::AnimatedSprite2D { texture, size, color, sheet, frames, playback: playback.reset() }, key);
        Ok(())
    }

    /// Make a new animations file for an AnimatedSprite2D, named after the
    /// node, with one looping animation "default" over all its frames, and
    /// use it. Returns the file's path.
    pub fn new_sprite_frames(&mut self, id: NodeId, key: u64) -> Result<String, String> {
        let Some((_, _, _, sheet)) = self.kind_of(id).and_then(|k| k.sprite()) else { return Err("not an AnimatedSprite2D".into()) };
        let dir = self.path.as_ref().and_then(|p| p.parent()).and_then(|d| d.strip_prefix(&self.base).ok()).map(|d| d.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        let stem: String = self.name_of(id).chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let stem = if stem.is_empty() { "sprite".to_string() } else { stem.to_lowercase() };
        let rel = |n: u32| {
            let f = if n == 0 { format!("{stem}.rframes") } else { format!("{stem}_{n}.rframes") };
            if dir.is_empty() { f } else { format!("{dir}/{f}") }
        };
        let mut n = 0;
        while self.base.join(rel(n)).exists() {
            n += 1;
        }
        let path = rel(n);
        let frames = rail_scene::SpriteFrames { anims: vec![rail_scene::SpriteAnim::new("default", (0..sheet.frames()).collect(), 8.0, true)] };
        self.lib.save_sprite_frames(&path, frames)?;
        self.set_sprite_frames_file(id, Some(&path), key)?;
        if let Some(rail_scene::NodeKind::AnimatedSprite2D { texture, size, color, sheet, frames, mut playback }) = self.kind_of(id) {
            playback.autoplay = rail_scene::Name::new("default");
            self.set_kind(id, rail_scene::NodeKind::AnimatedSprite2D { texture, size, color, sheet, frames, playback }, key);
        }
        Ok(path)
    }

    /// Save changed animations to the node's file (not undoable: the file
    /// is shared by every sprite that uses it).
    pub fn save_sprite_frames(&mut self, id: NodeId, frames: rail_scene::SpriteFrames) -> Result<(), String> {
        let path = self.sprite_frames_path(id).ok_or("this AnimatedSprite2D has no animations file")?;
        self.lib.save_sprite_frames(&path, frames)?;
        self.revision += 1;
        Ok(())
    }

    /// The sheet frame an AnimatedSprite2D shows `t` seconds into its
    /// autoplay (or first) animation: the editor's preview.
    pub fn sprite_preview_frame(&self, id: NodeId, t: f32) -> Option<u16> {
        let rail_scene::NodeKind::AnimatedSprite2D { playback, .. } = self.kind_of(id)? else { return None };
        let f = self.sprite_frames_of(id)?;
        let a = f.find(playback.autoplay.as_str()).map(|i| &f.anims[i]).or(f.anims.first())?;
        if a.frames.is_empty() {
            return None;
        }
        let n = (t * a.fps * playback.speed).max(0.0) as usize;
        Some(a.frames[if a.looping { n % a.frames.len() } else { n.min(a.frames.len() - 1) }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_scene::NodeKind;
    use crate::nodes::NewNode;
    use crate::scene::SceneTemplate;

    fn png(path: &std::path::Path, w: u32, h: u32) {
        let buf: Vec<u32> = (0..w * h).map(|i| 0xff00_0000 | (i % w * 255 / w) << 16 | (i / w * 255 / h) << 8).collect();
        std::fs::write(path, rail_assets::png::encode(&buf, w as usize, h as usize)).unwrap();
    }

    #[test]
    fn a_sprite_shows_an_image_frame_and_saves_its_path() {
        let dir = std::env::temp_dir().join(format!("rail_sprite_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        png(&dir.join("hero.png"), 128, 64);
        let mut s = EditScene::new(SceneTemplate::TwoD, &dir);
        let id = s.add_node(s.root, NewNode::Sprite2D).unwrap();
        assert_eq!(s.sprite_extent(id), Some(rail_math::Vec2::new(64.0, 64.0)), "no image: its Size");
        s.set_sprite_texture(id, Some("hero.png"), 1).unwrap();
        assert_eq!(s.sprite_texture_path(id).as_deref(), Some("hero.png"));
        assert_eq!(s.sprite_extent(id), Some(rail_math::Vec2::new(128.0, 64.0)), "the whole image");
        let Some(NodeKind::Sprite2D { texture, size, color, mut sheet }) = s.kind_of(id) else { panic!() };
        assert_eq!(color, rail_math::Vec3::ONE, "a new image shows as drawn");
        sheet.hframes = 4;
        sheet.vframes = 2;
        sheet.frame = 5;
        sheet.flip_h = true;
        s.set_kind(id, NodeKind::Sprite2D { texture, size, color, sheet }, 2);
        assert_eq!(s.sprite_extent(id), Some(rail_math::Vec2::new(32.0, 32.0)), "one frame of 4 x 2");
        let text = s.to_ron();
        assert!(text.contains("texture: \"hero.png\"") && text.contains("hframes: 4") && text.contains("frame: 5") && text.contains("flip_h: true"), "{text}");
        assert!(!text.contains("flip_v") && !text.contains("opacity"), "defaults are not written: {text}");
        s.save_as(dir.join("t.rscn")).unwrap();
        let back = EditScene::open(dir.join("t.rscn"), &dir).unwrap();
        let sprite = back.subtree(back.root).into_iter().find(|n| matches!(back.kind_of(*n), Some(NodeKind::Sprite2D { .. }))).unwrap();
        assert_eq!(back.sprite_texture_path(sprite).as_deref(), Some("hero.png"));
        assert_eq!(back.sprite_extent(sprite), Some(rail_math::Vec2::new(32.0, 32.0)));
        s.set_sprite_texture(id, None, 3).unwrap();
        assert_eq!(s.sprite_extent(id), Some(rail_math::Vec2::new(64.0, 64.0)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn animated_sprites_get_a_frames_file_and_preview() {
        let dir = std::env::temp_dir().join(format!("rail_anim_sprite_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        png(&dir.join("bot.png"), 128, 32);
        let mut s = EditScene::new(SceneTemplate::TwoD, &dir);
        let id = s.add_node(s.root, NewNode::AnimatedSprite2D).unwrap();
        s.set_sprite_texture(id, Some("bot.png"), 1).unwrap();
        let Some(mut k) = s.kind_of(id) else { panic!() };
        if let Some((_, _, _, sh)) = k.sprite_mut() {
            sh.hframes = 4;
        }
        s.set_kind(id, k, 2);
        let path = s.new_sprite_frames(id, 3).unwrap();
        assert_eq!(path, "animatedsprite2d.rframes");
        let f = s.sprite_frames_of(id).unwrap();
        assert_eq!(f.anims[0].frames, vec![0, 1, 2, 3]);
        assert_eq!(s.sprite_preview_frame(id, 0.3), Some(2), "8 fps, autoplay default");
        let mut more = (*f).clone();
        more.anims.push(rail_scene::SpriteAnim::new("blink", vec![3, 0], 2.0, false));
        s.save_sprite_frames(id, more).unwrap();
        assert!(std::fs::read_to_string(dir.join(&path)).unwrap().contains("blink"));
        assert_eq!(s.new_sprite_frames(id, 4).unwrap(), "animatedsprite2d_1.rframes", "a new name when taken");
        s.set_sprite_frames_file(id, Some(&path), 5).unwrap();
        let text = s.to_ron();
        assert!(text.contains("AnimatedSprite2D(") && text.contains("frames: \"animatedsprite2d.rframes\"") && text.contains("autoplay: \"default\""), "{text}");
        s.save_as(dir.join("a.rscn")).unwrap();
        let back = EditScene::open(dir.join("a.rscn"), &dir).unwrap();
        let n = back.subtree(back.root).into_iter().find(|n| matches!(back.kind_of(*n), Some(NodeKind::AnimatedSprite2D { .. }))).unwrap();
        assert_eq!(back.sprite_frames_of(n).unwrap().anims.len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}

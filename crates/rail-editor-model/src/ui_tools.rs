//! Editing UI controls: anchor presets (keep the size, move the anchors
//! like Godot's Layout menu), sizes and textures of controls.

use crate::scene::EditScene;
use rail_math::Vec2;
use rail_scene::{NodeId, NodeKind, Theme, UiRect, Widget};
use std::path::Path;

/// Godot's anchor presets.
pub const PRESETS: [&str; 15] = [
    "Top Left",
    "Top Right",
    "Bottom Left",
    "Bottom Right",
    "Center Left",
    "Center Top",
    "Center Right",
    "Center Bottom",
    "Center",
    "Left Wide",
    "Top Wide",
    "Right Wide",
    "Bottom Wide",
    "HCenter Wide",
    "Full Rect",
];

/// Size of a control's box inside a parent of size `parent`.
pub fn rect_size(r: &UiRect, parent: Vec2) -> Vec2 {
    Vec2::new((r.anchor[2] - r.anchor[0]) * parent.x + r.offset[2] - r.offset[0], (r.anchor[3] - r.anchor[1]) * parent.y + r.offset[3] - r.offset[1])
}

/// `r` with the anchors of `preset`, keeping its size (wide presets
/// stretch along their edge). `margin` is the gap to the edges.
pub fn apply_preset(r: &UiRect, preset: &str, parent: Vec2, margin: f32) -> UiRect {
    let size = rect_size(r, parent);
    let (w, h, m) = (size.x.max(1.0), size.y.max(1.0), margin);
    // (anchor l, t, r, b), (offset l, t, r, b)
    let (a, o): ([f32; 4], [f32; 4]) = match preset {
        "Top Left" => ([0.0, 0.0, 0.0, 0.0], [m, m, m + w, m + h]),
        "Top Right" => ([1.0, 0.0, 1.0, 0.0], [-m - w, m, -m, m + h]),
        "Bottom Left" => ([0.0, 1.0, 0.0, 1.0], [m, -m - h, m + w, -m]),
        "Bottom Right" => ([1.0, 1.0, 1.0, 1.0], [-m - w, -m - h, -m, -m]),
        "Center Left" => ([0.0, 0.5, 0.0, 0.5], [m, -h / 2.0, m + w, h / 2.0]),
        "Center Top" => ([0.5, 0.0, 0.5, 0.0], [-w / 2.0, m, w / 2.0, m + h]),
        "Center Right" => ([1.0, 0.5, 1.0, 0.5], [-m - w, -h / 2.0, -m, h / 2.0]),
        "Center Bottom" => ([0.5, 1.0, 0.5, 1.0], [-w / 2.0, -m - h, w / 2.0, -m]),
        "Center" => ([0.5, 0.5, 0.5, 0.5], [-w / 2.0, -h / 2.0, w / 2.0, h / 2.0]),
        "Left Wide" => ([0.0, 0.0, 0.0, 1.0], [m, m, m + w, -m]),
        "Top Wide" => ([0.0, 0.0, 1.0, 0.0], [m, m, -m, m + h]),
        "Right Wide" => ([1.0, 0.0, 1.0, 1.0], [-m - w, m, -m, -m]),
        "Bottom Wide" => ([0.0, 1.0, 1.0, 1.0], [m, -m - h, -m, -m]),
        "HCenter Wide" => ([0.0, 0.5, 1.0, 0.5], [m, -h / 2.0, -m, h / 2.0]),
        _ => ([0.0, 0.0, 1.0, 1.0], [m, m, -m, -m]),
    };
    UiRect { anchor: a, offset: o, ..*r }
}

impl EditScene {
    /// Image file of a TextureRect.
    pub fn ui_texture_path(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id)? {
            NodeKind::Control { widget: Widget::TextureRect { texture, .. }, .. } => self.lib.texture_path(rail_render::TextureHandle(texture)).map(str::to_string),
            _ => None,
        }
    }

    /// Show an image file (PNG) in a TextureRect (None = no image).
    pub fn set_ui_texture(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(NodeKind::Control { rect, widget: Widget::TextureRect { tint, stretch, .. } }) = self.kind_of(id) else { return Err("not a TextureRect".into()) };
        let texture = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => self.lib.texture(p)?.0,
            None => u32::MAX,
        };
        self.set_kind(id, NodeKind::Control { rect, widget: Widget::TextureRect { texture, tint, stretch } }, key);
        Ok(())
    }
}

impl EditScene {
    /// Theme file set on this control itself.
    pub fn theme_path_of(&self, id: NodeId) -> Option<String> {
        match self.kind_of(id)? {
            NodeKind::Control { rect, .. } => self.lib.theme_path(rect.theme).map(str::to_string),
            _ => None,
        }
    }

    /// The theme a control uses: its own, else the nearest one above it
    /// (None: the built-in look). With the path of its file.
    pub fn theme_in_use(&self, id: NodeId) -> Option<(String, Theme)> {
        let mut cur = Some(id);
        while let Some(n) = cur {
            if let Some(NodeKind::Control { rect, .. }) = self.kind_of(n) {
                if let (Some(t), Some(p)) = (self.lib.theme_data(rect.theme), self.lib.theme_path(rect.theme)) {
                    return Some((p.to_string(), (**t).clone()));
                }
            }
            cur = self.parent_of(n);
        }
        None
    }

    /// What a control looks like: its widget with its theme applied.
    pub fn styled_widget(&self, id: NodeId) -> Option<Widget> {
        let NodeKind::Control { rect, widget } = self.kind_of(id)? else { return None };
        let theme = self.theme_in_use(id).map(|t| t.1).unwrap_or_default();
        Some(match theme.style_for(&widget) {
            Some(st) => widget.styled(st, rect.overrides),
            None => widget,
        })
    }

    /// Give a control a theme file (None: use the one from above).
    pub fn set_theme(&mut self, id: NodeId, path: Option<&str>, key: u64) -> Result<(), String> {
        let Some(NodeKind::Control { mut rect, widget }) = self.kind_of(id) else { return Err("not a UI control".into()) };
        rect.theme = match path.map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => self.lib.theme(p)?,
            None => u32::MAX,
        };
        self.set_kind(id, NodeKind::Control { rect, widget }, key);
        Ok(())
    }

    /// Write a new theme `themes/<name>.rtheme` (the built-in look; a free
    /// name) and return its project-relative path.
    pub fn create_theme(&mut self, name: &str) -> Result<String, String> {
        let stem: String = name.trim().chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let stem = if stem.is_empty() { "theme".to_string() } else { stem };
        let dir = self.base.join("themes");
        std::fs::create_dir_all(&dir).map_err(|e| format!("themes: {e}"))?;
        let file = (1..).map(|i| if i == 1 { format!("{stem}.rtheme") } else { format!("{stem}_{i}.rtheme") }).find(|f| !dir.join(f).exists()).expect("unbounded");
        std::fs::write(dir.join(&file), Theme::default().to_ron()).map_err(|e| format!("themes/{file}: {e}"))?;
        Ok(format!("themes/{file}"))
    }
}

/// Style fields (by bit) whose values differ between two looks of a widget.
pub fn changed_style_bits(before: &Widget, after: &Widget) -> u8 {
    let mut bits = 0;
    for (i, f) in before.style_fields().iter().enumerate() {
        if Theme::field(before, f) != Theme::field(after, f) {
            bits |= 1 << i;
        }
    }
    bits
}

/// A theme file open in the theme editor.
pub struct ThemeDoc {
    pub rel: String,
    pub theme: Theme,
    saved: Theme,
}

impl ThemeDoc {
    pub fn open(base: &Path, rel: &str) -> Result<ThemeDoc, String> {
        let src = std::fs::read_to_string(base.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        let theme = Theme::parse(&src).map_err(|e| format!("{rel}: {e}"))?;
        Ok(ThemeDoc { rel: rel.to_string(), saved: theme.clone(), theme })
    }

    pub fn dirty(&self) -> bool {
        self.theme != self.saved
    }

    pub fn revert(&mut self) {
        self.theme = self.saved.clone();
    }

    /// Write the file and update the scene's copy of the theme.
    pub fn save(&mut self, scene: &mut EditScene) -> Result<(), String> {
        std::fs::write(scene.base.join(&self.rel), self.theme.to_ron()).map_err(|e| format!("{}: {e}", self.rel))?;
        self.saved = self.theme.clone();
        scene.revision += 1;
        if let Ok(h) = scene.lib.theme(&self.rel) {
            scene.lib.set_theme(h, self.theme.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_keep_the_size() {
        let r = UiRect { offset: [10.0, 10.0, 110.0, 40.0], ..UiRect::DEFAULT };
        let parent = Vec2::new(1280.0, 720.0);
        assert_eq!(rect_size(&r, parent), Vec2::new(100.0, 30.0));
        let tr = apply_preset(&r, "Top Right", parent, 8.0);
        assert_eq!((tr.anchor, tr.offset), ([1.0, 0.0, 1.0, 0.0], [-108.0, 8.0, -8.0, 38.0]));
        assert_eq!(rect_size(&tr, parent), Vec2::new(100.0, 30.0));
        let c = apply_preset(&tr, "Center", parent, 0.0);
        assert_eq!(c.offset, [-50.0, -15.0, 50.0, 15.0]);
        let full = apply_preset(&c, "Full Rect", parent, 0.0);
        assert_eq!(rect_size(&full, parent), parent);
        let wide = apply_preset(&r, "Bottom Wide", parent, 0.0);
        assert_eq!(rect_size(&wide, parent), Vec2::new(1280.0, 30.0));
        for p in PRESETS {
            let x = apply_preset(&r, p, parent, 4.0);
            assert!(x.anchor.iter().all(|a| (0.0..=1.0).contains(a)), "{p}");
        }
    }

    #[test]
    fn themes_on_controls_and_overrides() {
        use crate::nodes::NewNode;
        use crate::SceneTemplate;
        let dir = std::env::temp_dir().join(format!("rail-edit-theme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::TwoD, &dir);
        let root = s.root;
        let menu = s.add_node(root, NewNode::Control("Control")).unwrap();
        let label = s.add_node(menu, NewNode::Control("Label")).unwrap();
        assert!(s.theme_in_use(label).is_none());
        let rel = s.create_theme("Menu Look").unwrap();
        assert_eq!(rel, "themes/Menu_Look.rtheme");
        // Edit the theme file: labels size 36.
        let mut doc = ThemeDoc::open(&dir, &rel).unwrap();
        if let Widget::Label { size, .. } = &mut doc.theme.styles[1] {
            *size = 36.0;
        }
        assert!(doc.dirty());
        doc.save(&mut s).unwrap();
        s.set_theme(menu, Some(&rel), 1).unwrap();
        s.end_change();
        assert_eq!(s.theme_path_of(menu).as_deref(), Some(rel.as_str()));
        assert_eq!(s.theme_in_use(label).map(|t| t.0), Some(rel.clone()), "inherited from the parent");
        assert!(matches!(s.styled_widget(label), Some(Widget::Label { size, .. }) if size == 36.0));
        // Changing the size in the Inspector makes it an override.
        let before = s.styled_widget(label).unwrap();
        let mut after = before;
        if let Widget::Label { size, .. } = &mut after {
            *size = 50.0;
        }
        assert_eq!(changed_style_bits(&before, &after), 0b10);
        let text = s.to_ron();
        assert!(text.contains("theme: \"themes/Menu_Look.rtheme\""), "{text}");
        s.set_theme(menu, None, 2).unwrap();
        assert!(s.theme_in_use(label).is_none());
        assert!(s.set_theme(menu, Some("themes/none.rtheme"), 3).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

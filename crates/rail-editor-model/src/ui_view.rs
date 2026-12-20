//! The UI in the 2D view: the controls drawn into the game frame exactly as
//! the game draws them (same layout, themes and fonts), and the edits the
//! view makes by dragging — move a control, drag an edge or corner to
//! resize it. Units are design pixels (the 1280×720 game frame).

use crate::scene::EditScene;
use rail_math::Vec2;
use rail_scene::{NodeId, NodeKind, SceneTree, Theme, UiRect};
use rail_ui::scene_ui::{self, UiBox, UiLayout, UiResources, UiState};
use rail_ui::{SdfFont, UiCanvas};
use std::collections::HashMap;

/// The design screen the editor shows (the game's design resolution).
pub const DESIGN: Vec2 = Vec2::new(1280.0, 720.0);

/// Edges a drag changes: bits of left, top, right, bottom.
pub const LEFT: u8 = 1;
pub const TOP: u8 = 2;
pub const RIGHT: u8 = 4;
pub const BOTTOM: u8 = 8;
pub const MOVE: u8 = 15;

struct Res<'a> {
    scene: &'a EditScene,
    fonts: &'a HashMap<String, Option<SdfFont>>,
}

impl UiResources for Res<'_> {
    fn theme(&self, h: u32) -> Option<&Theme> {
        self.scene.lib.theme_data(h).map(|t| &**t)
    }
    fn font(&self, path: &str) -> Option<&SdfFont> {
        self.fonts.get(path).and_then(|f| f.as_ref())
    }
}

/// The scene's UI, laid out and drawn (redrawn when the scene changes).
#[derive(Default)]
pub struct UiPreview {
    fonts: HashMap<String, Option<SdfFont>>,
    pub layout: UiLayout,
    /// RGBA (not premultiplied), `w`×`h`; transparent where there is no UI.
    pub rgba: Vec<u8>,
    pub w: usize,
    pub h: usize,
    shown: Option<(u64, usize)>,
    /// Fonts that could not be read (reported once each).
    pub problems: Vec<String>,
}

fn has_ui(tree: &SceneTree) -> bool {
    tree.iter().any(|(_, n)| matches!(n.kind, NodeKind::Control { .. }))
}

impl UiPreview {
    /// Lay out and draw the UI at `scale` (image pixels per design pixel).
    /// Returns true if the image changed.
    pub fn update(&mut self, scene: &EditScene, scale: f32) -> bool {
        let scale = scale.clamp(0.25, 2.0);
        let w = (DESIGN.x * scale).round() as usize;
        let key = (scene.revision, w);
        if self.shown == Some(key) {
            return false;
        }
        self.shown = Some(key);
        if !has_ui(&scene.tree) {
            let changed = !self.rgba.is_empty();
            *self = UiPreview { fonts: std::mem::take(&mut self.fonts), shown: Some(key), problems: std::mem::take(&mut self.problems), ..Default::default() };
            return changed;
        }
        self.load_fonts(scene);
        let res = Res { scene, fonts: &self.fonts };
        self.layout = scene_ui::layout(&scene.tree, DESIGN, &res);
        let h = (DESIGN.y * scale).round() as usize;
        let textures = scene.lib.textures();
        // Drawn over black and over white: the difference gives the alpha.
        let mut on = [vec![0u32; w * h], vec![0xffffffu32; w * h]];
        for px in on.iter_mut() {
            let mut c = UiCanvas::new(px, w, h);
            scene_ui::draw(&scene.tree, &self.layout, &mut c, &res, Some(&textures), scale, &UiState::default());
        }
        self.rgba.clear();
        self.rgba.reserve(w * h * 4);
        for (b, wh) in on[0].iter().zip(&on[1]) {
            let ch = |p: u32, s: u32| ((p >> s) & 255) as f32;
            let mut a = 0.0f32;
            for s in [16, 8, 0] {
                a += 255.0 - (ch(*wh, s) - ch(*b, s));
            }
            let a = (a / 3.0).clamp(0.0, 255.0);
            for s in [16, 8, 0] {
                let c = if a > 0.5 { ch(*b, s) * 255.0 / a } else { 0.0 };
                self.rgba.push(c.round().clamp(0.0, 255.0) as u8);
            }
            self.rgba.push(a.round() as u8);
        }
        self.w = w;
        self.h = h;
        true
    }

    fn load_fonts(&mut self, scene: &EditScene) {
        for (_, n) in scene.tree.iter() {
            let NodeKind::Control { rect, .. } = n.kind else { continue };
            let Some(t) = scene.lib.theme_data(rect.theme) else { continue };
            if t.font.is_empty() || self.fonts.contains_key(&t.font) {
                continue;
            }
            let f = std::fs::read(scene.base.join(&t.font)).map_err(|e| e.to_string()).and_then(|b| SdfFont::parse(&b).map_err(|e| e.to_string()));
            if let Err(e) = &f {
                self.problems.push(format!("{}: {e} (the built-in font is shown)", t.font));
            }
            self.fonts.insert(t.font.clone(), f.ok());
        }
    }

    /// Forget loaded fonts (a font file changed).
    pub fn reload_fonts(&mut self) {
        self.fonts.clear();
        self.shown = None;
    }

    /// Redraw on the next update.
    pub fn invalidate(&mut self) {
        self.shown = None;
    }

    /// The box a control's anchors refer to: its parent control's box, or
    /// the screen.
    pub fn parent_box(&self, scene: &EditScene, id: NodeId) -> UiBox {
        scene.parent_of(id).and_then(|p| self.layout.get(p)).unwrap_or(UiBox { x: 0.0, y: 0.0, w: DESIGN.x, h: DESIGN.y })
    }

    /// Where a control's four anchors are (design px): left-top,
    /// right-top, right-bottom, left-bottom.
    pub fn anchor_points(&self, scene: &EditScene, id: NodeId) -> Option<[Vec2; 4]> {
        let NodeKind::Control { rect, .. } = scene.kind_of(id)? else { return None };
        let p = self.parent_box(scene, id);
        let x = |a: f32| p.x + a * p.w;
        let y = |a: f32| p.y + a * p.h;
        let a = rect.anchor;
        Some([Vec2::new(x(a[0]), y(a[1])), Vec2::new(x(a[2]), y(a[1])), Vec2::new(x(a[2]), y(a[3])), Vec2::new(x(a[0]), y(a[3]))])
    }
}

/// `start` dragged by `d` design px on the `edges` (MOVE: all four). With
/// `snap`, the moved edges land on multiples of it (in offset terms). A
/// box never gets smaller than 1 px.
pub fn dragged_rect(start: &UiRect, edges: u8, d: Vec2, snap: Option<f32>) -> UiRect {
    let mut r = *start;
    let s = |v: f32| match snap {
        Some(g) if g > 0.0 => (v / g).round() * g,
        _ => v,
    };
    if edges == MOVE {
        let nx = s(start.offset[0] + d.x) - start.offset[0];
        let ny = s(start.offset[1] + d.y) - start.offset[1];
        r.offset = [start.offset[0] + nx, start.offset[1] + ny, start.offset[2] + nx, start.offset[3] + ny];
        return r;
    }
    let deltas = [d.x, d.y, d.x, d.y];
    for (i, bit) in [LEFT, TOP, RIGHT, BOTTOM].into_iter().enumerate() {
        if edges & bit != 0 {
            r.offset[i] = s(start.offset[i] + deltas[i]);
        }
    }
    // Keep at least 1 px (measured with the anchors on a zero-size parent
    // would be wrong, so compare offsets only when the anchors match).
    for (lo, hi, lo_bit) in [(0usize, 2usize, LEFT), (1, 3, TOP)] {
        if r.anchor[lo] == r.anchor[hi] && r.offset[hi] - r.offset[lo] < 1.0 {
            if edges & lo_bit != 0 {
                r.offset[lo] = r.offset[hi] - 1.0;
            } else {
                r.offset[hi] = r.offset[lo] + 1.0;
            }
        }
    }
    r
}

impl EditScene {
    /// A control placed by its parent container (VBox, HBox, Grid, …): the
    /// view can't move or resize it.
    pub fn placed_by_container(&self, id: NodeId) -> bool {
        self.parent_of(id).and_then(|p| self.kind_of(p)).is_some_and(|k| matches!(k, NodeKind::Control { widget, .. } if widget.is_container()))
    }

    pub fn ui_rect_of(&self, id: NodeId) -> Option<UiRect> {
        match self.kind_of(id)? {
            NodeKind::Control { rect, .. } => Some(rect),
            _ => None,
        }
    }

    /// Change a control's layout rect (anchors and offsets).
    pub fn set_ui_rect(&mut self, id: NodeId, rect: UiRect, key: u64) -> bool {
        let Some(NodeKind::Control { widget, .. }) = self.kind_of(id) else { return false };
        self.set_kind(id, NodeKind::Control { rect, widget }, key);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::NewNode;
    use crate::SceneTemplate;

    #[test]
    fn preview_draws_controls_where_the_game_does() {
        let dir = std::env::temp_dir().join(format!("rail-ui-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = EditScene::new(SceneTemplate::TwoD, &dir);
        let root = s.root;
        let mut pv = UiPreview::default();
        assert!(!pv.update(&s, 0.5), "no UI: nothing to draw");
        let panel = s.add_node(root, NewNode::Control("Panel")).unwrap();
        // Bottom-right corner, 200×100.
        let r = UiRect { anchor: [1.0, 1.0, 1.0, 1.0], offset: [-200.0, -100.0, 0.0, 0.0], ..UiRect::DEFAULT };
        assert!(s.set_ui_rect(panel, r, 7));
        s.end_change();
        assert!(pv.update(&s, 0.5));
        assert!(!pv.update(&s, 0.5), "cached");
        assert_eq!((pv.w, pv.h), (640, 360));
        let b = pv.layout.get(panel).unwrap();
        assert_eq!((b.x, b.y, b.w, b.h), (1080.0, 620.0, 200.0, 100.0));
        let px = |x: usize, y: usize| &pv.rgba[(y * pv.w + x) * 4..(y * pv.w + x) * 4 + 4];
        assert_eq!(px(10, 10)[3], 0, "empty: transparent");
        let inside = px(590, 335);
        // Same color and opacity as the game draws on any background.
        let widget = s.styled_widget(panel).unwrap();
        let rail_scene::Widget::Panel { color, .. } = widget else { panic!() };
        assert!((inside[3] as f32 - color.w * 255.0).abs() <= 2.0, "{inside:?} {color:?}");
        assert!((inside[0] as f32 - color.x * 255.0).abs() <= 2.0, "{inside:?} {color:?}");
        // Anchors: all four at the screen's bottom-right corner.
        assert_eq!(pv.anchor_points(&s, panel).unwrap()[0], Vec2::new(1280.0, 720.0));
        // In a VBox: placed by the container.
        let vbox = s.add_node(root, NewNode::Control("VBoxContainer")).unwrap();
        let item = s.add_node(vbox, NewNode::Control("Button")).unwrap();
        assert!(s.placed_by_container(item) && !s.placed_by_container(panel));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dragging_moves_and_resizes() {
        let start = UiRect { anchor: [0.0; 4], offset: [10.0, 10.0, 110.0, 60.0], ..UiRect::DEFAULT };
        let m = dragged_rect(&start, MOVE, Vec2::new(13.0, -3.0), None);
        assert_eq!(m.offset, [23.0, 7.0, 123.0, 57.0]);
        let m = dragged_rect(&start, MOVE, Vec2::new(13.0, -3.0), Some(8.0));
        assert_eq!(m.offset, [24.0, 8.0, 124.0, 58.0], "the top-left lands on the grid, the size stays");
        let r = dragged_rect(&start, RIGHT | BOTTOM, Vec2::new(20.0, 5.0), None);
        assert_eq!(r.offset, [10.0, 10.0, 130.0, 65.0]);
        let r = dragged_rect(&start, LEFT, Vec2::new(500.0, 0.0), None);
        assert_eq!(r.offset, [109.0, 10.0, 110.0, 60.0], "never below 1 px");
        let r = dragged_rect(&start, TOP, Vec2::new(0.0, 3.0), Some(8.0));
        assert_eq!(r.offset[1], 16.0);
    }
}

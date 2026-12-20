//! Camera2D: which part of a 2D scene the game shows.
//!
//! 2D scenes are y-down pixels; the game window shows a 1280 × 720 view
//! (`DESIGN`), scaled to fit. Without a Camera2D that view sits at
//! (0, 0)–(1280, 720). With one, the view is centered on the camera (plus
//! its offset), `zoom` times closer, kept inside its limits.

use crate::tree::{NodeId, NodeKind, SceneTree};
use rail_math::{Vec2, Vec3};

/// The 2D view size in pixels at zoom 1 (the editor's blue frame).
pub const DESIGN: Vec2 = Vec2::new(1280.0, 720.0);

/// Limits that do not limit.
pub const NO_LIMIT: f32 = 10_000_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cam2D {
    /// The camera that shows the game (the first current one wins).
    pub current: bool,
    /// 2 = things look twice as big.
    pub zoom: f32,
    /// Shift of the view from the node, in pixels.
    pub offset: Vec2,
    /// Follow speed when smoothing (0 = jump right to the node).
    pub smoothing: f32,
    /// Edges the view does not go past: left, top, right, bottom (pixels).
    pub limits: [f32; 4],
}

impl Cam2D {
    pub const DEFAULT: Cam2D = Cam2D { current: true, zoom: 1.0, offset: Vec2::new(0.0, 0.0), smoothing: 0.0, limits: [-NO_LIMIT, -NO_LIMIT, NO_LIMIT, NO_LIMIT] };

    /// Half the view in scene pixels.
    pub fn half_view(&self) -> Vec2 {
        DESIGN * (0.5 / self.zoom.max(0.01))
    }

    /// `center` moved so the view stays inside the limits (centered
    /// between them when the view is wider than they are).
    pub fn clamp(&self, center: Vec2) -> Vec2 {
        let h = self.half_view();
        let axis = |c: f32, lo: f32, hi: f32, half: f32| if hi - lo < 2.0 * half { (lo + hi) * 0.5 } else { c.clamp(lo + half, hi - half) };
        Vec2::new(axis(center.x, self.limits[0], self.limits[2], h.x), axis(center.y, self.limits[1], self.limits[3], h.y))
    }
}

impl Default for Cam2D {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// The Camera2D that shows the scene: the first visible current one, else
/// the first visible one. With the point it looks at (node + offset).
pub fn active_camera_2d(tree: &SceneTree) -> Option<(NodeId, Vec2, Cam2D)> {
    let mut first = None;
    for &id in tree.ordered() {
        let Some(n) = tree.get(id) else { continue };
        let NodeKind::Camera2D { cam } = n.kind else { continue };
        if !n.visible_in_tree() {
            continue;
        }
        let p = n.global().transform_point(Vec3::ZERO);
        let at = Vec2::new(p.x, p.y) + cam.offset;
        if cam.current {
            return Some((id, at, cam));
        }
        if first.is_none() {
            first = Some((id, at, cam));
        }
    }
    first
}

/// Where a 2D view is: its center (scene pixels) and zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View2D {
    pub center: Vec2,
    pub zoom: f32,
    /// The camera it follows (None: the fixed view).
    pub camera: Option<NodeId>,
}

impl View2D {
    pub const FIXED: View2D = View2D { center: Vec2::new(640.0, 360.0), zoom: 1.0, camera: None };

    /// Follow the active camera for `dt` seconds (`dt` = 0 snaps).
    pub fn follow(&mut self, tree: &SceneTree, dt: f32) {
        let Some((id, at, cam)) = active_camera_2d(tree) else {
            *self = View2D::FIXED;
            return;
        };
        let target = cam.clamp(at);
        let snap = self.camera != Some(id) || cam.smoothing <= 0.0 || dt <= 0.0;
        self.center = if snap { target } else { cam.clamp(self.center.lerp(target, 1.0 - (-cam.smoothing * dt).exp())) };
        self.zoom = cam.zoom.max(0.01);
        self.camera = Some(id);
    }

    /// A screen point (pixels in a `w` × `h` window) in scene pixels.
    pub fn screen_to_world(&self, p: Vec2, w: f32, h: f32) -> Vec2 {
        let s = self.scale(w, h);
        self.center + (p - Vec2::new(w, h) * 0.5) * (1.0 / s)
    }

    /// Screen pixels per scene pixel in a `w` × `h` window.
    pub fn scale(&self, w: f32, h: f32) -> f32 {
        (w / DESIGN.x).min(h / DESIGN.y) * self.zoom
    }
}

impl Default for View2D {
    fn default() -> Self {
        Self::FIXED
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Transform;

    #[test]
    fn the_view_follows_the_current_camera_inside_its_limits() {
        let mut tree = SceneTree::new(8);
        let root = tree.root();
        let mut v = View2D::default();
        v.follow(&tree, 0.1);
        assert_eq!(v, View2D::FIXED, "no camera: the fixed view");
        let cam = Cam2D { zoom: 2.0, limits: [0.0, 0.0, 2000.0, 720.0], ..Cam2D::DEFAULT };
        let a = tree.add(root, "a", NodeKind::Camera2D { cam: Cam2D { current: false, ..cam } }, Transform::from_pos(Vec3::new(100.0, 100.0, 0.0))).unwrap();
        let b = tree.add(root, "b", NodeKind::Camera2D { cam }, Transform::from_pos(Vec3::new(1000.0, 300.0, 0.0))).unwrap();
        tree.update_transforms();
        v.follow(&tree, 0.1);
        assert_eq!((v.camera, v.center, v.zoom), (Some(b), Vec2::new(1000.0, 300.0), 2.0), "the current one");
        tree.set_local(b, Transform::from_pos(Vec3::new(1950.0, 0.0, 0.0)));
        tree.update_transforms();
        v.follow(&tree, 0.1);
        assert_eq!(v.center, Vec2::new(2000.0 - 320.0, 180.0), "kept inside the limits (half view 320 x 180)");
        tree.set_visible(b, false);
        tree.update_transforms();
        v.follow(&tree, 0.1);
        assert_eq!(v.camera, Some(a), "else the first visible one");
        let wide = Cam2D { limits: [0.0, 0.0, 100.0, 100.0], ..Cam2D::DEFAULT };
        assert_eq!(wide.clamp(Vec2::new(900.0, 900.0)), Vec2::new(50.0, 50.0), "a view wider than its limits stays centered");
        // Smoothing moves part of the way.
        let mut t2 = SceneTree::new(4);
        let r = t2.root();
        let c = t2.add(r, "c", NodeKind::Camera2D { cam: Cam2D { smoothing: 5.0, ..Cam2D::DEFAULT } }, Transform::IDENTITY).unwrap();
        t2.update_transforms();
        let mut v = View2D::default();
        v.follow(&t2, 0.1);
        t2.set_local(c, Transform::from_pos(Vec3::new(100.0, 0.0, 0.0)));
        t2.update_transforms();
        v.follow(&t2, 0.1);
        assert!(v.center.x > 30.0 && v.center.x < 50.0, "{}", v.center.x);
        assert_eq!(v.screen_to_world(Vec2::new(1280.0, 720.0), 1280.0, 720.0), v.center + Vec2::new(640.0, 360.0));
    }
}

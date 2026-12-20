//! Debug > Visible Collision Shapes: wireframes of the collision shapes,
//! areas and Mesh shapes, drawn over the game (no allocation per frame).

use rail_math::{Mat4, Vec2, Vec3, Vec4};
use rail_scene::collide::{self, Geom, MeshCollider, Placed};
use rail_scene::{NodeKind, SceneTree};
use rail_ui::Canvas;

/// Bodies' shapes (light blue, as in Godot).
pub const BODY_COLOR: u32 = 0x0040_c0ff;
/// Areas (green).
pub const AREA_COLOR: u32 = 0x0060_e080;
/// Mesh shapes' triangles (darker blue).
pub const MESH_COLOR: u32 = 0x0030_80c0;
/// Most mesh triangles drawn per Mesh shape (huge levels stay fast).
const MAX_TRIANGLES: usize = 20_000;
/// Segments per circle.
const ROUND: usize = 24;

/// Where shapes land on the screen.
pub struct View {
    /// 3D: projection × view.
    pub view_proj: Mat4,
    /// 2D (y-down pixels of the design size): screen = (p - origin) × zoom.
    pub origin_2d: Vec2,
    pub zoom_2d: f32,
    pub w: f32,
    pub h: f32,
}

impl View {
    /// A 3D point on the screen, or None behind the camera.
    fn clip(&self, p: Vec3) -> Vec4 {
        self.view_proj.mul_vec4(p.extend(1.0))
    }

    fn to_screen(&self, c: Vec4) -> Vec2 {
        Vec2::new((c.x / c.w * 0.5 + 0.5) * self.w, (0.5 - c.y / c.w * 0.5) * self.h)
    }

    fn flat(&self, p: Vec3) -> Vec2 {
        Vec2::new((p.x - self.origin_2d.x) * self.zoom_2d, (p.y - self.origin_2d.y) * self.zoom_2d)
    }
}

/// Draw every enabled collision shape, area and Mesh shape of `tree`.
pub fn draw(tree: &SceneTree, meshes: &[MeshCollider], view: &View, out: &mut [u32], w: usize, h: usize) {
    let mut c = Canvas::new(out, w, h);
    for (id, node) in tree.iter() {
        let (placed, color, flat) = match node.kind {
            NodeKind::CollisionShape { flat, .. } => {
                let area = collide::owner_of(tree, id).and_then(|o| tree.get(o)).is_some_and(|o| collide::is_area(&o.kind));
                (collide::placed_shape(tree, id), if area { AREA_COLOR } else { BODY_COLOR }, flat)
            }
            NodeKind::Area { .. } => (collide::area_shape(tree, id), AREA_COLOR, false),
            NodeKind::Area2D { .. } => (collide::area_shape(tree, id), AREA_COLOR, true),
            _ => continue,
        };
        if let Some(p) = placed {
            outline(&p, flat, &mut |a, b| segment(&mut c, view, a, b, flat, color));
        }
    }
    for (_, m) in meshes {
        for t in m.triangles().iter().take(MAX_TRIANGLES) {
            for i in 0..3 {
                segment(&mut c, view, t[i], t[(i + 1) % 3], false, MESH_COLOR);
            }
        }
    }
}

/// The edges of a shape as world segments. `flat`: only its outline in
/// the z = 0 plane (2D shapes).
pub fn outline(p: &Placed, flat: bool, emit: &mut impl FnMut(Vec3, Vec3)) {
    let at = |v: Vec3| p.pos + p.rot.rotate(v);
    let ring = |center: Vec3, a: Vec3, b: Vec3, from: f32, to: f32, emit: &mut dyn FnMut(Vec3, Vec3)| {
        let step = (to - from) / ROUND as f32;
        let point = |k: usize| {
            let t = from + step * k as f32;
            at(center + a * t.cos() + b * t.sin())
        };
        for k in 0..ROUND {
            emit(point(k), point(k + 1));
        }
    };
    let tau = std::f32::consts::TAU;
    let pi = std::f32::consts::PI;
    match p.geom {
        Geom::Box { half } => {
            let corner = |i: usize| at(Vec3::new(if i & 1 == 0 { -half.x } else { half.x }, if i & 2 == 0 { -half.y } else { half.y }, if i & 4 == 0 { -half.z } else { half.z }));
            if flat {
                // The front rectangle (z = 0 side of a 2D box).
                let r = |x: f32, y: f32| at(Vec3::new(x, y, 0.0));
                let (a, b, cc, d) = (r(-half.x, -half.y), r(half.x, -half.y), r(half.x, half.y), r(-half.x, half.y));
                emit(a, b);
                emit(b, cc);
                emit(cc, d);
                emit(d, a);
            } else {
                for i in 0..8 {
                    for bit in [1, 2, 4] {
                        if i & bit == 0 {
                            emit(corner(i), corner(i | bit));
                        }
                    }
                }
            }
        }
        Geom::Sphere { r } => {
            ring(Vec3::ZERO, Vec3::X * r, Vec3::Y * r, 0.0, tau, emit);
            if !flat {
                ring(Vec3::ZERO, Vec3::X * r, Vec3::Z * r, 0.0, tau, emit);
                ring(Vec3::ZERO, Vec3::Z * r, Vec3::Y * r, 0.0, tau, emit);
            }
        }
        Geom::Capsule { r, half } => {
            let (top, bottom) = (Vec3::Y * half, -Vec3::Y * half);
            // Round ends (half circles) and the straight sides, in XY …
            ring(top, Vec3::X * r, Vec3::Y * r, 0.0, pi, emit);
            ring(bottom, Vec3::X * r, Vec3::Y * r, pi, tau, emit);
            emit(at(top + Vec3::X * r), at(bottom + Vec3::X * r));
            emit(at(top - Vec3::X * r), at(bottom - Vec3::X * r));
            if !flat {
                // … and ZY, with rings where the ends meet the middle.
                ring(top, Vec3::Z * r, Vec3::Y * r, 0.0, pi, emit);
                ring(bottom, Vec3::Z * r, Vec3::Y * r, pi, tau, emit);
                emit(at(top + Vec3::Z * r), at(bottom + Vec3::Z * r));
                emit(at(top - Vec3::Z * r), at(bottom - Vec3::Z * r));
                ring(top, Vec3::X * r, Vec3::Z * r, 0.0, tau, emit);
                ring(bottom, Vec3::X * r, Vec3::Z * r, 0.0, tau, emit);
            }
        }
    }
}

/// One world segment on the screen: cut at the camera's near side and
/// at the screen's edges.
fn segment(c: &mut Canvas, view: &View, a: Vec3, b: Vec3, flat: bool, color: u32) {
    let (sa, sb) = if flat {
        (view.flat(a), view.flat(b))
    } else {
        let (mut ca, mut cb) = (view.clip(a), view.clip(b));
        const NEAR: f32 = 1e-3;
        if ca.w < NEAR && cb.w < NEAR {
            return;
        }
        if ca.w < NEAR || cb.w < NEAR {
            let t = (NEAR - ca.w) / (cb.w - ca.w);
            let cut = ca + (cb - ca) * t;
            if ca.w < NEAR {
                ca = cut;
            } else {
                cb = cut;
            }
        }
        (view.to_screen(ca), view.to_screen(cb))
    };
    let Some((sa, sb)) = clip_to_screen(sa, sb, view.w, view.h) else { return };
    c.line(sa.x as i32, sa.y as i32, sb.x as i32, sb.y as i32, color);
}

/// The part of the segment inside the screen (Liang–Barsky).
fn clip_to_screen(a: Vec2, b: Vec2, w: f32, h: f32) -> Option<(Vec2, Vec2)> {
    if !(a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite()) {
        return None;
    }
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-d.x, a.x), (d.x, w - 1.0 - a.x), (-d.y, a.y), (d.y, h - 1.0 - a.y)] {
        if p.abs() < 1e-9 {
            if q < 0.0 {
                return None;
            }
            continue;
        }
        let r = q / p;
        if p < 0.0 {
            t0 = t0.max(r);
        } else {
            t1 = t1.min(r);
        }
        if t0 > t1 {
            return None;
        }
    }
    Some((a + d * t0, a + d * t1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_scene::{Body, Shape, Transform};

    #[test]
    fn shapes_draw_where_the_camera_sees_them() {
        let mut t = SceneTree::new(16);
        let root = t.root();
        let b = t.add(root, "Box", NodeKind::StaticBody { body: Body::DEFAULT }, Transform::default()).unwrap();
        t.add(b, "Shape", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::splat(1.0) }, flat: false, disabled: false }, Transform::default()).unwrap();
        t.add(b, "Off", NodeKind::CollisionShape { shape: Shape::Sphere { radius: 1.0 }, flat: false, disabled: true }, Transform::from_pos(Vec3::new(30.0, 0.0, 0.0))).unwrap();
        t.add(root, "Zone", NodeKind::Area { half: Vec3::splat(0.5), mask: 1 }, Transform::from_pos(Vec3::new(0.0, 3.0, 0.0))).unwrap();
        t.update_transforms();
        let (w, h) = (160usize, 90usize);
        let view = View {
            view_proj: Mat4::perspective_rh(1.0, w as f32 / h as f32, 0.1, 100.0) * Mat4::look_at_rh(Vec3::new(0.0, 1.0, 8.0), Vec3::new(0.0, 1.0, 0.0), Vec3::Y),
            origin_2d: Vec2::ZERO,
            zoom_2d: 1.0,
            w: w as f32,
            h: h as f32,
        };
        let mut out = vec![0x00ff_ffff; w * h];
        draw(&t, &[], &view, &mut out, w, h);
        let count = |c: u32| out.iter().filter(|p| **p == c).count();
        assert!(count(BODY_COLOR) > 100, "the box: {}", count(BODY_COLOR));
        assert!(count(AREA_COLOR) > 30, "the area: {}", count(AREA_COLOR));
        // The middle of the box is empty (wireframe), the far-right sphere is disabled.
        assert_eq!(out[(h / 2 + 8) * w + w / 2], 0x00ff_ffff);
        assert!((0..h).all(|y| out[y * w + w - 1] == 0x00ff_ffff));
        // Behind the camera: nothing, and no panic.
        let back = View { view_proj: Mat4::perspective_rh(1.0, 1.0, 0.1, 100.0) * Mat4::look_at_rh(Vec3::new(0.0, 0.0, 8.0), Vec3::new(0.0, 0.0, 20.0), Vec3::Y), ..view };
        let mut out = vec![0x00ff_ffff; w * h];
        draw(&t, &[], &back, &mut out, w, h);
        assert!(out.iter().all(|p| *p == 0x00ff_ffff));
    }

    #[test]
    fn flat_shapes_use_the_2d_view() {
        let mut t = SceneTree::new(8);
        let root = t.root();
        let b = t.add(root, "Floor", NodeKind::StaticBody { body: Body { flat: true, ..Body::DEFAULT } }, Transform::from_pos(Vec3::new(640.0, 600.0, 0.0))).unwrap();
        t.add(b, "Shape", NodeKind::CollisionShape { shape: Shape::Box { half: Vec3::new(200.0, 20.0, 0.0) }, flat: true, disabled: false }, Transform::default()).unwrap();
        t.update_transforms();
        let (w, h) = (640usize, 360usize);
        let view = View { view_proj: Mat4::IDENTITY, origin_2d: Vec2::ZERO, zoom_2d: 0.5, w: w as f32, h: h as f32 };
        let mut out = vec![0u32; w * h];
        draw(&t, &[], &view, &mut out, w, h);
        // Top edge at y = (600 - 20) × 0.5 = 290, from x = 220 to 420.
        assert_eq!(out[290 * w + 320], BODY_COLOR);
        assert_eq!(out[290 * w + 200], 0);
        assert_eq!(out[300 * w + 320], 0, "only the outline");
    }
}

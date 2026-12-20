//! Small editors for values that change over time: a four-point curve and
//! a four-stop color gradient (particles' size and color over their life).

use crate::theme;
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke};

/// A curve through four points at 0, 1/3, 2/3 and 1 (x); drag a point up
/// or down. Values from 0 to `max`. Returns the changed point's drag id.
pub fn curve_editor(ui: &mut egui::Ui, id: egui::Id, c: &mut [f32; 4], max: f32) -> Option<u64> {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(260.0), 90.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, theme::overlay_bg());
    // 1 and 0 lines.
    let y_of = |v: f32| rect.bottom() - (v / max).clamp(0.0, 1.0) * (rect.height() - 8.0) - 4.0;
    for (v, a) in [(1.0, 70u8), (0.0, 40)] {
        let y = y_of(v);
        p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0_f32, Color32::from_white_alpha(a)));
    }
    let pts: Vec<Pos2> = (0..4).map(|i| Pos2::new(rect.left() + 6.0 + (rect.width() - 12.0) * i as f32 / 3.0, y_of(c[i]))).collect();
    p.add(egui::Shape::line(pts.clone(), Stroke::new(2.0_f32, theme::accent())));
    let mut changed = None;
    for (i, pt) in pts.iter().enumerate() {
        let r = ui.interact(Rect::from_center_size(*pt, egui::vec2(14.0, 14.0)), id.with(i), Sense::drag());
        if r.dragged() {
            if let Some(m) = r.interact_pointer_pos() {
                let v = ((rect.bottom() - 4.0 - m.y) / (rect.height() - 8.0) * max).clamp(0.0, max);
                c[i] = (v * 100.0).round() / 100.0;
                changed = Some(r.id.value());
            }
        }
        let hot = r.hovered() || r.dragged();
        p.circle_filled(*pt, if hot { 6.0 } else { 4.5 }, if hot { Color32::WHITE } else { theme::accent() });
        r.on_hover_text(format!("{:.2}× at {}% of its life", c[i], i * 100 / 3));
    }
    changed
}

/// Four color stops (0xAARRGGBB) at 0, 1/3, 2/3 and 1, drawn as a bar with
/// a color button under each stop. Returns true when one changed.
pub fn gradient_editor(ui: &mut egui::Ui, g: &mut [u32; 4]) -> bool {
    let w = ui.available_width().min(260.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 22.0), Sense::hover());
    let p = ui.painter_at(rect);
    // A checkerboard under it shows the opacity.
    let s = 6.0;
    let mut y = rect.top();
    let mut row = 0;
    while y < rect.bottom() {
        let mut x = rect.left();
        let mut col = row;
        while x < rect.right() {
            let r = Rect::from_min_max(Pos2::new(x, y), Pos2::new((x + s).min(rect.right()), (y + s).min(rect.bottom())));
            p.rect_filled(r, 0.0, if col % 2 == 0 { Color32::from_gray(90) } else { Color32::from_gray(150) });
            x += s;
            col += 1;
        }
        y += s;
        row += 1;
    }
    let steps = 48;
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let (c, a) = rail_scene::gradient_at(g, t0 + 0.5 / steps as f32);
        let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
        let r = Rect::from_min_max(Pos2::new(rect.left() + rect.width() * t0, rect.top()), Pos2::new(rect.left() + rect.width() * (i + 1) as f32 / steps as f32, rect.bottom()));
        p.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(b(c.x), b(c.y), b(c.z), b(a)));
    }
    p.rect_stroke(rect, 2.0, Stroke::new(1.0_f32, Color32::from_gray(60)), egui::StrokeKind::Outside);
    let mut changed = false;
    ui.horizontal(|ui| {
        let gap = ((w - 4.0 * 34.0) / 3.0).max(2.0);
        ui.spacing_mut().item_spacing.x = gap;
        for (i, stop) in g.iter_mut().enumerate() {
            let mut c = Color32::from_rgba_unmultiplied((*stop >> 16) as u8, (*stop >> 8) as u8, *stop as u8, (*stop >> 24) as u8);
            let r = egui::color_picker::color_edit_button_srgba(ui, &mut c, egui::color_picker::Alpha::OnlyBlend);
            if r.changed() {
                let [rr, gg, bb, aa] = c.to_srgba_unmultiplied();
                *stop = (aa as u32) << 24 | (rr as u32) << 16 | (gg as u32) << 8 | bb as u32;
                changed = true;
            }
            r.on_hover_text(format!("Color at {}% of its life (with its opacity)", i * 100 / 3));
        }
    });
    changed
}

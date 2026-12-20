//! UI controls in a scene (`NodeKind::Control`): layout (anchors, offsets,
//! containers), drawing, and finding the control under a point.
//!
//! Layout works in design units (e.g. a 1280×720 screen); `draw` scales to
//! pixels. Containers place their children: VBox/HBox stack them (children
//! with `expand` share the spare room), Grid fills rows of `columns`,
//! Margin insets them, Center centres them at their minimum size.

use crate::font::SdfFont;
use crate::paint::UiCanvas;
use rail_math::{Vec2, Vec4};
use rail_render::{TextureHandle, TextureStore};
use rail_scene::{NodeId, NodeKind, SceneTree, Stretch, Theme, UiAlign, UiRect, Widget};
use std::sync::OnceLock;
use std::collections::HashMap;

/// A box in design units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl UiBox {
    pub fn contains(&self, p: Vec2) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.x + self.w && p.y < self.y + self.h
    }
}

/// Where every visible control is, in drawing order.
#[derive(Clone, Debug, Default)]
pub struct UiLayout {
    pub boxes: Vec<(NodeId, UiBox)>,
    /// The screen in design units.
    pub screen: Vec2,
}

impl UiLayout {
    pub fn get(&self, id: NodeId) -> Option<UiBox> {
        self.boxes.iter().find(|b| b.0 == id).map(|b| b.1)
    }

    /// The topmost control under `p` that `want` accepts.
    pub fn hit(&self, p: Vec2, want: impl Fn(NodeId) -> bool) -> Option<NodeId> {
        self.boxes.iter().rev().find(|(id, b)| b.contains(p) && want(*id)).map(|b| b.0)
    }
}

/// Interaction state the drawing shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiState {
    pub hover: Option<NodeId>,
    pub pressed: Option<NodeId>,
    pub focus: Option<NodeId>,
    /// The mouse button was down last frame.
    pub was_down: bool,
}

/// Pointer and keys for one frame. Key fields are "pressed this frame".
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UiInput {
    /// Pointer in design units (None: outside the game).
    pub pointer: Option<Vec2>,
    /// Left button held.
    pub down: bool,
    /// Tab (with `shift`: backwards), arrows, and Enter/Space.
    pub next: bool,
    pub prev: bool,
    pub activate: bool,
}

/// What happened to a control (scripts get these as signals).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEvent {
    /// A button was clicked (pressed and released on it), or activated
    /// with Enter/Space while it had the focus.
    Pressed(NodeId),
    ButtonDown(NodeId),
    ButtonUp(NodeId),
    MouseEntered(NodeId),
    MouseExited(NodeId),
    FocusEntered(NodeId),
    FocusExited(NodeId),
}

impl UiEvent {
    /// (node, signal name)
    pub fn signal(&self) -> (NodeId, &'static str) {
        match *self {
            UiEvent::Pressed(n) => (n, "pressed"),
            UiEvent::ButtonDown(n) => (n, "button_down"),
            UiEvent::ButtonUp(n) => (n, "button_up"),
            UiEvent::MouseEntered(n) => (n, "mouse_entered"),
            UiEvent::MouseExited(n) => (n, "mouse_exited"),
            UiEvent::FocusEntered(n) => (n, "focus_entered"),
            UiEvent::FocusExited(n) => (n, "focus_exited"),
        }
    }
}

/// A button that can be pressed.
fn enabled_button(tree: &SceneTree, id: NodeId) -> bool {
    matches!(control(tree, id), Some((_, Widget::Button { disabled: false, .. })))
}

/// Controls that catch the mouse (what is under them gets nothing).
fn catches_mouse(tree: &SceneTree, id: NodeId) -> bool {
    matches!(control(tree, id), Some((_, Widget::Button { .. } | Widget::Panel { .. })))
}

/// Move the focus to `to`, with focus events.
pub fn set_focus(state: &mut UiState, to: Option<NodeId>, events: &mut Vec<UiEvent>) {
    if state.focus == to {
        return;
    }
    if let Some(f) = state.focus {
        events.push(UiEvent::FocusExited(f));
    }
    if let Some(t) = to {
        events.push(UiEvent::FocusEntered(t));
    }
    state.focus = to;
}

/// Run one frame of pointer and keyboard on the laid-out UI.
pub fn interact(tree: &SceneTree, layout: &UiLayout, state: &mut UiState, input: &UiInput) -> Vec<UiEvent> {
    let mut ev = Vec::new();
    // Forget controls that are gone or hidden.
    let alive = |id: Option<NodeId>| id.filter(|n| layout.get(*n).is_some() && enabled_button(tree, *n));
    if state.focus.is_some() && alive(state.focus).is_none() {
        state.focus = None;
    }
    state.pressed = alive(state.pressed);
    // Hover: the topmost control catching the mouse, if it is a button.
    let hit = input.pointer.and_then(|p| layout.hit(p, |id| catches_mouse(tree, id)));
    let hover = hit.filter(|h| enabled_button(tree, *h));
    if hover != state.hover {
        if let Some(h) = alive(state.hover) {
            ev.push(UiEvent::MouseExited(h));
        }
        if let Some(h) = hover {
            ev.push(UiEvent::MouseEntered(h));
        }
        state.hover = hover;
    }
    // Mouse button.
    if input.down && !state.was_down {
        if let Some(h) = hover {
            state.pressed = Some(h);
            ev.push(UiEvent::ButtonDown(h));
            set_focus(state, Some(h), &mut ev);
        }
    } else if !input.down && state.was_down {
        if let Some(p) = state.pressed.take() {
            ev.push(UiEvent::ButtonUp(p));
            if hover == Some(p) {
                ev.push(UiEvent::Pressed(p));
            }
        }
    }
    state.was_down = input.down;
    // Keyboard: move the focus between buttons, activate the focused one.
    if input.next || input.prev {
        let buttons: Vec<NodeId> = layout.boxes.iter().map(|b| b.0).filter(|id| enabled_button(tree, *id)).collect();
        if !buttons.is_empty() {
            let i = state.focus.and_then(|f| buttons.iter().position(|b| *b == f));
            let n = buttons.len();
            let j = match (i, input.next) {
                (None, true) => 0,
                (None, false) => n - 1,
                (Some(i), true) => (i + 1) % n,
                (Some(i), false) => (i + n - 1) % n,
            };
            set_focus(state, Some(buttons[j]), &mut ev);
        }
    }
    if input.activate {
        if let Some(f) = state.focus {
            ev.push(UiEvent::Pressed(f));
        }
    }
    ev
}

/// Themes and fonts a scene's UI uses.
pub trait UiResources {
    fn theme(&self, h: u32) -> Option<&Theme>;
    /// A loaded `.rsdf` font by project path.
    fn font(&self, path: &str) -> Option<&SdfFont>;
}

/// No themes or fonts of its own: the built-in look.
pub struct BuiltinOnly;

impl UiResources for BuiltinOnly {
    fn theme(&self, _h: u32) -> Option<&Theme> {
        None
    }
    fn font(&self, _path: &str) -> Option<&SdfFont> {
        None
    }
}

fn default_theme() -> &'static Theme {
    static T: OnceLock<Theme> = OnceLock::new();
    T.get_or_init(Theme::default)
}

/// How a control looks: its widget with the theme applied, and its font.
#[derive(Clone, Copy)]
struct Look<'a> {
    widget: Widget,
    font: &'a SdfFont,
}

/// The look of every control in `order` (parents first): each control
/// uses its own theme, else the nearest one above it, else the built-in one.
fn looks<'a>(tree: &SceneTree, order: &[NodeId], res: &'a dyn UiResources) -> HashMap<NodeId, Look<'a>> {
    let mut theme_of: HashMap<NodeId, u32> = HashMap::new();
    let mut out = HashMap::new();
    for &id in order {
        let Some((rect, w)) = control(tree, id) else { continue };
        let inherited = tree.get(id).and_then(|n| n.parent()).and_then(|p| theme_of.get(&p).copied()).unwrap_or(u32::MAX);
        let h = if rect.theme != u32::MAX { rect.theme } else { inherited };
        theme_of.insert(id, h);
        let theme = res.theme(h).unwrap_or(default_theme());
        let widget = match theme.style_for(&w) {
            Some(style) => w.styled(style, rect.overrides),
            None => w,
        };
        let font = if theme.font.is_empty() { None } else { res.font(&theme.font) };
        out.insert(id, Look { widget, font: font.unwrap_or(SdfFont::builtin()) });
    }
    out
}

fn control(tree: &SceneTree, id: NodeId) -> Option<(UiRect, Widget)> {
    match tree.get(id)?.kind {
        NodeKind::Control { rect, widget } => Some((rect, widget)),
        _ => None,
    }
}

/// Visible control children of `id`.
fn kids(tree: &SceneTree, id: NodeId) -> Vec<NodeId> {
    tree.children(id).filter(|c| tree.get(*c).is_some_and(|n| n.visible && matches!(n.kind, NodeKind::Control { .. }))).collect()
}

/// Button padding (each side) for a text size.
fn button_pad(size: f32) -> Vec2 {
    Vec2::new(size * 0.8, size * 0.4)
}

/// Lay out every visible control for a `screen` of design units.
pub fn layout(tree: &SceneTree, screen: Vec2, res: &dyn UiResources) -> UiLayout {
    let order: Vec<NodeId> = tree.ordered().iter().copied().filter(|&id| tree.get(id).is_some_and(|n| n.visible_in_tree() && matches!(n.kind, NodeKind::Control { .. }))).collect();
    let look = looks(tree, &order, res);
    // Minimum sizes, children first.
    let mut min: HashMap<NodeId, Vec2> = HashMap::new();
    for &id in order.iter().rev() {
        let Some((rect, _)) = control(tree, id) else { continue };
        let Some(&Look { widget: w, font }) = look.get(&id) else { continue };
        let ks: Vec<Vec2> = kids(tree, id).iter().map(|k| min.get(k).copied().unwrap_or(Vec2::ZERO)).collect();
        let text = tree.text(id);
        let content = match w {
            Widget::Label { size, wrap, .. } => {
                if wrap {
                    Vec2::new(0.0, font.line_height(size))
                } else {
                    let (tw, th) = font.measure(text, size);
                    Vec2::new(tw, th)
                }
            }
            Widget::Button { size, .. } => {
                let (tw, th) = font.measure(text, size);
                let p = button_pad(size);
                Vec2::new(tw + 2.0 * p.x, th + 2.0 * p.y)
            }
            Widget::ProgressBar { show_text, .. } => Vec2::new(0.0, if show_text { 20.0 } else { 8.0 }),
            Widget::VBox { separation, .. } => Vec2::new(ks.iter().map(|k| k.x).fold(0.0, f32::max), ks.iter().map(|k| k.y).sum::<f32>() + separation * ks.len().saturating_sub(1) as f32),
            Widget::HBox { separation, .. } => Vec2::new(ks.iter().map(|k| k.x).sum::<f32>() + separation * ks.len().saturating_sub(1) as f32, ks.iter().map(|k| k.y).fold(0.0, f32::max)),
            Widget::Grid { columns, separation } => {
                let (cw, rh) = grid_sizes(&ks, columns.max(1) as usize);
                Vec2::new(cw.iter().sum::<f32>() + separation.x * cw.len().saturating_sub(1) as f32, rh.iter().sum::<f32>() + separation.y * rh.len().saturating_sub(1) as f32)
            }
            Widget::Margin { margin } => {
                let m = Vec2::new(ks.iter().map(|k| k.x).fold(0.0, f32::max), ks.iter().map(|k| k.y).fold(0.0, f32::max));
                Vec2::new(m.x + margin[0] + margin[2], m.y + margin[1] + margin[3])
            }
            Widget::Center => Vec2::new(ks.iter().map(|k| k.x).fold(0.0, f32::max), ks.iter().map(|k| k.y).fold(0.0, f32::max)),
            Widget::Control | Widget::Panel { .. } | Widget::TextureRect { .. } => Vec2::ZERO,
        };
        min.insert(id, Vec2::new(content.x.max(rect.min_size.x), content.y.max(rect.min_size.y)));
    }
    // Boxes, parents first.
    let full = UiBox { x: 0.0, y: 0.0, w: screen.x, h: screen.y };
    let mut boxes: HashMap<NodeId, UiBox> = HashMap::new();
    let mut out = Vec::with_capacity(order.len());
    for &id in &order {
        let Some((rect, w)) = control(tree, id) else { continue };
        let m = min.get(&id).copied().unwrap_or(Vec2::ZERO);
        let b = match boxes.get(&id) {
            // Placed by its container.
            Some(b) => *b,
            None => {
                let parent = tree.get(id).and_then(|n| n.parent()).and_then(|p| boxes.get(&p).copied()).unwrap_or(full);
                let x0 = parent.x + rect.anchor[0] * parent.w + rect.offset[0];
                let y0 = parent.y + rect.anchor[1] * parent.h + rect.offset[1];
                let x1 = parent.x + rect.anchor[2] * parent.w + rect.offset[2];
                let y1 = parent.y + rect.anchor[3] * parent.h + rect.offset[3];
                UiBox { x: x0, y: y0, w: (x1 - x0).max(m.x), h: (y1 - y0).max(m.y) }
            }
        };
        boxes.insert(id, b);
        out.push((id, b));
        if w.is_container() {
            let ks = kids(tree, id);
            let km: Vec<Vec2> = ks.iter().map(|k| min.get(k).copied().unwrap_or(Vec2::ZERO)).collect();
            let exp: Vec<bool> = ks.iter().map(|k| control(tree, *k).is_some_and(|(r, _)| r.expand)).collect();
            for (k, kb) in place(&w, b, &km, &exp).into_iter().enumerate() {
                boxes.insert(ks[k], kb);
            }
        }
    }
    UiLayout { boxes: out, screen }
}

/// Column widths and row heights of a grid.
fn grid_sizes(ks: &[Vec2], cols: usize) -> (Vec<f32>, Vec<f32>) {
    let rows = ks.len().div_ceil(cols);
    let mut cw = vec![0.0f32; cols.min(ks.len().max(1))];
    let mut rh = vec![0.0f32; rows];
    for (i, k) in ks.iter().enumerate() {
        cw[i % cols] = cw[i % cols].max(k.x);
        rh[i / cols] = rh[i / cols].max(k.y);
    }
    (cw, rh)
}

/// Boxes a container gives its children.
fn place(w: &Widget, b: UiBox, km: &[Vec2], exp: &[bool]) -> Vec<UiBox> {
    let n = km.len();
    let along = |vertical: bool, sep: f32, align: UiAlign| -> Vec<UiBox> {
        let size = |v: Vec2| if vertical { v.y } else { v.x };
        let total: f32 = km.iter().map(|k| size(*k)).sum::<f32>() + sep * n.saturating_sub(1) as f32;
        let room = if vertical { b.h } else { b.w };
        let extra = (room - total).max(0.0);
        let n_exp = exp.iter().filter(|e| **e).count();
        let mut pos = if n_exp > 0 {
            0.0
        } else {
            match align {
                UiAlign::Start => 0.0,
                UiAlign::Center => extra * 0.5,
                UiAlign::End => extra,
            }
        };
        let mut out = Vec::with_capacity(n);
        for (k, m) in km.iter().enumerate() {
            let len = size(*m) + if exp[k] && n_exp > 0 { extra / n_exp as f32 } else { 0.0 };
            out.push(if vertical { UiBox { x: b.x, y: b.y + pos, w: b.w, h: len } } else { UiBox { x: b.x + pos, y: b.y, w: len, h: b.h } });
            pos += len + sep;
        }
        out
    };
    match *w {
        Widget::VBox { separation, align } => along(true, separation, align),
        Widget::HBox { separation, align } => along(false, separation, align),
        Widget::Grid { columns, separation } => {
            let cols = columns.max(1) as usize;
            let (cw, rh) = grid_sizes(km, cols);
            (0..n)
                .map(|i| {
                    let (c, r) = (i % cols, i / cols);
                    let x = b.x + cw[..c].iter().sum::<f32>() + separation.x * c as f32;
                    let y = b.y + rh[..r].iter().sum::<f32>() + separation.y * r as f32;
                    UiBox { x, y, w: cw[c], h: rh[r] }
                })
                .collect()
        }
        Widget::Margin { margin } => (0..n).map(|_| UiBox { x: b.x + margin[0], y: b.y + margin[1], w: (b.w - margin[0] - margin[2]).max(0.0), h: (b.h - margin[1] - margin[3]).max(0.0) }).collect(),
        Widget::Center => km.iter().map(|m| UiBox { x: b.x + (b.w - m.x) * 0.5, y: b.y + (b.h - m.y) * 0.5, w: m.x, h: m.y }).collect(),
        _ => Vec::new(),
    }
}

fn mix(a: Vec4, b: Vec4, t: f32) -> Vec4 {
    Vec4::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t, a.z + (b.z - a.z) * t, a.w)
}

/// Draw text lines in a box with alignment.
#[allow(clippy::too_many_arguments)]
fn text_in(c: &mut UiCanvas, font: &SdfFont, b: UiBox, s: f32, text: &str, size: f32, color: Vec4, align: UiAlign, valign: UiAlign, wrap: bool) {
    let px = size * s;
    let lines = font.wrap(text, size, wrap.then_some(b.w));
    let lh = font.line_height(px);
    let total = lh * lines.len() as f32;
    let (bx, by, bw, bh) = (b.x * s, b.y * s, b.w * s, b.h * s);
    let mut y = match valign {
        UiAlign::Start => by,
        UiAlign::Center => by + (bh - total) * 0.5,
        UiAlign::End => by + bh - total,
    };
    for l in &lines {
        let w = font.line_width(l, px);
        let x = match align {
            UiAlign::Start => bx,
            UiAlign::Center => bx + (bw - w) * 0.5,
            UiAlign::End => bx + bw - w,
        };
        c.text(font, x, y, px, color, l);
        y += lh;
    }
}

/// Draw every control of `layout` at `scale` pixels per design unit.
pub fn draw(tree: &SceneTree, layout: &UiLayout, c: &mut UiCanvas, res: &dyn UiResources, textures: Option<&TextureStore>, scale: f32, state: &UiState) {
    let s = scale;
    let order: Vec<NodeId> = layout.boxes.iter().map(|b| b.0).collect();
    let look = looks(tree, &order, res);
    for &(id, b) in &layout.boxes {
        let Some(&Look { widget: w, font }) = look.get(&id) else { continue };
        let (x, y, bw, bh) = (b.x * s, b.y * s, b.w * s, b.h * s);
        match w {
            Widget::Panel { color, border, border_width, radius } => {
                c.fill_rect(x, y, bw, bh, radius * s, color);
                c.stroke_rect(x, y, bw, bh, radius * s, border_width * s, border);
            }
            Widget::Label { color, size, align, valign, wrap } => text_in(c, font, b, s, tree.text(id), size, color, align, valign, wrap),
            Widget::Button { color, text_color, size, radius, disabled } => {
                let white = Vec4::new(1.0, 1.0, 1.0, color.w);
                let black = Vec4::new(0.0, 0.0, 0.0, color.w);
                let mut bg = color;
                let mut fg = text_color;
                if disabled {
                    bg = mix(bg, Vec4::new(0.4, 0.4, 0.4, bg.w), 0.6);
                    fg.w *= 0.5;
                } else if state.pressed == Some(id) {
                    bg = mix(bg, black, 0.25);
                } else if state.hover == Some(id) {
                    bg = mix(bg, white, 0.15);
                }
                c.fill_rect(x, y, bw, bh, radius * s, bg);
                if state.focus == Some(id) && !disabled {
                    c.stroke_rect(x, y, bw, bh, radius * s, 2.0 * s, Vec4::new(1.0, 1.0, 1.0, 0.85));
                }
                text_in(c, font, b, s, tree.text(id), size, fg, UiAlign::Center, UiAlign::Center, false);
            }
            Widget::ProgressBar { value, max, fill, back, radius, show_text } => {
                let t = if max > 0.0 { (value / max).clamp(0.0, 1.0) } else { 0.0 };
                c.fill_rect(x, y, bw, bh, radius * s, back);
                if t > 0.0 {
                    c.fill_rect(x, y, (bw * t).max(radius * s * 2.0).min(bw), bh, radius * s, fill);
                }
                if show_text {
                    let size = (b.h * 0.7).clamp(8.0, 18.0);
                    text_in(c, font, b, s, &format!("{:.0}%", t * 100.0), size, Vec4::new(1.0, 1.0, 1.0, 1.0), UiAlign::Center, UiAlign::Center, false);
                }
            }
            Widget::TextureRect { texture, tint, stretch } => {
                let Some(img) = textures.and_then(|t| t.get(TextureHandle(texture))) else { continue };
                if img.w == 0 || img.h == 0 {
                    continue;
                }
                let linear = textures.is_some_and(|t| t.sampler(TextureHandle(texture)).linear);
                let (iw, ih) = (img.w as f32 * s, img.h as f32 * s);
                match stretch {
                    Stretch::Scale => c.image_tex(x, y, bw, bh, TextureHandle(texture), img, tint, linear),
                    Stretch::Keep | Stretch::Cover => {
                        let k = if stretch == Stretch::Keep { (bw / iw).min(bh / ih) } else { (bw / iw).max(bh / ih) };
                        let (w2, h2) = (iw * k, ih * k);
                        c.set_clip(Some((x, y, bw, bh)));
                        c.image_tex(x + (bw - w2) * 0.5, y + (bh - h2) * 0.5, w2, h2, TextureHandle(texture), img, tint, linear);
                        c.set_clip(None);
                    }
                    Stretch::Tile => {
                        c.set_clip(Some((x, y, bw, bh)));
                        let mut ty = y;
                        while ty < y + bh {
                            let mut tx = x;
                            while tx < x + bw {
                                c.image_tex(tx, ty, iw, ih, TextureHandle(texture), img, tint, linear);
                                tx += iw.max(1.0);
                            }
                            ty += ih.max(1.0);
                        }
                        c.set_clip(None);
                    }
                }
            }
            Widget::Control | Widget::VBox { .. } | Widget::HBox { .. } | Widget::Grid { .. } | Widget::Margin { .. } | Widget::Center => {}
        }
    }
}

/// Design screen for an output size: the design height/width that keeps
/// the design's scale, and the scale (pixels per design unit).
pub fn fit_screen(out_w: usize, out_h: usize, design: Vec2) -> (Vec2, f32) {
    let s = (out_w as f32 / design.x.max(1.0)).min(out_h as f32 / design.y.max(1.0)).max(1e-3);
    (Vec2::new(out_w as f32 / s, out_h as f32 / s), s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rail_scene::Transform;

    fn add(t: &mut SceneTree, parent: NodeId, name: &str, rect: UiRect, w: &str) -> NodeId {
        t.add(parent, name, NodeKind::Control { rect, widget: Widget::default_of(w).unwrap() }, Transform::IDENTITY).unwrap()
    }

    #[test]
    fn anchors_containers_and_hits() {
        let mut t = SceneTree::new(64);
        let root = t.root();
        let font = SdfFont::builtin();
        // Top-right corner badge: anchors at the right edge.
        let badge = add(&mut t, root, "badge", UiRect { anchor: [1.0, 0.0, 1.0, 0.0], offset: [-110.0, 10.0, -10.0, 40.0], ..UiRect::DEFAULT }, "Panel");
        // Centred menu: a VBox with a title, a button that expands and a bar.
        let menu = add(&mut t, root, "menu", UiRect { anchor: [0.5; 4], offset: [-100.0, -100.0, 100.0, 100.0], ..UiRect::DEFAULT }, "VBoxContainer");
        let title = add(&mut t, menu, "title", UiRect::DEFAULT, "Label");
        t.set_text(title, "Menu");
        let play = add(&mut t, menu, "play", UiRect { expand: true, ..UiRect::DEFAULT }, "Button");
        t.set_text(play, "Play");
        let bar = add(&mut t, menu, "bar", UiRect { min_size: Vec2::new(0.0, 20.0), ..UiRect::DEFAULT }, "ProgressBar");
        let hidden = add(&mut t, menu, "hidden", UiRect::DEFAULT, "Button");
        t.set_visible(hidden, false);
        // A Margin filling the screen with a Center inside.
        let m = add(&mut t, root, "m", UiRect::FULL, "MarginContainer");
        let c = add(&mut t, m, "c", UiRect::DEFAULT, "CenterContainer");
        let dot = add(&mut t, c, "dot", UiRect { min_size: Vec2::new(10.0, 10.0), ..UiRect::DEFAULT }, "Panel");
        t.update_transforms();
        let l = layout(&t, Vec2::new(1280.0, 720.0), &BuiltinOnly);
        assert_eq!(l.get(badge), Some(UiBox { x: 1170.0, y: 10.0, w: 100.0, h: 30.0 }));
        let mb = l.get(menu).unwrap();
        assert_eq!((mb.x, mb.y, mb.w, mb.h), (540.0, 260.0, 200.0, 200.0));
        let (tb, pb, bb) = (l.get(title).unwrap(), l.get(play).unwrap(), l.get(bar).unwrap());
        assert_eq!((tb.y, tb.w), (260.0, 200.0), "children fill the width");
        assert!((tb.h - font.line_height(20.0)).abs() < 1e-3, "label is as tall as its text");
        assert_eq!(bb.h, 20.0);
        assert!((bb.y + bb.h - 460.0).abs() < 1e-3, "the expanding button pushes the bar to the bottom");
        assert!((pb.y - (tb.y + tb.h + 8.0)).abs() < 1e-3);
        assert!(l.get(hidden).is_none(), "hidden controls are not laid out");
        let db = l.get(dot).unwrap();
        assert_eq!((db.x, db.y, db.w, db.h), (635.0, 355.0, 10.0, 10.0), "centred inside the margins");
        // Topmost first.
        assert_eq!(l.hit(Vec2::new(640.0, 360.0), |_| true), Some(dot));
        assert_eq!(l.hit(Vec2::new(640.0, 360.0), |id| id == play || id == menu), Some(play));
        assert_eq!(l.hit(Vec2::new(5.0, 5.0), |id| id == badge), None);
        // A wider screen keeps the badge on the right edge.
        let (screen, s) = fit_screen(2560, 1080, Vec2::new(1280.0, 720.0));
        assert_eq!(s, 1.5);
        let l2 = layout(&t, screen, &BuiltinOnly);
        assert!((l2.get(badge).unwrap().x - (screen.x - 110.0)).abs() < 1e-3);
    }

    #[test]
    fn drawing_shows_controls() {
        let mut t = SceneTree::new(16);
        let root = t.root();
        let p = add(&mut t, root, "p", UiRect { offset: [0.0, 0.0, 40.0, 20.0], ..UiRect::DEFAULT }, "Panel");
        let b = add(&mut t, root, "b", UiRect { offset: [0.0, 30.0, 40.0, 50.0], ..UiRect::DEFAULT }, "Button");
        t.set_text(b, "Go");
        let mut store = TextureStore::new();
        let h = store.add(rail_render::Image::new(2, 2, 0xff00ff00));
        if let Some(n) = t.get_mut(root) {
            n.visible = true;
        }
        let tr = t.add(root, "img", NodeKind::Control { rect: UiRect { offset: [50.0, 0.0, 70.0, 20.0], ..UiRect::DEFAULT }, widget: Widget::TextureRect { texture: h.0, tint: Vec4::new(1.0, 1.0, 1.0, 1.0), stretch: Stretch::Scale } }, Transform::IDENTITY).unwrap();
        t.update_transforms();
        let l = layout(&t, Vec2::new(80.0, 60.0), &BuiltinOnly);
        let (w, hgt) = (160usize, 120usize);
        let mut px = vec![0u32; w * hgt];
        let mut c = UiCanvas::new(&mut px, w, hgt);
        draw(&t, &l, &mut c, &BuiltinOnly, Some(&store), 2.0, &UiState { hover: Some(b), ..Default::default() });
        let _ = (p, tr);
        assert_ne!(px[20 * w + 40], 0, "panel");
        assert_eq!(px[20 * w + 120], 0x00ff00, "image, scaled ×2");
        // The hovered button is lighter than its color.
        let c = px[80 * w + 8];
        assert!(((c >> 16) & 0xff) > (0.25 * 255.0) as u32, "{c:06x}");
    }

    #[test]
    fn clicks_hover_focus_and_keys() {
        let mut t = SceneTree::new(32);
        let root = t.root();
        let a = add(&mut t, root, "a", UiRect { offset: [0.0, 0.0, 100.0, 40.0], ..UiRect::DEFAULT }, "Button");
        let b = add(&mut t, root, "b", UiRect { offset: [0.0, 50.0, 100.0, 90.0], ..UiRect::DEFAULT }, "Button");
        let off = add(&mut t, root, "off", UiRect { offset: [0.0, 100.0, 100.0, 140.0], ..UiRect::DEFAULT }, "Button");
        if let Some(NodeKind::Control { widget: Widget::Button { disabled, .. }, .. }) = t.get_mut(off).map(|n| &mut n.kind) {
            *disabled = true;
        }
        // A panel over the lower half of "b" blocks it.
        let cover = add(&mut t, root, "cover", UiRect { offset: [0.0, 70.0, 100.0, 95.0], ..UiRect::DEFAULT }, "Panel");
        t.update_transforms();
        let l = layout(&t, Vec2::new(200.0, 200.0), &BuiltinOnly);
        let mut st = UiState::default();
        let at = |x: f32, y: f32, down: bool| UiInput { pointer: Some(Vec2::new(x, y)), down, ..Default::default() };
        assert_eq!(interact(&t, &l, &mut st, &at(10.0, 10.0, false)), vec![UiEvent::MouseEntered(a)]);
        assert_eq!(interact(&t, &l, &mut st, &at(10.0, 10.0, true)), vec![UiEvent::ButtonDown(a), UiEvent::FocusEntered(a)]);
        assert_eq!(interact(&t, &l, &mut st, &at(12.0, 12.0, false)), vec![UiEvent::ButtonUp(a), UiEvent::Pressed(a)]);
        // Press on a, release elsewhere: no click.
        interact(&t, &l, &mut st, &at(10.0, 10.0, true));
        let e = interact(&t, &l, &mut st, &at(150.0, 150.0, false));
        assert!(e.contains(&UiEvent::ButtonUp(a)) && !e.contains(&UiEvent::Pressed(a)), "{e:?}");
        // Blocked by the panel, and disabled buttons don't hover.
        assert_eq!(interact(&t, &l, &mut st, &at(10.0, 80.0, false)), vec![]);
        assert_eq!(st.hover, None);
        assert_eq!(interact(&t, &l, &mut st, &at(10.0, 60.0, false)), vec![UiEvent::MouseEntered(b)]);
        assert_eq!(interact(&t, &l, &mut st, &at(10.0, 120.0, false)), vec![UiEvent::MouseExited(b)]);
        // Keyboard: Tab goes a → b → a (skipping the disabled one); Enter presses.
        let keys = |next: bool, prev: bool, activate: bool| UiInput { next, prev, activate, ..Default::default() };
        assert_eq!(interact(&t, &l, &mut st, &keys(true, false, false)), vec![UiEvent::FocusExited(a), UiEvent::FocusEntered(b)]);
        assert_eq!(interact(&t, &l, &mut st, &keys(true, false, true)), vec![UiEvent::FocusExited(b), UiEvent::FocusEntered(a), UiEvent::Pressed(a)]);
        assert_eq!(interact(&t, &l, &mut st, &keys(false, true, false)), vec![UiEvent::FocusExited(a), UiEvent::FocusEntered(b)]);
        // A hidden focused button loses the focus.
        t.set_visible(b, false);
        t.update_transforms();
        let l = layout(&t, Vec2::new(200.0, 200.0), &BuiltinOnly);
        interact(&t, &l, &mut st, &UiInput::default());
        assert_eq!(st.focus, None);
        let _ = cover;
    }

    struct Themes(Vec<Theme>, SdfFont);
    impl UiResources for Themes {
        fn theme(&self, h: u32) -> Option<&Theme> {
            self.0.get(h as usize)
        }
        fn font(&self, path: &str) -> Option<&SdfFont> {
            (path == "big.rsdf").then_some(&self.1)
        }
    }

    #[test]
    fn themes_style_subtrees_and_overrides_win() {
        let mut big = Theme::default();
        if let Widget::Label { size, .. } = &mut big.styles[1] {
            *size = 40.0;
        }
        let mut small = Theme::default();
        if let Widget::Label { size, .. } = &mut small.styles[1] {
            *size = 10.0;
        }
        // The second theme uses a font with every glyph twice as wide.
        small.font = "big.rsdf".into();
        let mut wide = SdfFont::builtin().clone();
        wide.em /= 2.0;
        let res = Themes(vec![big, small], wide);
        let mut t = SceneTree::new(32);
        let root = t.root();
        let top = add(&mut t, root, "top", UiRect { theme: 0, ..UiRect::FULL }, "Control");
        let flat = UiRect { offset: [0.0, 0.0, 100.0, 0.0], ..UiRect::DEFAULT };
        let a = add(&mut t, top, "a", flat, "Label");
        let own = add(&mut t, top, "own", UiRect { overrides: 0b10, ..flat }, "Label");
        let inner = add(&mut t, top, "inner", UiRect { theme: 1, ..UiRect::FULL }, "Control");
        let b = add(&mut t, inner, "b", flat, "Label");
        for (n, txt) in [(a, "Hi"), (own, "Hi"), (b, "Hi")] {
            t.set_text(n, txt);
        }
        t.update_transforms();
        let f = SdfFont::builtin();
        let l = layout(&t, Vec2::new(1280.0, 720.0), &res);
        assert!((l.get(a).unwrap().h - f.line_height(40.0)).abs() < 1e-3, "theme size 40");
        assert!((l.get(own).unwrap().h - f.line_height(20.0)).abs() < 1e-3, "its own size (20) wins");
        let lb = layout(&t, Vec2::new(1280.0, 720.0), &BuiltinOnly);
        assert!((lb.get(a).unwrap().h - f.line_height(20.0)).abs() < 1e-3, "no themes: built-in look");
        // The inner theme: size 10 with the double-wide font.
        let look = looks(&t, &[top, a, own, inner, b], &res);
        assert!(matches!(look[&b].widget, Widget::Label { size, .. } if size == 10.0));
        assert!((look[&b].font.line_width("Hi", 10.0) - 2.0 * f.line_width("Hi", 10.0)).abs() < 1e-3);
    }
}

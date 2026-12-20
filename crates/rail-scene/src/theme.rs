//! UI themes (`.rtheme`): the look of Panels, Labels, Buttons and
//! ProgressBars, and the font, for a control and everything inside it.
//! A control keeps its own value for a style field only when it overrides
//! that field (see `UiRect::overrides`).
//!
//! ```text
//! Theme(
//!     font: "fonts/Baloo.rsdf",
//!     Panel: (color: (0.1, 0.1, 0.15, 0.9), border: (1, 1, 1, 0.2), border_width: 2, radius: 12),
//!     Label: (color: (1, 1, 1, 1), size: 22),
//!     Button: (color: (0.9, 0.4, 0.2, 1), text_color: (1, 1, 1, 1), size: 22, radius: 10),
//!     ProgressBar: (fill: (0.3, 0.8, 0.4, 1), back: (0, 0, 0, 0.6), radius: 6),
//! )
//! ```

use crate::tree::Widget;
use rail_assets::Value;
use rail_math::Vec4;

/// The four themed types, in this order.
pub const THEMED: [&str; 4] = ["Panel", "Label", "Button", "ProgressBar"];

#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// `.rsdf` font file (project-relative); empty = the built-in font.
    pub font: String,
    /// Styles of `THEMED`, in order.
    pub styles: [Widget; 4],
}

impl Default for Theme {
    fn default() -> Self {
        Theme { font: String::new(), styles: THEMED.map(|t| Widget::default_of(t).expect("themed type")) }
    }
}

fn rgba(c: Vec4) -> Value {
    Value::tup(&[c.x, c.y, c.z, c.w])
}

fn read_rgba(v: &Value) -> Result<Vec4, String> {
    let n: Result<Vec<f32>, _> = v.items().iter().map(|x| x.as_f32().ok_or("colors are (r, g, b) or (r, g, b, a)")).collect();
    let n = n?;
    match n.len() {
        3 => Ok(Vec4::new(n[0], n[1], n[2], 1.0)),
        4 => Ok(Vec4::new(n[0], n[1], n[2], n[3])),
        _ => Err("colors are (r, g, b) or (r, g, b, a)".into()),
    }
}

impl Theme {
    /// The theme's style for a widget's type (None for types it doesn't style).
    pub fn style_for(&self, w: &Widget) -> Option<&Widget> {
        let i = THEMED.iter().position(|t| *t == w.type_name())?;
        Some(&self.styles[i])
    }

    /// Read a style field (by `Widget::style_fields` name) of a style.
    pub fn field(style: &Widget, name: &str) -> Option<Value> {
        Some(match (style, name) {
            (Widget::Panel { color, .. } | Widget::Label { color, .. } | Widget::Button { color, .. }, "color") => rgba(*color),
            (Widget::Panel { border, .. }, "border") => rgba(*border),
            (Widget::Panel { border_width, .. }, "border_width") => Value::num(*border_width),
            (Widget::Panel { radius, .. } | Widget::Button { radius, .. } | Widget::ProgressBar { radius, .. }, "radius") => Value::num(*radius),
            (Widget::Label { size, .. } | Widget::Button { size, .. }, "size") => Value::num(*size),
            (Widget::Button { text_color, .. }, "text_color") => rgba(*text_color),
            (Widget::ProgressBar { fill, .. }, "fill") => rgba(*fill),
            (Widget::ProgressBar { back, .. }, "back") => rgba(*back),
            _ => return None,
        })
    }

    /// Set a style field from a file value.
    pub fn set_field(style: &mut Widget, name: &str, v: &Value) -> Result<(), String> {
        let num = |v: &Value| v.as_f32().ok_or_else(|| format!("{name} must be a number"));
        match (style, name) {
            (Widget::Panel { color, .. } | Widget::Label { color, .. } | Widget::Button { color, .. }, "color") => *color = read_rgba(v)?,
            (Widget::Panel { border, .. }, "border") => *border = read_rgba(v)?,
            (Widget::Panel { border_width, .. }, "border_width") => *border_width = num(v)?.max(0.0),
            (Widget::Panel { radius, .. } | Widget::Button { radius, .. } | Widget::ProgressBar { radius, .. }, "radius") => *radius = num(v)?.max(0.0),
            (Widget::Label { size, .. } | Widget::Button { size, .. }, "size") => *size = num(v)?.clamp(1.0, 512.0),
            (Widget::Button { text_color, .. }, "text_color") => *text_color = read_rgba(v)?,
            (Widget::ProgressBar { fill, .. }, "fill") => *fill = read_rgba(v)?,
            (Widget::ProgressBar { back, .. }, "back") => *back = read_rgba(v)?,
            (w, n) => return Err(format!("{} has no style '{n}'", w.type_name())),
        }
        Ok(())
    }

    pub fn parse(src: &str) -> Result<Theme, String> {
        let v = rail_assets::parse_ron(src).map_err(|e| e.to_string())?;
        if v.name() != Some("Theme") {
            return Err("a theme file must contain Theme(..)".into());
        }
        let mut t = Theme { font: v.get("font").and_then(|f| f.as_str()).unwrap_or("").to_string(), ..Theme::default() };
        for (i, ty) in THEMED.iter().enumerate() {
            let Some(s) = v.get(ty) else { continue };
            for (k, x) in s.fields() {
                Theme::set_field(&mut t.styles[i], k, x).map_err(|e| format!("{ty}: {e}"))?;
            }
        }
        Ok(t)
    }

    pub fn to_ron(&self) -> String {
        let mut f = vec![("font", Value::str(&self.font))];
        for (i, ty) in THEMED.iter().enumerate() {
            let st = &self.styles[i];
            let fields = st.style_fields().iter().filter_map(|n| Some((n.to_string(), Theme::field(st, n)?))).collect();
            f.push((ty, Value::Struct(None, fields)));
        }
        rail_assets::to_ron(&Value::st("Theme", f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::UiAlign;

    #[test]
    fn themes_round_trip_and_style_controls() {
        let src = r#"Theme(font: "fonts/x.rsdf", Button: (color: (1, 0, 0), size: 30), Label: (color: (0, 1, 0, 0.5)))"#;
        let t = Theme::parse(src).unwrap();
        assert_eq!(t.font, "fonts/x.rsdf");
        let Widget::Button { color, size, radius, .. } = t.styles[2] else { panic!() };
        assert_eq!((color, size), (Vec4::new(1.0, 0.0, 0.0, 1.0), 30.0));
        assert_eq!(radius, 6.0, "unset fields keep the built-in style");
        assert_eq!(Theme::parse(&t.to_ron()).unwrap(), t);
        assert!(Theme::parse("Theme(Button: (wobble: 3))").is_err());
        assert!(Theme::parse("Theme(Label: (color: (1, 2)))").is_err());
        // A label overriding only its size: the theme's color, its own size.
        let own = Widget::Label { color: Vec4::new(0.0, 0.0, 1.0, 1.0), size: 50.0, align: UiAlign::End, valign: UiAlign::Start, wrap: true };
        let Widget::Label { color, size, align, wrap, .. } = own.styled(t.style_for(&own).unwrap(), 0b10) else { panic!() };
        assert_eq!((color, size, align, wrap), (Vec4::new(0.0, 1.0, 0.0, 0.5), 50.0, UiAlign::End, true));
        assert_eq!(Widget::VBox { separation: 3.0, align: UiAlign::Start }.styled(&t.styles[0], 0), Widget::VBox { separation: 3.0, align: UiAlign::Start });
        for st in &t.styles {
            for f in st.style_fields() {
                assert!(Theme::field(st, f).is_some(), "{f}");
            }
        }
    }
}

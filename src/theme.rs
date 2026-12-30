//! The client's look: the library's theme with bigger text and the colors in `theme.json`.

use std::rc::Rc;

use gpui_kit::{
    App, HighlightStyle, Hsla, StyleRefinement, Styled as _, Window,
    base::TextViewStyle,
    component::theme::{Theme, ThemeConfig},
    px,
};
use serde_json::{Value, json};

use crate::layout::Layout;

/// Colors by appearance and by their name in the library's theme files. Those of code
/// are apart.
const COLORS: &str = include_str!("theme.json");

const CODE_SCALE: f32 = 15. / 18.;

pub fn set_size(layout: Layout, cx: &mut App) {
    let colors: Value = serde_json::from_str(COLORS).expect("theme.json is part of the client");
    let theme = Theme::global_mut(cx);
    theme.light_theme = customize(&theme.light_theme, &colors, "light", layout);
    theme.dark_theme = customize(&theme.dark_theme, &colors, "dark", layout);
}

/// The library's look of formatted text, except for table cells: it expects their
/// padding in pixels, so with a rem other than 16 pixels, text that fits would wrap.
pub fn prose(theme: &Theme, color: Hsla) -> TextViewStyle {
    let rounded = || StyleRefinement::default().rounded(theme.radius);
    TextViewStyle::default()
        .with_foreground(color)
        .with_muted_foreground(theme.muted_foreground)
        .with_link(theme.link)
        .with_link_hover(theme.link_hover)
        .with_selection(theme.selection)
        .with_code_background(theme.muted)
        .with_border(theme.border)
        .with_code_block(rounded())
        .with_table(rounded())
        .with_table_head(
            StyleRefinement::default()
                .bg(theme.table_head)
                .text_color(theme.table_head_foreground),
        )
        .with_table_cell(StyleRefinement::default().px(px(12.)))
        .with_table_row_hover(theme.table_hover)
        .with_inline_code(HighlightStyle {
            background_color: Some(theme.accent),
            ..HighlightStyle::default()
        })
        .with_dark(theme.is_dark())
}

/// Follows the light or dark appearance of the system.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
}

fn customize(config: &ThemeConfig, colors: &Value, mode: &str, layout: Layout) -> Rc<ThemeConfig> {
    let mut changed = serde_json::to_value(config).expect("a theme is plain data");
    changed["font.size"] = layout.rem().into();
    changed["radius"] = 4.into();
    changed["radius.lg"] = 6.into();
    changed["shadow"] = false.into();
    changed["mono_font.size"] = (f32::from(layout.size) * CODE_SCALE).into();
    for (name, color) in colors[mode].as_object().into_iter().flatten() {
        changed["colors"][name] = color.clone();
    }
    let code = colors["syntax"][mode].as_object().into_iter().flatten();
    let code = code.map(|(name, color)| (name.clone(), json!({"color": color})));
    changed["highlight"]["syntax"] = Value::Object(code.collect());
    Rc::new(serde_json::from_value(changed).expect("theme.json holds color names and values"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much two colors differ in brightness, as WCAG defines it.
    fn contrast(a: &str, b: &str) -> f64 {
        let light = |color: &str| {
            let part = |at: usize| {
                let value = u8::from_str_radix(&color[at..at + 2], 16).unwrap() as f64 / 255.;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * part(1) + 0.7152 * part(3) + 0.0722 * part(5) + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_is_readable_in_both_appearances() {
        let colors: Value = serde_json::from_str(COLORS).unwrap();
        let surfaces = [
            "background",
            "sidebar.background",
            "secondary.background",
            "muted.background",
        ];
        let texts = [
            "foreground",
            "muted.foreground",
            "link",
            "warning.background",
            "danger.background",
            "info.background",
            "success.background",
        ];
        for mode in ["light", "dark"] {
            let (code, colors) = (&colors["syntax"][mode], &colors[mode]);
            for (name, color) in code.as_object().unwrap() {
                let back = colors["muted.background"].as_str().unwrap();
                let ratio = contrast(color.as_str().unwrap(), back);
                assert!(ratio >= 4.5, "{mode}: {name} in code is {ratio:.2}");
            }
            let check = |front: &str, back: &str, least: f64| {
                let ratio = contrast(
                    colors[front].as_str().unwrap(),
                    colors[back].as_str().unwrap(),
                );
                assert!(ratio >= least, "{mode}: {front} on {back} is {ratio:.2}");
            };
            for surface in surfaces {
                for text in texts {
                    check(text, surface, 4.5);
                }
            }
            for button in ["", ".hover", ".active"] {
                check(
                    "primary.foreground",
                    &format!("primary{button}.background"),
                    4.5,
                );
            }
            check("input.border", "background", 3.);
            check("ring", "background", 3.);
            check("progress.bar.background", "muted.background", 3.);
        }
    }
}

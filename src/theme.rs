//! The client's look: the library's theme with bigger text and the colors in `theme.json`.

use std::rc::Rc;

use gpui_kit::{
    App, Window,
    component::theme::{Theme, ThemeConfig},
};
use serde_json::Value;

/// Colors by appearance and by their name in the library's theme files.
const COLORS: &str = include_str!("theme.json");

const CODE_SCALE: f32 = 15. / 18.;

pub fn set_size(size: u8, cx: &mut App) {
    let colors: Value = serde_json::from_str(COLORS).expect("theme.json is part of the client");
    let theme = Theme::global_mut(cx);
    theme.light_theme = customize(&theme.light_theme, &colors["light"], size);
    theme.dark_theme = customize(&theme.dark_theme, &colors["dark"], size);
}

/// Follows the light or dark appearance of the system.
pub fn follow_system(window: &mut Window, cx: &mut App) {
    Theme::sync_system_appearance(Some(window), cx);
}

fn customize(config: &ThemeConfig, colors: &Value, size: u8) -> Rc<ThemeConfig> {
    let mut changed = serde_json::to_value(config).expect("a theme is plain data");
    changed["font.size"] = size.into();
    changed["radius"] = 4.into();
    changed["radius.lg"] = 6.into();
    changed["shadow"] = false.into();
    changed["mono_font.size"] = (f32::from(size) * CODE_SCALE).into();
    for (name, color) in colors.as_object().into_iter().flatten() {
        changed["colors"][name] = color.clone();
    }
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
        ];
        for (mode, colors) in colors.as_object().unwrap() {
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

//! Shared workspace preferences. Widths are in rem so controls scale with the text.
use anyhow::Result;
use gpui_kit::{
    App, AppContext as _, Axis, Context, DragMoveEvent, Global, InteractiveElement as _,
    IntoElement, MouseButton, Pixels, Render, Window,
    component::resizable::{HandleEdge, resize_handle},
    div, px,
};
use serde_json::{Value, json};

use crate::threads;

const FILE: &str = "panel.json";
const CHAT: f32 = 32.;
const LIST: f32 = 16.25;
const PANEL: f32 = 18.75;
const RAIL: f32 = 2.5;
/// The size of what is around the conversation, compared to its text.
const FRAME: f32 = 16. / 18.;
/// The title rows of the list, the thread, and the panel. The window buttons of macOS
/// are in the middle of this height, whatever the text size is.
pub const TITLE_HEIGHT: Pixels = px(44.);

pub struct SettingsFile(pub std::path::PathBuf);
impl Global for SettingsFile {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub shown: bool,
    pub collapsed: bool,
    pub list: f32,
    pub panel: f32,
    pub size: u8,
    pub focus: bool,
    pub narrow_open: bool,
    dragging: bool,
}

impl Global for Layout {}

impl Default for Layout {
    fn default() -> Self {
        Self::parse(&Value::Null)
    }
}

impl Layout {
    fn parse(value: &Value) -> Self {
        let width = |key: &str, default: f32| value[key].as_f64().map_or(default, |n| n as f32);
        Self {
            shown: value["shown"] != false,
            collapsed: value["collapsed"] == true,
            list: width("listWidth", LIST).clamp(14., 25.),
            panel: width("panelWidth", PANEL).clamp(18., 28.),
            size: value["textSize"].as_u64().unwrap_or(18).clamp(14, 24) as u8,
            focus: false,
            narrow_open: false,
            dragging: false,
        }
    }

    pub fn load(cx: &mut App) -> Result<Self> {
        if cx.try_global::<SettingsFile>().is_none() {
            cx.set_global(SettingsFile(threads::data_folder()?.join(FILE)));
        }
        let path = &cx.global::<SettingsFile>().0;
        if !path.exists() {
            return Ok(Self::default());
        }
        Ok(Self::parse(&serde_json::from_slice(&std::fs::read(path)?)?))
    }

    fn stored(self) -> Value {
        json!({"shown": self.shown, "collapsed": self.collapsed,
            "listWidth": self.list, "panelWidth": self.panel, "textSize": self.size})
    }

    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub fn apply(self, cx: &mut App) -> Result<()> {
        cx.set_global(self);
        cx.refresh_windows();
        if let Some(file) = cx.try_global::<SettingsFile>() {
            threads::write_json(&file.0, &self.stored())?;
        }
        Ok(())
    }

    /// The size of a rem outside the conversation.
    pub fn rem(self) -> f32 {
        (f32::from(self.size) * FRAME).max(14.)
    }

    /// The most width that the messages and the message box take. Lines get at most
    /// about 90 characters, because longer ones are hard to read.
    pub fn reading_width(self) -> Pixels {
        px(f32::from(self.size) * 46.)
    }

    /// The space beside the messages and the message box.
    pub fn margin(self) -> Pixels {
        px(f32::from(self.size) * 1.25)
    }

    pub fn width(self, window: &Window) -> f32 {
        f32::from(window.viewport_size().width) / self.rem()
    }

    pub fn narrow(width: f32) -> bool {
        width < 50.
    }

    pub fn list_open(self, width: f32) -> bool {
        !self.focus
            && if Self::narrow(width) {
                self.narrow_open
            } else {
                !self.collapsed
            }
    }

    pub fn left(self, width: f32) -> f32 {
        if self.focus {
            0.
        } else if self.list_open(width) {
            self.list.min((width - 20.).max(14.))
        } else {
            RAIL
        }
    }

    pub fn fits(self, width: f32) -> bool {
        !self.focus && width >= self.left(width) + self.panel + CHAT
    }

    fn resize(&mut self, side: Side, width: f32, x: f32) {
        let docked = self.shown && self.fits(width);
        match side {
            Side::List => {
                let limit = if docked {
                    width - self.panel - CHAT
                } else {
                    width - 20.
                };
                self.list = x.clamp(14., limit.clamp(14., 25.));
            }
            Side::Panel => {
                let limit = if docked {
                    width - self.left(width) - CHAT
                } else {
                    width - self.left(width)
                };
                self.panel = (width - x).clamp(18., limit.clamp(18., 28.));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Side {
    List,
    Panel,
}

impl Render for Side {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn finish(cx: &mut App) {
    let mut layout = Layout::get(cx);
    if layout.dragging {
        layout.dragging = false;
        if let Err(error) = layout.apply(cx) {
            eprintln!("Could not save sidebar widths: {error:#}");
        }
    }
}

pub fn divider(side: Side) -> impl IntoElement {
    let (id, edge) = match side {
        Side::List => ("resize-list", HandleEdge::Trailing),
        Side::Panel => ("resize-panel", HandleEdge::Leading),
    };
    resize_handle(id, Axis::Horizontal)
        .inside(edge)
        .on_drag(side, |side, _, _, cx| cx.new(|_| *side))
        .on_drag_move(move |event: &DragMoveEvent<Side>, window, cx| {
            if *event.drag(cx) != side {
                return;
            }
            let mut layout = Layout::get(cx);
            let x = f32::from(event.event.position.x) / layout.rem();
            layout.resize(side, layout.width(window), x);
            layout.dragging = true;
            cx.set_global(layout);
            window.refresh();
        })
        .on_mouse_up(MouseButton::Left, |_, _, cx| finish(cx))
        .on_mouse_up_out(MouseButton::Left, |_, _, cx| finish(cx))
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            if event.click_count == 2 {
                let mut layout = Layout::get(cx);
                match side {
                    Side::List => layout.list = LIST,
                    Side::Panel => layout.panel = PANEL,
                }
                layout.dragging = true;
                cx.set_global(layout);
                finish(cx);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_preferences_and_temporary_modes() {
        let mut layout = Layout::parse(&json!({"shown":false}));
        assert_eq!(
            layout,
            Layout {
                shown: false,
                ..Layout::default()
            }
        );
        layout.focus = true;
        layout.narrow_open = true;
        layout.size = 23;
        layout.collapsed = true;
        let restored = Layout::parse(&layout.stored());
        assert!(!restored.focus && !restored.narrow_open && !restored.shown);
        assert!(restored.collapsed);
        assert_eq!(restored.size, 23);
    }

    #[test]
    fn dragging_preserves_space_for_the_chat() {
        let mut layout = Layout::default();
        assert!(layout.fits(75.));
        assert!(!layout.fits(60.));
        layout.resize(Side::List, 75., 50.);
        layout.resize(Side::Panel, 75., 10.);
        assert!(layout.fits(75.));
        assert!(75. - layout.left(75.) - layout.panel >= CHAT);
        assert_eq!(layout.left(40.), RAIL);
        layout.focus = true;
        assert_eq!(layout.left(75.), 0.);
        assert!(!layout.fits(75.));
    }
}

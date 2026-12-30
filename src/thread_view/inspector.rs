//! Full-window previews of images and plain tool output.

use super::*;
use crate::{picture::Picture, workspace};
use gpui_kit::{
    ClipboardItem, FocusHandle, KeyDownEvent, MouseDownEvent, MouseMoveEvent, PinchEvent, Point,
    RenderOnce, ScrollEvent, anchored, base::FocusTrapElement as _, component::input::Position,
    deferred,
};

pub(super) struct Inspector {
    focus: FocusHandle,
    content: Content,
    /// What to ask the engine for the current output.
    source: Option<Value>,
    /// The file that is shown.
    file: Option<PathBuf>,
    notice: String,
}

enum Content {
    Images(Gallery),
    Output(String, Entity<TextareaState>),
    /// All changes in the thread's folder, and their text.
    Changes(Entity<DiffState>, Arc<str>),
}

struct Gallery {
    images: Vec<Arc<Image>>,
    index: usize,
    /// The shown image. None if there is none.
    picture: Option<Entity<Picture>>,
    zoom: f32,
    offset: Point<Pixels>,
    drag: Option<Point<Pixels>>,
}

impl Inspector {
    pub(super) fn images(
        images: Vec<Arc<Image>>,
        index: usize,
        window: &mut Window,
        cx: &mut Context<ThreadView>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let index = index.min(images.len().saturating_sub(1));
        let shown = images.get(index).cloned();
        Self {
            focus,
            content: Content::Images(Gallery {
                index,
                picture: shown.map(|image| Picture::new(image, None, cx)),
                images,
                zoom: 1.,
                offset: Point::default(),
                drag: None,
            }),
            source: None,
            file: None,
            notice: String::new(),
        }
    }

    pub(super) fn output(
        title: String,
        text: String,
        window: &mut Window,
        cx: &mut Context<ThreadView>,
    ) -> Self {
        let state = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
        state.update(cx, |input, cx| input.focus(window, cx));
        Self {
            focus: cx.focus_handle(),
            content: Content::Output(title, state),
            source: None,
            file: None,
            notice: String::new(),
        }
    }

    pub(super) fn changes(
        files: Vec<DiffFile>,
        text: Arc<str>,
        left_out: usize,
        window: &mut Window,
        cx: &mut Context<ThreadView>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            focus,
            content: Content::Changes(cx.new(|cx| DiffState::new(files, cx)), text),
            source: None,
            file: None,
            notice: match left_out {
                0 => String::new(),
                1 => "1 new file is too large to show".into(),
                _ => format!("{left_out} new files are too large or too many to show"),
            },
        }
    }

    pub(super) fn of_file(mut self, file: PathBuf) -> Self {
        self.file = Some(file);
        self
    }

    /// Starts at this place of the text.
    pub(super) fn scrolled_to(
        self,
        place: Position,
        window: &mut Window,
        cx: &mut Context<ThreadView>,
    ) -> Self {
        if let Content::Output(_, state) = &self.content {
            state.update(cx, |state, cx| state.set_cursor_position(place, window, cx));
        }
        self
    }

    pub(super) fn refreshed_by(mut self, command: Value) -> Self {
        self.source = Some(command);
        self
    }
}

// The thread's own bounds exclude the sidebar. Measure at layout time so that
// resizing the window also resizes the preview, without storing window bounds.
#[derive(IntoElement)]
struct Overlay {
    focus: FocusHandle,
    initial: FocusHandle,
    body: Div,
}

impl RenderOnce for Overlay {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let size = window.viewport_size();
        if !self.focus.contains_focused(window, cx) && !self.initial.is_focused(window) {
            self.initial.focus(window, cx);
        }
        let body = self
            .body
            .w(size.width)
            .h(size.height)
            .focus_trap("inspector", &self.focus);
        deferred(anchored().position(Point::default()).child(body)).with_priority(1)
    }
}

fn control(icon: IconName, label: &'static str) -> Button {
    Button::new(label)
        .ghost()
        .small()
        .icon(icon)
        .accessibility_label(label)
        .tooltip(label)
}

const MAX_ZOOM: f32 = 16.;

#[derive(Clone, Copy)]
enum Change {
    Step(isize),
    Scale(f32),
    Fit,
}

impl Gallery {
    fn change(&mut self, change: Change) {
        self.drag = None;
        match change {
            Change::Scale(factor) => {
                let next = (self.zoom * factor).clamp(1., MAX_ZOOM);
                if next > 1. {
                    self.offset *= next / self.zoom;
                    self.zoom = next;
                    return;
                }
            }
            Change::Step(step) => {
                let index = self.index.saturating_add_signed(step);
                if index == self.index || index >= self.images.len() {
                    return;
                }
                self.index = index;
            }
            Change::Fit => {}
        }
        self.zoom = 1.;
        self.offset = Point::default();
    }

    fn controls(&self, cx: &mut Context<ThreadView>) -> Vec<AnyElement> {
        let button = |icon, label, change| {
            control(icon, label).on_click(cx.listener(move |this, _, _, cx| {
                this.change_image(change, cx);
            }))
        };
        let mut controls = Vec::new();
        if self.images.len() > 1 {
            controls.push(
                button(IconName::ChevronLeft, "Previous image", Change::Step(-1))
                    .disabled(self.index == 0)
                    .into_any_element(),
            );
            controls.push(
                div()
                    .text_xs()
                    .child(format!("{} / {}", self.index + 1, self.images.len()))
                    .into_any_element(),
            );
            controls.push(
                button(IconName::ChevronRight, "Next image", Change::Step(1))
                    .disabled(self.index + 1 == self.images.len())
                    .into_any_element(),
            );
        }
        controls.extend([
            button(IconName::Minus, "Zoom out", Change::Scale(0.8))
                .disabled(self.zoom <= 1.)
                .into_any_element(),
            div()
                .text_xs()
                .child(format!("{:.0}%", self.zoom * 100.))
                .into_any_element(),
            button(IconName::Plus, "Zoom in", Change::Scale(1.25))
                .disabled(self.zoom >= MAX_ZOOM)
                .into_any_element(),
            button(IconName::Maximize, "Fit to window", Change::Fit).into_any_element(),
            Button::new("save-image")
                .small()
                .ghost()
                .label("Save as…")
                .on_click(cx.listener(|this, _, _, cx| this.save_image(cx)))
                .into_any_element(),
        ]);
        controls
    }

    fn shortcuts(&self, body: Div, cx: &mut Context<ThreadView>) -> Div {
        body.capture_action(cx.listener(|this, _: &workspace::ZoomIn, _, cx| {
            this.change_image(Change::Scale(1.25), cx)
        }))
        .capture_action(cx.listener(|this, _: &workspace::ZoomOut, _, cx| {
            this.change_image(Change::Scale(0.8), cx)
        }))
        .capture_action(
            cx.listener(|this, _: &workspace::ZoomReset, _, cx| this.change_image(Change::Fit, cx)),
        )
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            match event.keystroke.key.as_str() {
                "left" => this.change_image(Change::Step(-1), cx),
                "right" => this.change_image(Change::Step(1), cx),
                "+" | "=" => this.change_image(Change::Scale(1.25), cx),
                "-" => this.change_image(Change::Scale(0.8), cx),
                "0" => this.change_image(Change::Fit, cx),
                "c" if event.keystroke.modifiers.secondary(cx) => this.copy_inspector(cx),
                "s" if event.keystroke.modifiers.secondary(cx) => this.save_image(cx),
                _ => {}
            }
        }))
    }

    fn render(&self, cx: &mut Context<ThreadView>) -> Div {
        let stage = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .overflow_hidden();
        let Some(picture) = &self.picture else {
            return stage.child("No image available.");
        };
        let origin = relative((1. - self.zoom) / 2.);
        let release = || {
            cx.listener(|this, _: &MouseUpEvent, _, _| {
                if let Some(gallery) = this.gallery() {
                    gallery.drag = None;
                }
            })
        };
        stage
            .when(self.zoom > 1., |stage| stage.cursor_grab())
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                let delta = f32::from(event.delta.pixel_delta(px(40.)).y);
                this.change_image(Change::Scale(1.25_f32.powf(delta / 40.)), cx);
            }))
            .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                this.change_image(Change::Scale(1. + event.delta), cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if let Some(gallery) = this.gallery() {
                        if event.click_count == 2 {
                            let change = if gallery.zoom > 1. {
                                Change::Fit
                            } else {
                                Change::Scale(2.)
                            };
                            this.change_image(change, cx);
                        } else if gallery.zoom > 1. {
                            gallery.drag = Some(event.position - gallery.offset);
                        }
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if event.dragging()
                    && let Some(gallery) = this.gallery()
                    && let Some(start) = gallery.drag
                {
                    gallery.offset = event.position - start;
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, release())
            .on_mouse_up_out(MouseButton::Left, release())
            .child(
                div()
                    .absolute()
                    .size(relative(self.zoom))
                    .left(origin)
                    .top(origin)
                    .ml(self.offset.x)
                    .mt(self.offset.y)
                    .child(picture.clone()),
            )
    }
}

impl ThreadView {
    pub(super) fn thumbnails(&self, ix: usize, images: &[Arc<Image>], cx: &Context<Self>) -> Div {
        let count = images.len();
        let visible = count.min(if self.composer_layout.is_some_and(|l| l.tight) {
            2
        } else {
            MAX_THUMBNAILS
        });
        let images = Arc::new(images.to_vec());
        let open = |index| {
            let images = images.clone();
            cx.listener(move |this, _, window, cx| {
                this.inspector = Some(Inspector::images(
                    images.as_ref().clone(),
                    index,
                    window,
                    cx,
                ));
                cx.notify();
            })
        };
        h_flex()
            .gap_2()
            .py_1()
            .max_w_full()
            .children(
                images
                    .iter()
                    .take(visible)
                    .enumerate()
                    .map(|(index, image)| {
                        div()
                            .id((SharedString::from(format!("preview-{ix}")), index))
                            .tab_index(0)
                            .role(Role::Button)
                            .aria_label(format!("Open image {} of {count}", index + 1))
                            .cursor_pointer()
                            .rounded_sm()
                            .overflow_hidden()
                            .border_1()
                            .border_color(cx.theme().border)
                            .hover(|s| s.border_color(cx.theme().muted_foreground))
                            .focus_visible(|s| s.border_color(cx.theme().ring))
                            .w(rems(4.5))
                            .min_w_0()
                            .h(rems(3.))
                            .children(self.pictures.get(&image.id()).cloned())
                            .on_click(open(index))
                    }),
            )
            .child(
                Button::new(("view-images", ix))
                    .ghost()
                    .xsmall()
                    .label(if count > visible {
                        format!("+{} more", count - visible)
                    } else if count == 1 {
                        "View".into()
                    } else {
                        format!("View all {count}")
                    })
                    .on_click(open(if count > visible { visible } else { 0 })),
            )
    }

    pub(super) fn output_bar(
        &self,
        ix: usize,
        title: &'static str,
        text: Arc<str>,
        cx: &Context<Self>,
    ) -> Div {
        let copy = text.clone();
        h_flex()
            .gap_1()
            .text_xs()
            .child(div().flex_1().min_w_0().truncate().child(title))
            .child(
                Clipboard::new((SharedString::from(format!("copy-{title}")), ix))
                    .tooltip(format!("Copy {}", title.to_lowercase()))
                    .value_fn(move |_, _| copy.to_string().into()),
            )
            .child(
                Button::new((SharedString::from(format!("inspect-{title}")), ix))
                    .ghost()
                    .xsmall()
                    .label("Open")
                    .tooltip("Inspect in full window")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.inspector = Some(Inspector::output(
                            title.into(),
                            text.to_string(),
                            window,
                            cx,
                        ));
                        cx.notify();
                    })),
            )
    }

    pub(super) fn output_block(
        &self,
        ix: usize,
        title: &'static str,
        preview: &str,
        full: Option<Arc<str>>,
        cx: &Context<Self>,
    ) -> Div {
        let longer = full.is_some();
        v_flex()
            .mt_1()
            .p_2()
            .rounded_sm()
            .bg(cx.theme().muted)
            .child(self.output_bar(ix, title, full.unwrap_or_else(|| preview.into()), cx))
            .children(longer.then(|| {
                div()
                    .text_xs()
                    .child("Showing the end · Open for full output")
            }))
            .child(
                div()
                    .id((SharedString::from(format!("body-{title}")), ix))
                    .max_h(rems(11.))
                    .overflow_y_scroll()
                    .text_color(if title == "Error" {
                        cx.theme().danger
                    } else {
                        cx.theme().foreground
                    })
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .child(preview.to_owned()),
            )
    }

    fn gallery(&mut self) -> Option<&mut Gallery> {
        match &mut self.inspector.as_mut()?.content {
            Content::Images(gallery) => Some(gallery),
            Content::Output(..) | Content::Changes(..) => None,
        }
    }

    fn change_image(&mut self, change: Change, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if let Some(inspector) = &mut self.inspector
            && let Content::Images(gallery) = &mut inspector.content
        {
            let index = gallery.index;
            gallery.change(change);
            if gallery.index != index {
                let image = gallery.images[gallery.index].clone();
                gallery.picture = Some(Picture::new(image, None, cx));
            }
            inspector.notice.clear();
            cx.notify();
        }
    }

    fn close_inspector(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.inspector = None;
        self.focus(window, cx);
        cx.notify();
    }

    fn copy_inspector(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(inspector) = &mut self.inspector else {
            return;
        };
        let item = match &inspector.content {
            Content::Images(gallery) => {
                let Some(image) = gallery.images.get(gallery.index) else {
                    return;
                };
                ClipboardItem::new_image(image)
            }
            Content::Output(_, state) => ClipboardItem::new_string(state.read(cx).value().into()),
            Content::Changes(_, text) => ClipboardItem::new_string(text.to_string()),
        };
        cx.write_to_clipboard(item);
        inspector.notice = "Copied".into();
        cx.notify();
    }

    fn save_image(&self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(inspector) = &self.inspector else {
            return;
        };
        let Content::Images(gallery) = &inspector.content else {
            return;
        };
        let Some(image) = gallery.images.get(gallery.index).cloned() else {
            return;
        };
        let name = format!("image-{}.{}", gallery.index + 1, image.format.extension());
        let directory = std::env::home_dir().unwrap_or_default();
        let chosen = cx.prompt_for_new_path(&directory, Some(&name));
        let focus = inspector.focus.clone();
        let id = image.id;
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(path))) => cx
                    .background_spawn(async move { std::fs::write(path, &image.bytes) })
                    .await
                    .map_err(anyhow::Error::from),
                Ok(Err(error)) => Err(error),
                Ok(Ok(None)) | Err(_) => return,
            };
            let _ = this.update(cx, |this, cx| {
                if let Some(inspector) = &mut this.inspector
                    && inspector.focus == focus
                    && let Content::Images(gallery) = &inspector.content
                    && gallery.images[gallery.index].id == id
                {
                    inspector.notice = match result {
                        Ok(()) => "Saved".into(),
                        Err(error) => format!("Could not save image: {error}"),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn render_inspector(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let inspector = self.inspector.as_ref()?;
        let mut bar = h_flex()
            .w_full()
            .flex_none()
            .flex_wrap()
            .gap_1()
            .px_3()
            .py_1()
            .min_h(TITLE_HEIGHT)
            .when(cfg!(target_os = "macos"), |bar| bar.pl(px(84.)))
            .border_b_1()
            .border_color(cx.theme().border);
        let mut body = v_flex()
            .occlude()
            .overflow_hidden()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .capture_action(cx.listener(|this, _: &workspace::StopTurn, window, cx| {
                this.close_inspector(window, cx)
            }))
            .capture_action(
                cx.listener(|this, _: &Escape, window, cx| this.close_inspector(window, cx)),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_inspector(window, cx);
                }
            }));
        let content = match &inspector.content {
            Content::Images(gallery) => {
                bar = bar.children(gallery.controls(cx));
                body = gallery.shortcuts(body, cx);
                gallery.render(cx)
            }
            Content::Output(title, state) => {
                bar = bar.child(div().flex_1().min_w_0().truncate().child(title.clone()));
                bar = bar.children(inspector.source.clone().map(|command| {
                    let title = title.clone();
                    Button::new("refresh-output")
                        .small()
                        .ghost()
                        .label("Refresh")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.show_output(title.clone(), command.clone(), window, cx);
                        }))
                }));
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p_3()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(
                        Textarea::new(state)
                            .readonly(true)
                            .appearance(false)
                            .bordered(false)
                            .aria_label(title.clone())
                            .h(relative(1.)),
                    )
            }
            Content::Changes(state, _) => {
                bar = bar
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child("Changes since the last commit"),
                    )
                    .child(
                        Button::new("refresh-changes")
                            .small()
                            .ghost()
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_changes(window, cx);
                            })),
                    );
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(Diff::new(state).size_full().text_sm())
            }
        };
        bar = bar
            .children(inspector.file.clone().map(|file| {
                Button::new("reveal-file")
                    .small()
                    .ghost()
                    .label(if cfg!(target_os = "macos") {
                        "Show in Finder"
                    } else {
                        "Show in folder"
                    })
                    .on_click(move |_, _, cx| cx.reveal_path(&file))
            }))
            .child(
                div()
                    .ml_auto()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(inspector.notice.clone()),
            )
            .child(
                control(
                    IconName::Copy,
                    match inspector.content {
                        Content::Images(_) => "Copy image",
                        Content::Output(..) | Content::Changes(..) => "Copy all",
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| this.copy_inspector(cx))),
            )
            .child(
                control(IconName::Close, "Close (Esc)")
                    .on_click(cx.listener(|this, _, window, cx| this.close_inspector(window, cx))),
            );
        Some(Overlay {
            focus: inspector.focus.clone(),
            initial: match &inspector.content {
                Content::Images(_) | Content::Changes(..) => inspector.focus.clone(),
                Content::Output(_, state) => state.focus_handle(cx),
            },
            body: body.child(bar).child(content),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{KeyBinding, TestAppContext, base::Root, test::TestWindowExt as _};

    #[gpui_kit::test]
    fn escape_closes_the_preview_and_restores_the_composer(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.bind_keys([KeyBinding::new("escape", workspace::StopTurn, None)]);
        });
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let mut act = |action: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
            })
            .unwrap();
        };
        for image in [false, true] {
            act(&|window, cx| {
                view.update(cx, |thread, cx| {
                    thread.inspector = Some(if image {
                        let png = include_bytes!("../../assets/logo.png");
                        let image =
                            Arc::new(Image::from_bytes(gpui_kit::ImageFormat::Png, png.to_vec()));
                        Inspector::images(vec![image.clone(), image], 0, window, cx)
                    } else {
                        Inspector::output("Output".into(), "one\ntwo".into(), window, cx)
                    });
                    cx.notify();
                });
            });
            if image {
                act(&|window, cx| window.press("=", cx));
                act(&|_, cx| view.update(cx, |view, _| assert!(view.gallery().unwrap().zoom > 1.)));
                act(&|window, cx| window.press("right", cx));
                act(&|_, cx| {
                    view.update(cx, |view, _| {
                        let gallery = view.gallery().unwrap();
                        assert_eq!((gallery.index, gallery.zoom), (1, 1.));
                    })
                });
            }
            act(&|window, cx| window.press("escape", cx));
            act(&|window, cx| {
                assert!(view.read(cx).inspector.is_none());
                assert!(view.read(cx).input.focus_handle(cx).is_focused(window));
            });
        }
    }
}

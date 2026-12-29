use super::*;
use crate::transcript::Stats;
use chrono::{DateTime, Local};

fn timestamp(at: Option<i64>) -> Option<String> {
    let time = DateTime::from_timestamp_millis(at?)?.with_timezone(&Local);
    let format = if time.date_naive() == Local::now().date_naive() {
        "%H:%M"
    } else {
        "%b %e · %H:%M"
    };
    Some(time.format(format).to_string())
}

impl ThreadView {
    pub(super) fn render_turn_row(
        &mut self,
        row: usize,
        keyboard: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use activity::Row;
        let (ix, body) = match self.rows[row] {
            Row::Group(ix) => (ix, self.render_group(ix, cx)),
            Row::Item(ix) => (ix, self.render_item(ix, keyboard, cx)),
        };
        let items = self.session.transcript.items();
        let start = matches!(
            items[ix],
            Item::Assistant(_) | Item::Tool { .. } | Item::Thinking(_)
        ) && (ix == 0
            || matches!(
                items[ix - 1],
                Item::User { .. } | Item::Older(_) | Item::Stats(_)
            ))
            && !(row > 0 && self.rows[row - 1] == Row::Group(ix));
        if !start {
            return body;
        }
        let info = self.session.transcript.details(ix);
        let header = h_flex()
            .px_5()
            .pt_3()
            .pb_1()
            .gap_2()
            .text_xs()
            .child(img(crate::workspace::LOGO.clone()).size(rems(1.25)))
            .child(div().font_semibold().child("Vellkite"))
            .children(info.and_then(|i| i.model.clone()).map(|model| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(model)
            }))
            .children(timestamp(info.and_then(|i| i.at)).map(|time| {
                div()
                    .flex_none()
                    .ml_auto()
                    .text_color(cx.theme().muted_foreground)
                    .child(time)
            }));
        v_flex()
            .w_full()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn reuse_message(
        &mut self,
        ix: usize,
        send: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.input.read(cx).value().is_empty()
            || !self.attachments.is_empty()
            || self.reading_file.is_some()
            || self.session.phase != Phase::Ready
            || (send && self.session.busy)
        {
            return;
        }
        let Some(Item::User { text, images }) = self.session.transcript.items().get(ix) else {
            return;
        };
        if send {
            self.send(text.clone(), images.clone(), cx);
        } else {
            self.attachments = images.clone();
            self.input
                .update(cx, |input, cx| input.insert(text.clone(), window, cx));
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn user_message(&self, ix: usize, keyboard: bool, cx: &Context<Self>) -> Div {
        let Item::User { text, images } = &self.session.transcript.items()[ix] else {
            unreachable!()
        };
        let draft = !self.input.read(cx).value().is_empty()
            || !self.attachments.is_empty()
            || self.reading_file.is_some();
        let disabled = draft || self.session.phase != Phase::Ready;
        let time = timestamp(self.session.transcript.details(ix).and_then(|info| info.at));
        let actions = h_flex()
            .gap_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .when(!keyboard, |a| {
                a.invisible().group_hover("user-message", |s| s.visible())
            })
            .children(time)
            .children((!text.is_empty()).then(|| {
                Clipboard::new(("copy-message", ix))
                    .value(text.clone())
                    .tooltip("Copy message")
            }))
            .child(
                Button::new(("edit-message", ix))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Pencil)
                    .accessibility_label("Edit as new message")
                    .tooltip(if draft {
                        "Clear your draft before editing"
                    } else {
                        "Edit as new message"
                    })
                    .disabled(disabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.reuse_message(ix, false, window, cx)
                    })),
            )
            .child(
                Button::new(("resend", ix))
                    .ghost()
                    .xsmall()
                    .label("Resend")
                    .tooltip("Send again as a new message")
                    .disabled(disabled || self.session.busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.reuse_message(ix, true, window, cx)
                    })),
            );
        v_flex()
            .group("user-message")
            .pt_3()
            .items_end()
            .gap_1()
            .children((!images.is_empty()).then(|| self.thumbnails(ix, images, cx)))
            .children((!text.is_empty()).then(|| {
                div()
                    .max_w(relative(0.85))
                    .px_4()
                    .py_2()
                    .rounded_sm()
                    .bg(cx.theme().muted)
                    .border_l_2()
                    .border_color(cx.theme().muted_foreground)
                    .text_size(rems(1.))
                    .child(text.clone())
            }))
            .child(actions)
    }

    pub(super) fn turn_stats(&self, ix: usize, stats: &Stats, cx: &Context<Self>) -> Div {
        let expanded = self.expanded.contains(&ix);
        let details = usage::turn_line(stats);
        let duration = details.split('·').next().unwrap_or_default().trim();
        let label = format!("{duration}  ·  {} tokens out", stats.output);
        v_flex()
            .items_start()
            .child(
                Button::new(("usage", ix))
                    .ghost()
                    .xsmall()
                    .icon(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .label(label)
                    .tooltip("Token usage and generation speed")
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx))),
            )
            .children(expanded.then(|| {
                div()
                    .pl_2()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(details)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root};

    #[gpui_kit::test]
    fn editing_preserves_drafts_and_resend_is_explicit(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                this.session.phase = Phase::Ready;
                this.session.engine = Some(engine);
                this.session.transcript.push_sent(&Sent {
                    id: "m".into(),
                    thread: None,
                    text: "original".into(),
                    images: Vec::new(),
                    at: 1,
                });
                this.input
                    .update(cx, |input, cx| input.set_value("draft", window, cx));
                this.reuse_message(0, false, window, cx);
                this.reuse_message(0, true, window, cx);
                assert_eq!(this.input.read(cx).value(), "draft");
                this.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.reuse_message(0, false, window, cx);
                assert_eq!(this.input.read(cx).value(), "original");
                assert!(sent.try_recv().is_err());
                this.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                this.reuse_message(0, true, window, cx);
                let request: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
                assert_eq!(request["message"], "original");
                assert_eq!(this.session.transcript.items().len(), 2);
            });
        })
        .unwrap();
    }
}

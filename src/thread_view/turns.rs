use super::*;
use crate::transcript::Stats;
use chrono::{DateTime, Local};

pub(super) fn timestamp(at: Option<i64>) -> Option<String> {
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
            let info = self.session.transcript.details(ix);
            self.revising = info
                .and_then(|info| info.entry.clone())
                .map(|entry| Revising {
                    entry,
                    reply: false,
                });
            self.attachments = images.clone();
            self.input
                .update(cx, |input, cx| input.insert(text.clone(), window, cx));
            self.focus(window, cx);
            cx.notify();
        }
    }

    /// Puts a reply of the agent in the message box, to replace it.
    fn edit_reply(&mut self, entry: String, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.session.transcript.reply_text(&entry);
        self.revising = Some(Revising { entry, reply: true });
        self.input
            .update(cx, |input, cx| input.insert(text, window, cx));
        self.focus(window, cx);
        cx.notify();
    }

    fn has_text(&self, cx: &App) -> bool {
        !self.input.read(cx).value().is_empty()
            || !self.attachments.is_empty()
            || self.reading_file.is_some()
    }

    pub(super) fn user_message(&self, ix: usize, keyboard: bool, cx: &Context<Self>) -> Div {
        let Item::User { text, images } = &self.session.transcript.items()[ix] else {
            unreachable!()
        };
        let draft = self.has_text(cx);
        let info = self.session.transcript.details(ix);
        let fork = info.and_then(|info| info.entry.clone()).map(|before| {
            Button::new(("fork", ix))
                .ghost()
                .xsmall()
                .label("Fork")
                .tooltip("Try another message in a copy of the thread")
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Item::User { text, images } = &this.session.transcript.items()[ix] {
                        let (text, images) = (text.clone(), images.clone());
                        let before = before.clone();
                        cx.emit(ThreadEvent::Fork {
                            before,
                            text,
                            images,
                        });
                    }
                }))
        });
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
                    .accessibility_label("Edit the message")
                    .tooltip(if draft {
                        "Clear your draft before editing"
                    } else {
                        "Edit, and continue from here"
                    })
                    .disabled(disabled || self.session.busy)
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
            )
            .children(fork);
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
        let mut before = (0..ix).rev();
        let reply = before.find(|ix| {
            let item = &self.session.transcript.items()[*ix];
            matches!(item, Item::Assistant(_) | Item::User { .. })
        });
        let reply = reply
            .filter(|ix| matches!(self.session.transcript.items()[*ix], Item::Assistant(_)))
            .and_then(|ix| self.session.transcript.details(ix)?.entry.clone());
        let blocked = self.session.busy || self.session.phase != Phase::Ready || self.has_text(cx);
        let edit = reply.map(|entry| {
            Button::new(("edit-reply", ix))
                .ghost()
                .xsmall()
                .label("Edit reply")
                .tooltip("Replace what the agent said, and continue from there")
                .disabled(blocked)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.edit_reply(entry.clone(), window, cx);
                }))
        });
        let usage = Button::new(("usage", ix))
            .ghost()
            .xsmall()
            .icon(if expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .label(label)
            .tooltip("Token usage and generation speed")
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)));
        let edit = div()
            .invisible()
            .group_hover("turn-stats", |style| style.visible())
            .children(edit);
        v_flex()
            .group("turn-stats")
            .items_start()
            .child(h_flex().gap_1().child(usage).child(edit))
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
    use gpui_kit::{TestAppContext, base::Root, test::TestWindowExt as _};

    fn entry(id: &str, parent: Option<&str>, role: &str, text: &str) -> Value {
        json!({"type": "message", "id": id, "parentId": parent, "message": {"role": role,
            "content": [{"type": "text", "text": text}], "stopReason": "stop"}})
    }

    #[gpui_kit::test]
    fn an_edited_message_replaces_what_follows_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let next = || -> Value { serde_json::from_str(&sent.try_recv().unwrap()).unwrap() };
        let edit = |text: &str, cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                view.update(cx, |this, cx| {
                    this.reuse_message(2, false, window, cx);
                    assert_eq!(this.input.read(cx).value(), "two");
                    this.input
                        .update(cx, |input, cx| input.set_value(text, window, cx));
                    this.submit(false, window, cx);
                    assert!(!this.can_send(cx));
                });
            })
            .unwrap();
            cx.run_until_parked();
        };
        let answer = |request: &Value, mut answer: Value, cx: &mut TestAppContext| {
            answer["type"] = json!("response");
            answer["id"] = request["id"].clone();
            view.update(cx, |view, cx| {
                view.receive(vec![EngineEvent::Record(answer)], cx);
            });
            cx.run_until_parked();
        };
        let stored = [
            entry("a", None, "user", "one"),
            entry("b", Some("a"), "assistant", "first"),
            entry("c", Some("b"), "user", "two"),
            entry("d", Some("c"), "assistant", "second"),
        ];
        view.update(cx, |this, cx| {
            this.session.phase = Phase::Ready;
            this.session.engine = Some(engine);
            this.session.typed = true;
            this.show(Transcript::from_entries(&stored, None), cx);
        });

        edit("other", cx);
        let go = next();
        assert_eq!(
            (&go["type"], &go["entryId"]),
            (&json!("navigate_tree"), &json!("c"))
        );
        let refused = json!({"success": false, "error": "A response is in flight"});
        answer(&go, refused, cx);
        assert!(sent.try_recv().is_err());
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                assert_eq!(this.input.read(cx).value(), "other");
                assert!(this.revising.is_some());
                this.stop_revising(window, cx);
            });
        })
        .unwrap();

        edit("other", cx);
        let moved = json!({"success": true, "data": {"outcome": "navigated", "leafId": "b"}});
        answer(&next(), moved, cx);
        let read = next();
        assert_eq!(read["type"], "get_entries");
        let history = json!({"success": true, "data": {"entries": stored, "leafId": "b"}});
        answer(&read, history, cx);
        assert_eq!(next()["type"], "get_session_stats");
        let prompt = next();
        assert_eq!(
            (&prompt["type"], &prompt["message"]),
            (&json!("prompt"), &json!("other"))
        );
        view.update(cx, |this, _| {
            let shown = [
                Item::user("one"),
                Item::Assistant("first".into()),
                Item::user("other"),
            ];
            assert_eq!(this.session.transcript.items(), shown);
        });
    }

    #[gpui_kit::test]
    fn goes_on_from_another_branch(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let next = || -> Value { serde_json::from_str(&sent.try_recv().unwrap()).unwrap() };
        let answer = |request: &Value, data: Value, cx: &mut TestAppContext| {
            let answer =
                json!({"type": "response", "id": request["id"], "success": true, "data": data});
            view.update(cx, |view, cx| {
                view.receive(vec![EngineEvent::Record(answer)], cx);
            });
            cx.run_until_parked();
        };
        let old = [
            entry("a", None, "user", "one"),
            entry("b", Some("a"), "assistant", "first"),
        ];
        let new = [entry("c", None, "user", "other")];
        view.update(cx, |this, cx| {
            this.session.phase = Phase::Ready;
            this.session.engine = Some(engine);
            this.show(Transcript::from_entries(&new, None), cx);
            this.open_branch("b".into(), cx);
            assert!(!this.can_switch());
        });
        cx.run_until_parked();
        let go = next();
        assert_eq!(
            (&go["entryId"], &go["intent"]),
            (&json!("b"), &json!("resume"))
        );
        answer(&go, json!({"outcome": "navigated", "leafId": "b"}), cx);
        // The latest entries don't reach back to the branch.
        answer(&next(), json!({"entries": new, "leafId": "b"}), cx);
        view.update(cx, |this, cx| {
            assert_eq!(this.session.transcript.items(), [Item::Older("b".into())]);
            let older = Transcript::from_entries(&old, Some("b")).into_items();
            this.insert_older("b", Ok(older), HashMap::new(), cx);
            let shown = [Item::user("one"), Item::Assistant("first".into())];
            assert_eq!(this.session.transcript.items(), shown);
            assert!(this.can_switch());
        });
    }

    #[gpui_kit::test]
    fn retries_your_message_if_there_is_no_reply_to_continue(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let next = || -> Value { serde_json::from_str(&sent.try_recv().unwrap()).unwrap() };
        view.update(cx, |this, cx| {
            this.session.phase = Phase::Ready;
            this.session.engine = Some(engine);
            let stored = [entry("a", None, "user", "one")];
            this.show(Transcript::from_entries(&stored, None), cx);
            this.retry(cx);
            let refused = json!({"type": "response", "id": next()["id"], "success": false,
                "errorCode": "leaf_not_assistant"});
            this.receive(vec![EngineEvent::Record(refused)], cx);
        });
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
        let go = next();
        assert_eq!(
            (&go["type"], &go["entryId"]),
            (&json!("navigate_tree"), &json!("a"))
        );
    }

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
                    later: false,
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

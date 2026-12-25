use super::*;
use gpui_kit::component::{
    TitleBar,
    input::{Input, InputState},
};

pub(super) struct Find {
    input: Entity<InputState>,
    _events: Subscription,
    hits: Vec<usize>,
    active: usize,
}

fn matching(items: &[Item], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    items
        .iter()
        .enumerate()
        .filter_map(|(ix, item)| {
            let text = match item {
                Item::User { text, .. } | Item::Assistant(text) | Item::Notice { text, .. } => text,
                _ => return None,
            };
            text.to_lowercase().contains(&query).then_some(ix)
        })
        .collect()
}

impl ThreadView {
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inspector.is_some() {
            return;
        }
        self.peeking = false;
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in messages"));
            let events = cx.subscribe(&input, |this, _, event, cx| match event {
                InputEvent::Change => this.refresh_find(cx),
                InputEvent::PressEnter { shift, .. } => this.move_find(!shift, cx),
                _ => {}
            });
            self.find = Some(Find {
                input,
                _events: events,
                hits: Vec::new(),
                active: 0,
            });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus(window, cx);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn refresh_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value();
        find.hits = matching(self.transcript.items(), &query);
        find.active = find.hits.len().saturating_sub(1);
        self.scroll_match(cx);
        if !query.trim().is_empty() {
            self.load_older(cx);
        }
    }

    /// Counts the matches in older messages, and stays at the match you are at.
    pub(super) fn extend_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        if find.hits.is_empty() {
            return self.refresh_find(cx);
        }
        let newer = find.hits.len() - find.active;
        let query = find.input.read(cx).value();
        find.hits = matching(self.transcript.items(), &query);
        find.active = find.hits.len().saturating_sub(newer);
        self.load_older(cx);
        cx.notify();
    }

    fn move_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(find) = &mut self.find else { return };
        let count = find.hits.len();
        if count > 0 {
            find.active = (find.active + if forward { 1 } else { count - 1 }) % count;
            self.scroll_match(cx);
        } else {
            self.refresh_find(cx);
        }
    }

    fn scroll_match(&self, cx: &mut Context<Self>) {
        if let Some(find) = &self.find
            && let Some(ix) = find.hits.get(find.active)
            && let Some(row) = activity::position(&self.rows, *ix)
        {
            self.scroller
                .update(cx, |scroller, cx| scroller.scroll_to_item(row, cx));
        }
        cx.notify();
    }

    pub(super) fn highlight_match(&self, row: usize, body: AnyElement, cx: &App) -> AnyElement {
        if let Some(find) = &self.find
            && let Some(ix) = find.hits.get(find.active)
            && self.rows[row] == activity::Row::Item(*ix)
        {
            div()
                .w_full()
                .relative()
                .bg(cx.theme().accent)
                .child(body)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(2.))
                        .h_full()
                        .bg(cx.theme().ring),
                )
                .into_any_element()
        } else {
            body
        }
    }

    pub(super) fn conversation_bar(
        &self,
        width: f32,
        controls: bool,
        focus: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let tight = self.composer_layout.is_some_and(|l| l.tight);
        let actions = if focus { 9. } else { 3. };
        let reserved = if controls {
            140. / f32::from(crate::layout::Layout::get(cx).size)
        } else {
            0.
        };
        TitleBar::new()
            .window_controls(controls)
            .h(rems(if tight { 2. } else { 2.5 }))
            .bg(cx.theme().background)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(rems((width - actions - reserved).max(1.)))
                    .px_2()
                    .text_sm()
                    .font_semibold()
                    .truncate()
                    .child(self.title.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .pr_2()
                    .child(
                        Button::new("find-in-thread")
                            .ghost()
                            .small()
                            .icon(IconName::Search)
                            .accessibility_label("Find in messages")
                            .tooltip(if cfg!(target_os = "macos") {
                                "Find in messages (⌘⇧F)"
                            } else {
                                "Find in messages (Ctrl+Shift+F)"
                            })
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_find(window, cx)),
                            ),
                    )
                    .children(focus.then(|| {
                        Button::new("exit-focus")
                            .ghost()
                            .small()
                            .label("Exit focus")
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::workspace::FocusMode), cx)
                            })
                    })),
            )
    }

    pub(super) fn find_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let find = self.find.as_ref()?;
        let count = find.hits.len();
        let label = if self.loading_older {
            "Searching…".into()
        } else if count > 0 {
            format!("{} / {count}", find.active + 1)
        } else if find.input.read(cx).value().trim().is_empty() {
            String::new()
        } else {
            "No matches".into()
        };
        Some(
            h_flex()
                .px_2()
                .py_1()
                .gap_1()
                .flex_none()
                .capture_action(
                    cx.listener(|this, _: &Escape, window, cx| this.close_find(window, cx)),
                )
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.move_find(false, cx)))
                .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.move_find(true, cx)))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(Input::new(&find.input).small().prefix(IconName::Search)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(label),
                )
                .children([false, true].map(|down| {
                    Button::new(if down { "next-match" } else { "previous-match" })
                        .ghost()
                        .xsmall()
                        .icon(if down {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronUp
                        })
                        .tooltip(if down {
                            "Next message"
                        } else {
                            "Previous message"
                        })
                        .disabled(count == 0)
                        .on_click(cx.listener(move |this, _, _, cx| this.move_find(down, cx)))
                }))
                .child(
                    Button::new("close-find")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .tooltip("Close search (Esc)")
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_conversation_without_internal_reasoning() {
        let messages = [
            Item::user("Find me"),
            Item::Thinking("find".into()),
            Item::Assistant("FIND".into()),
        ];
        assert_eq!(matching(&messages, " find "), [0, 2]);
        assert!(matching(&messages, " ").is_empty());
    }
}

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
    let items = items.iter().enumerate();
    items
        .filter_map(|(ix, item)| matches(item, &query).then_some(ix))
        .collect()
}

/// Whether a message has the text, which must be in lowercase.
fn matches(item: &Item, query: &str) -> bool {
    let (Item::User { text, .. } | Item::Assistant(text) | Item::Notice { text, .. }) = item else {
        return false;
    };
    !query.is_empty() && text.to_lowercase().contains(query)
}

/// Where the text, which must be in lowercase, first is in a message.
fn passage(text: &str, query: &str) -> Option<usize> {
    let starts = |from: usize| {
        let mut letters = text[from..].chars().flat_map(char::to_lowercase);
        query.chars().all(|letter| letters.next() == Some(letter))
    };
    text.char_indices()
        .map(|(from, _)| from)
        .find(|from| starts(*from))
}

impl ThreadView {
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inspector.is_some() {
            return;
        }
        self.peeking = false;
        self.scroll.hold();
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
        find.hits = matching(self.session.transcript.items(), &query);
        find.active = find.hits.len().saturating_sub(1);
        self.scroll_match(cx);
        if !query.trim().is_empty() {
            self.load_older(cx);
        }
    }

    /// Counts the matches in older messages, and stays at the match you are at.
    pub(super) fn extend_find(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        if find.hits.is_empty() && !self.scroll.strayed {
            return self.refresh_find(cx);
        }
        let newer = find.hits.len() - find.active;
        let query = find.input.read(cx).value();
        find.hits = matching(self.session.transcript.items(), &query);
        find.active = find.hits.len().saturating_sub(newer);
        self.load_older(cx);
        cx.notify();
    }

    /// Counts new and changed messages, and stays at the match you are at. This runs
    /// while a reply streams, so it leaves the other messages alone.
    pub(super) fn follow_find(&mut self, changed: &HashSet<usize>, cx: &App) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().trim().to_lowercase();
        let at = find.hits.get(find.active).copied();
        for ix in changed {
            let found = matches(&self.session.transcript.items()[*ix], &query);
            match find.hits.binary_search(ix) {
                Err(place) if found => find.hits.insert(place, *ix),
                Ok(place) if !found => drop(find.hits.remove(place)),
                _ => {}
            }
        }
        let active = find.hits.partition_point(|hit| Some(*hit) < at);
        find.active = active.min(find.hits.len().saturating_sub(1));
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

    fn scroll_match(&mut self, cx: &mut Context<Self>) {
        self.scroll.strayed = false;
        if let Some(find) = &self.find
            && let Some(&ix) = find.hits.get(find.active)
        {
            let query = find.input.read(cx).value().trim().to_lowercase();
            let at = match &self.session.transcript.items()[ix] {
                Item::Assistant(text) => passage(text, &query).unwrap_or_default(),
                _ => 0,
            };
            self.show_passage(ix, at, cx);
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
        inset: f32,
        focus: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let tight = self.composer_layout.is_some_and(|l| l.tight);
        let actions = if focus { 9. } else { 3. };
        let layout = Layout::get(cx);
        let size = layout.rem();
        let reserved = if controls { 140. / size } else { 0. };
        // The title starts where the messages do.
        let beside = (width * size - f32::from(layout.reading_width())) / 2.;
        let start = beside.max(0.) + f32::from(layout.margin());
        let start = start.max(inset);
        TitleBar::new()
            .window_controls(controls)
            .pl(px(start))
            .h(if tight { px(32.) } else { TITLE_HEIGHT })
            .bg(cx.theme().background)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(rems((width - actions - reserved - start / size).max(1.)))
                    .pr_2()
                    .text_size(rems(1.))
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
    use gpui_kit::{TestAppContext, base::Root};

    #[gpui_kit::test]
    fn new_messages_join_the_matches_without_moving_you(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |view, cx| {
                view.notice("The build failed", false, cx);
                view.open_find(window, cx);
                let input = view.find.as_ref().unwrap().input.clone();
                input.update(cx, |input, cx| input.set_value("build", window, cx));
                view.refresh_find(cx);
                view.notice("Something else", false, cx);
                view.notice("The build works", false, cx);
                let find = view.find.as_ref().unwrap();
                assert_eq!((&*find.hits, find.active), (&[0, 2][..], 0));
            });
        })
        .unwrap();
    }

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

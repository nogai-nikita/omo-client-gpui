//! The window content: the thread list and the selected thread.

use std::collections::HashMap;

use gpui_kit::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    component::{ActiveTheme as _, h_flex, v_flex},
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};

use crate::{
    engine::{self, EngineConfig, Source},
    thread_view::ThreadView,
    threads::{self, ThreadInfo},
};

pub struct Workspace {
    threads: Vec<ThreadInfo>,
    list_error: Option<SharedString>,
    /// Every thread opened in this window, so returning to one shows it at once.
    views: HashMap<String, Entity<ThreadView>>,
    /// The selected thread's id. None for a thread started from the command line.
    selected: Option<String>,
    current: Option<Entity<ThreadView>>,
    _activation: Subscription,
}

impl Workspace {
    pub fn new(start: Option<EngineConfig>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            threads: Vec::new(),
            list_error: None,
            views: HashMap::new(),
            selected: None,
            current: start.map(|config| {
                cx.new(|cx| {
                    let mut thread = ThreadView::new(window, cx);
                    thread.start(config, cx);
                    thread
                })
            }),
            _activation: cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.refresh(cx);
                }
            }),
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        match threads::list() {
            Ok(threads) => (self.threads, self.list_error) = (threads, None),
            Err(error) => self.list_error = Some(format!("{error:#}").into()),
        }
        cx.notify();
    }

    fn select(&mut self, thread: ThreadInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&thread.id) {
            return;
        }
        if let Some(current) = self.current.take() {
            current.update(cx, |current, cx| current.release(cx));
        }
        let view = self.views.entry(thread.id.clone());
        let view = view
            .or_insert_with(|| cx.new(|cx| ThreadView::new(window, cx)))
            .clone();
        let config = EngineConfig {
            program: engine::default_program(),
            cwd: thread.cwd,
            source: Source::Session {
                file: thread.file,
                id: thread.session_id,
            },
            permission: Some(thread.permission),
        };
        view.update(cx, |view, cx| {
            view.start(config, cx);
            view.focus(window, cx);
        });
        self.selected = Some(thread.id);
        self.current = Some(view);
        cx.notify();
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let thread = self.threads[ix].clone();
        let theme = cx.theme();
        let selected = self.selected.as_ref() == Some(&thread.id);
        v_flex()
            .id(("thread", ix))
            .w_full()
            .h(px(48.))
            .px_3()
            .justify_center()
            .cursor_pointer()
            .when(selected, |row| row.bg(theme.secondary))
            .child(div().text_sm().truncate().child(thread.title.clone()))
            .child(
                div()
                    .text_xs()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(thread.project.clone()),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select(thread.clone(), window, cx);
            }))
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        h_flex()
            .size_full()
            .items_start()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w(px(260.))
                    .h_full()
                    .flex_none()
                    .border_r_1()
                    .border_color(theme.border)
                    .children(
                        self.list_error
                            .clone()
                            .map(|error| div().p_3().text_sm().text_color(danger).child(error)),
                    )
                    .child(
                        uniform_list(
                            "threads",
                            self.threads.len(),
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                            }),
                        )
                        .flex_1(),
                    ),
            )
            .child(div().flex_1().min_w_0().h_full().map(|pane| {
                match &self.current {
                    Some(thread) => pane.child(thread.clone()),
                    None => pane
                        .p_5()
                        .text_color(muted)
                        .child("Select a thread to continue it."),
                }
            }))
    }
}

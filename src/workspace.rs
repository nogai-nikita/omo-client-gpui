//! The window content: the thread list and the selected thread.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use gpui_kit::{
    Anchor, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, PathPromptOptions, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Window,
    component::{
        ActiveTheme as _,
        button::Button,
        h_flex,
        menu::{DropdownMenu as _, PopupMenuItem},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px, uniform_list,
};

use crate::{
    engine::{self, EngineConfig, Source},
    thread_view::{Started, ThreadView},
    threads::{self, ThreadInfo},
};

pub struct Workspace {
    threads: Vec<ThreadInfo>,
    projects: Vec<(String, PathBuf)>,
    list_error: Option<SharedString>,
    /// Every thread opened in this window by session id, so returning to one shows it at once.
    views: HashMap<String, Entity<ThreadView>>,
    /// The selected thread's session id. None until a new thread has its first message.
    selected: Option<String>,
    current: Option<Entity<ThreadView>>,
    _activation: Subscription,
}

impl Workspace {
    pub fn new(start: Option<EngineConfig>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            threads: Vec::new(),
            projects: Vec::new(),
            list_error: None,
            views: HashMap::new(),
            selected: None,
            current: None,
            _activation: cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.refresh(cx);
                }
            }),
        };
        this.refresh(cx);
        if let Some(config) = start {
            this.start(config, window, cx);
        }
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let read = || anyhow::Ok((threads::list()?, threads::projects()?));
        match read() {
            Ok((threads, projects)) => {
                (self.threads, self.projects, self.list_error) = (threads, projects, None);
            }
            Err(error) => self.list_error = Some(format!("{error:#}").into()),
        }
        cx.notify();
    }

    /// Shows a new thread. It joins the list with its first message.
    fn start(&mut self, config: EngineConfig, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.new(|cx| ThreadView::new(window, cx));
        cx.subscribe(&view, |this, view, Started(thread), cx| {
            let saved = threads::remember(thread);
            if this.current.as_ref() == Some(&view) {
                this.selected = Some(thread.session_id.clone());
            }
            this.views.insert(thread.session_id.clone(), view);
            this.refresh(cx);
            if let Err(error) = saved {
                this.list_error = Some(format!("Could not save the thread list: {error:#}").into());
            }
        })
        .detach();
        self.selected = None;
        self.show(view, config, window, cx);
    }

    fn start_in(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let config = EngineConfig {
            program: engine::default_program(),
            cwd: folder.into(),
            source: Source::New,
            permission: None,
        };
        self.start(config, window, cx);
    }

    fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Start thread".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            // A closed channel means that the dialog went away without an answer.
            let Ok(chosen) = chosen.await else { return };
            // Fails only if the window closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| match chosen {
                Ok(Some(folders)) => {
                    if let Some(folder) = folders.first() {
                        this.start_in(folder, window, cx);
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    this.list_error = Some(format!("{error:#}").into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Replaces the shown thread and lets go of the previous one.
    fn show(
        &mut self,
        view: Entity<ThreadView>,
        config: EngineConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(previous) = self.current.replace(view.clone()) {
            previous.update(cx, |previous, cx| previous.release(cx));
        }
        view.update(cx, |view, cx| {
            view.start(config, cx);
            view.focus(window, cx);
        });
        cx.notify();
    }

    fn select(&mut self, thread: ThreadInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&thread.session_id) {
            return;
        }
        let view = self.views.entry(thread.session_id.clone());
        let view = view
            .or_insert_with(|| cx.new(|cx| ThreadView::new(window, cx)))
            .clone();
        self.selected = Some(thread.session_id.clone());
        let config = EngineConfig {
            program: engine::default_program(),
            cwd: thread.cwd,
            source: Source::Session {
                file: thread.file,
                id: thread.session_id,
            },
            permission: thread.permission,
        };
        self.show(view, config, window, cx);
    }

    fn render_new_thread(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, projects) = (cx.entity(), self.projects.clone());
        Button::new("new-thread")
            .outline()
            .label("New thread")
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                let choose = {
                    let view = view.clone();
                    PopupMenuItem::new("Choose folder…").on_click(move |_, window, cx| {
                        view.update(cx, |view, cx| view.choose_folder(window, cx));
                    })
                };
                let menu = menu.scrollable(true).max_h(px(400.)).item(choose);
                projects.iter().fold(menu, |menu, (title, folder)| {
                    let (view, folder) = (view.clone(), folder.clone());
                    menu.item(
                        PopupMenuItem::new(title.clone()).on_click(move |_, window, cx| {
                            view.update(cx, |view, cx| view.start_in(&folder, window, cx));
                        }),
                    )
                })
            })
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let thread = self.threads[ix].clone();
        let theme = cx.theme();
        let selected = self.selected.as_ref() == Some(&thread.session_id);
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
        let theme = cx.theme().clone();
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
                    .child(div().p_2().child(self.render_new_thread(cx)))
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
                        .child("Select a thread to continue it, or start a new one."),
                }
            }))
    }
}

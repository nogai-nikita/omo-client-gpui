//! The window content: the thread list and the selected thread.

mod groups;
mod settings;
mod thread_menu;

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock},
};

use gpui_kit::{
    Anchor, AnyElement, AnyWindowHandle, App, AppContext as _, Context, Entity, Focusable as _,
    FontWeight, Image, ImageFormat, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement as _, PathPromptOptions, PromptLevel, Render, Role, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, SystemNotification, Task, Window,
    actions,
    assets::IconName,
    base::StyledExt as _,
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _, TitleBar, VirtualListScrollHandle,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp},
        menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
        tooltip::Tooltip,
        v_flex, v_virtual_list,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, rems, size,
};
use serde_json::{Value, json};

use crate::{
    app_menu, bundle,
    engine::{self, EngineConfig, Source, Updates},
    host::{self, Update},
    layout::{self, Layout, Side},
    menu::Menu,
    notify, theme,
    thread_view::{self, Place, ThreadEvent, ThreadView},
    threads::{self, AutoTitle, ThreadInfo},
};

actions!(
    workspace,
    [
        Search,
        FindInThread,
        NewThread,
        StopTurn,
        TogglePanel,
        ToggleList,
        FocusMode,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        CheckForUpdates,
        AllowOnce,
        Deny,
        OpenSettings
    ]
);

pub(crate) static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    let png = include_bytes!("../assets/logo.png").to_vec();
    Arc::new(Image::from_bytes(ImageFormat::Png, png))
});

/// Keys without a context come before all others. With this one, an open menu or list
/// gets Escape first.
const CONTEXT: &str = "Workspace";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(bundle::shortcut!("f"), Search, None),
        KeyBinding::new(bundle::shortcut!("shift-f"), FindInThread, None),
        KeyBinding::new(bundle::shortcut!("n"), NewThread, None),
        KeyBinding::new(bundle::shortcut!("i"), TogglePanel, None),
        KeyBinding::new(bundle::shortcut!("b"), ToggleList, None),
        KeyBinding::new(bundle::shortcut!("shift-j"), FocusMode, None),
        KeyBinding::new(bundle::shortcut!("="), ZoomIn, None),
        KeyBinding::new(bundle::shortcut!("+"), ZoomIn, None),
        KeyBinding::new(bundle::shortcut!("shift-="), ZoomIn, None),
        KeyBinding::new(bundle::shortcut!("-"), ZoomOut, None),
        KeyBinding::new(bundle::shortcut!("0"), ZoomReset, None),
        KeyBinding::new(bundle::shortcut!("shift-a"), AllowOnce, None),
        KeyBinding::new(bundle::shortcut!("shift-d"), Deny, None),
        KeyBinding::new(bundle::shortcut!(","), OpenSettings, None),
        KeyBinding::new("escape", StopTurn, Some(CONTEXT)),
    ]);
}

/// How many threads without work stay loaded after you leave them.
const IDLE_VIEWS: usize = 5;

/// How many projects the window offers before you open a thread.
const START_PROJECTS: usize = 5;

/// A line of the thread list.
enum Row {
    Heading(String),
    /// A new thread that you left before its first message was sent.
    Draft(Entity<ThreadView>),
    /// A thread, and the text in it that was searched for.
    Thread(Box<ThreadInfo>, Option<String>),
    /// Shows or hides that many threads.
    Fold(Fold, usize),
}

/// Threads at the end of the list that stay hidden until you want to see them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fold {
    Done,
    Archived,
}

#[derive(Clone, PartialEq)]
enum Target {
    Draft(Entity<ThreadView>),
    Thread(String),
    Fold(Fold),
}

impl Row {
    /// In rem.
    fn height(&self) -> f32 {
        match self {
            Self::Heading(_) => 2.,
            Self::Fold(..) => 2.25,
            Self::Draft(_) | Self::Thread(..) => 3.,
        }
    }

    fn matches_target(&self, target: &Target) -> bool {
        match (self, target) {
            (Self::Thread(thread, _), Target::Thread(id)) => thread.session_id == *id,
            (Self::Draft(view), Target::Draft(target)) => view == target,
            (Self::Fold(fold, _), Target::Fold(target)) => fold == target,
            _ => false,
        }
    }

    fn target(&self) -> Option<Target> {
        match self {
            Self::Thread(thread, _) => Some(Target::Thread(thread.session_id.clone())),
            Self::Draft(view) => Some(Target::Draft(view.clone())),
            Self::Fold(fold, _) => Some(Target::Fold(*fold)),
            Self::Heading(_) => None,
        }
    }
}

pub struct Workspace {
    threads: Vec<ThreadInfo>,
    unfolded: HashSet<Fold>,
    by_project: bool,
    search: Entity<InputState>,
    highlighted: Option<Target>,
    list_scroll: VirtualListScrollHandle,
    /// Lines with the searched text, by session id. None while the search runs.
    found: Option<HashMap<String, String>>,
    _search: Task<()>,
    _search_events: Subscription,
    /// Threads that finished or asked something while you looked elsewhere.
    unread: HashSet<String>,
    /// The window is in front.
    active: bool,
    window: AnyWindowHandle,
    /// A thread from a notification that isn't in the list yet.
    wanted: Option<String>,
    projects: Vec<(String, PathBuf)>,
    new_thread: Menu,
    list_error: Option<SharedString>,
    /// News about omo or a problem with saving, and whether it is an error.
    notice: Option<(SharedString, bool)>,
    updates: Updates,
    /// What the last look for updates said.
    update_news: Option<SharedString>,
    checking_updates: bool,
    /// The OmO app is older than its latest release.
    app_outdated: bool,
    /// The threads that a model was asked to title, with their goals and how many
    /// messages they had, so a failed request isn't repeated before the next message.
    titled: HashSet<(String, Option<String>, usize)>,
    _refresh: Task<()>,
    /// What threads do in any engine, by session id.
    live: HashMap<String, &'static str>,
    _live: Task<()>,
    _clock: Task<()>,
    /// Threads opened in this window by session id, so returning to one shows it at once.
    views: HashMap<String, Entity<ThreadView>>,
    /// Where you were in threads that are not in `views` anymore.
    places: HashMap<String, Place>,
    /// The session ids of these views, latest last.
    recent: Vec<String>,
    /// New threads that you left with an unsent message, latest first.
    drafts: Vec<Entity<ThreadView>>,
    /// The selected thread's session id. None until a new thread has its first message.
    selected: Option<String>,
    current: Option<Entity<ThreadView>>,
    _activation: Subscription,
    _appearance: Subscription,
}

impl Workspace {
    pub fn new(start: Option<EngineConfig>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let panel = Layout::load(cx);
        let layout = panel.as_ref().copied().unwrap_or_default();
        cx.set_global(layout);
        theme::set_size(layout, cx);
        theme::follow_system(window, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads"));
        if start.is_none() {
            search.update(cx, |search, cx| search.focus(window, cx));
        }
        let mut this = Self {
            threads: Vec::new(),
            unfolded: HashSet::new(),
            by_project: false,
            found: None,
            _search: Task::ready(()),
            highlighted: None,
            list_scroll: VirtualListScrollHandle::new(),
            _search_events: cx.subscribe_in(&search, window, |this, _, event, window, cx| {
                match event {
                    InputEvent::Change => this.search(cx),
                    InputEvent::PressEnter { shift: false, .. } => this.open_highlight(window, cx),
                    _ => {}
                }
            }),
            search,
            unread: HashSet::new(),
            active: window.is_window_active(),
            window: window.window_handle(),
            wanted: None,
            projects: Vec::new(),
            new_thread: Menu::default(),
            list_error: None,
            notice: panel.err().map(|error| {
                let text = format!("Could not read the panel's state: {error:#}");
                (text.into(), true)
            }),
            updates: Updates::Never,
            update_news: None,
            checking_updates: false,
            app_outdated: false,
            titled: HashSet::new(),
            _refresh: Task::ready(()),
            live: HashMap::new(),
            _live: Task::ready(()),
            _clock: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(60))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
            views: HashMap::new(),
            places: HashMap::new(),
            recent: Vec::new(),
            drafts: Vec::new(),
            selected: None,
            current: None,
            _activation: cx.observe_window_activation(window, |this, window, cx| {
                this.active = window.is_window_active();
                if this.active {
                    if let Some(id) = this.selected.clone() {
                        this.mark_read(&id, cx);
                    }
                    this.refresh(cx);
                }
            }),
            _appearance: cx.observe_window_appearance(window, |_, window, cx| {
                theme::follow_system(window, cx);
            }),
        };
        let (view, handle) = (cx.weak_entity(), this.window);
        cx.on_system_notification_response(move |response, cx| {
            cx.activate(true);
            // Both fail only if the window closed meanwhile.
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                let _ = view.update(cx, |this, cx| this.open(response.tag.into(), window, cx));
            });
        });
        this.refresh(cx);
        if let Some(config) = start {
            this.start(config, window, cx);
        }
        this
    }

    fn apply_layout(&mut self, layout: Layout, window: &mut Window, cx: &mut Context<Self>) {
        let previous = Layout::get(cx);
        if layout == previous {
            return;
        }
        if layout.size != previous.size {
            theme::set_size(layout, cx);
            theme::follow_system(window, cx);
        }
        if let Err(error) = layout.apply(cx) {
            self.notice = Some((format!("Could not save the layout: {error:#}").into(), true));
        }
        if let Some(thread) = &self.current {
            thread.update(cx, |thread, cx| {
                thread.layout_changed(cx);
                if !layout.list_open(layout.width(window)) {
                    thread.focus(window, cx);
                }
            });
        }
        cx.notify();
    }

    fn set_list(&mut self, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut layout = Layout::get(cx);
        layout.focus = false;
        if Layout::narrow(layout.width(window)) {
            layout.narrow_open = show;
        } else {
            layout.collapsed = !show;
        }
        self.apply_layout(layout, window, cx);
    }

    fn zoom(&mut self, change: i8, window: &mut Window, cx: &mut Context<Self>) {
        let mut layout = Layout::get(cx);
        layout.size = if change == 0 {
            18
        } else {
            layout.size.saturating_add_signed(change).clamp(14, 24)
        };
        self.apply_layout(layout, window, cx);
    }

    /// Offers to update omo. It isn't only used here, so it changes only if you ask
    /// for it.
    pub fn offer_update(&mut self, cx: &mut Context<Self>) {
        let updates = cx.background_spawn(async {
            engine::updates(&engine::installed(&engine::default_program()))
        });
        cx.spawn(async move |this, cx| {
            let updates = updates.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.updates = updates;
                cx.notify();
            });
        })
        .detach();
    }

    /// Updates the omo of the terminal. The OmO app updates itself, so this only looks
    /// for a new version, and then opens the app.
    fn update_omo(&mut self, cx: &mut Context<Self>) {
        if self.checking_updates {
            return;
        }
        let app = match &self.updates {
            Updates::App(app) => Some(app.clone()),
            Updates::Terminal => None,
            Updates::Never => {
                let text = "OMO_BIN names the omo to use, so Vellkite doesn't update it.";
                self.notice = Some((text.into(), false));
                cx.notify();
                return;
            }
        };
        if let Some(app) = app.as_ref().filter(|_| self.app_outdated) {
            self.app_outdated = false;
            self.notice = None;
            self.update_news = None;
            cx.open_with_system(app);
            cx.notify();
            return;
        }
        self.checking_updates = true;
        self.tell_update("Checking for omo updates…", false);
        let in_app = app.is_some();
        let checking = cx.background_spawn(async move {
            match app {
                Some(app) => Ok(host::newer_app(&app)?
                    .map(|version| format!("OmO {version} is available. Open OmO to update."))),
                None => host::update(&engine::default_program()),
            }
        });
        cx.spawn(async move |this, cx| {
            let checked: anyhow::Result<_> = checking.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.checking_updates = false;
                let (text, error): (SharedString, bool) = match checked {
                    Ok(change) => {
                        this.app_outdated = in_app && change.is_some();
                        let text = change.unwrap_or("omo is up to date.".into());
                        (text.into(), false)
                    }
                    Err(error) => (format!("Could not update omo: {error:#}").into(), true),
                };
                this.tell_update(text, error);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn tell_update(&mut self, text: impl Into<SharedString>, error: bool) {
        let text = text.into();
        self.update_news = Some(text.clone());
        self.notice = Some((text, error));
    }

    /// The button that looks for updates, and what it does. None if this omo has to stay
    /// as it is.
    fn update_label(&self) -> Option<(&'static str, &'static str)> {
        match self.updates {
            Updates::Never => None,
            Updates::App(_) if self.app_outdated => Some((
                "Open OmO to update",
                "The OmO app installs its own updates.",
            )),
            Updates::App(_) => Some(("Check now", "Looks for a new version of the OmO app.")),
            Updates::Terminal => Some(("Check now", "Updates the omo that your terminal uses.")),
        }
    }

    /// Lets a model title the thread once it has a goal or a few messages.
    fn title_thread(&mut self, view: &Entity<ThreadView>, cx: &mut Context<Self>) {
        let view = view.read(cx);
        let Some(id) = view.session_id().cloned() else {
            return;
        };
        let goal = view.goal().map(str::to_string);
        let wants = |thread: &&ThreadInfo| {
            thread.session_id == id && thread.wants_title(view.sent_count(), goal.as_deref())
        };
        let Some(thread) = self.threads.iter().find(wants) else {
            return;
        };
        let asked = (id.clone(), goal.clone(), view.sent_count());
        if self.titled.contains(&asked) {
            return;
        }
        let Some(request) = view.oneoff() else {
            return;
        };
        let thread = thread.clone();
        let replaced = thread.omo_title.clone();
        let original = Some(thread.original_title().to_string());
        self.titled.insert(asked);
        let writing = cx.background_spawn(async move {
            let text = request.title(goal.as_deref())?;
            anyhow::Ok(text.map(|text| AutoTitle {
                text: Some(text),
                replaced,
                original,
                goal,
            }))
        });
        cx.spawn(async move |this, cx| {
            let written = writing.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                let saved = written.and_then(|title| {
                    if let Some(title) = &title {
                        threads::set_auto_title(&id, title)?;
                    }
                    Ok(title.and_then(|title| title.text))
                });
                match saved {
                    Ok(Some(name)) => {
                        this.store(
                            &thread,
                            json!({"type": "set_session_name", "name": name}),
                            cx,
                        );
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let text = format!("Could not title the thread: {error:#}");
                        this.notice = Some((text.into(), true));
                    }
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let reading = cx.background_spawn(async {
            let (threads, mut problems) = threads::list()?;
            let projects = threads::projects(&threads, &mut problems);
            anyhow::Ok((threads, projects, problems))
        });
        self._refresh = cx.spawn(async move |this, cx| {
            let read = reading.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok((threads, projects, problems)) => {
                        if let (Some(view), Some(id)) = (&this.current, &this.selected)
                            && let Some(thread) = threads.iter().find(|t| &t.session_id == id)
                        {
                            view.update(cx, |view, cx| view.set_title(thread.title.clone(), cx));
                        }
                        this.list_error = summary(&problems);
                        (this.threads, this.projects) = (threads, projects);
                    }
                    Err(error) => this.list_error = Some(format!("{error:#}").into()),
                }
                if let Some(id) = this.wanted.take() {
                    let (view, window) = (cx.entity(), this.window);
                    cx.defer(move |cx| {
                        // Fails only if the window closed meanwhile.
                        let _ = window.update(cx, |_, window, cx| {
                            view.update(cx, |this, cx| this.open(id, window, cx));
                        });
                    });
                }
                cx.notify();
            });
        });
    }

    fn new_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Entity<ThreadView> {
        let view = cx.new(|cx| ThreadView::new(window, cx));
        cx.subscribe_in(&view, window, |this, view, event, window, cx| {
            match event {
                ThreadEvent::Fork {
                    before,
                    text,
                    images,
                } => {
                    let Some(config) = view.read(cx).resume_config() else {
                        return;
                    };
                    this.fork(config, Some(before.clone()), window, cx);
                    if let Some(copy) = &this.current {
                        copy.update(cx, |copy, cx| {
                            copy.prefill(text, images.clone(), window, cx);
                        });
                    }
                    return;
                }
                ThreadEvent::Changed => {}
                ThreadEvent::Finished(reply) => this.tell(view, reply, cx),
                ThreadEvent::Asks(question) => {
                    this.tell(view, &format!("Needs an answer: {question}"), cx);
                }
                ThreadEvent::Problem(text) => {
                    this.notice = Some((text.clone().into(), true));
                }
                ThreadEvent::Used(session_id) => {
                    if this.current.as_ref() == Some(view) {
                        this.selected = Some(session_id.clone());
                    }
                    this.drafts.retain(|draft| draft != view);
                    this.keep_view(session_id.clone(), view.clone());
                    let mut listed = this.threads.iter();
                    let thread = listed.find(|thread| thread.session_id == *session_id);
                    if let Some(thread) = thread.cloned() {
                        if thread.done {
                            this.store_done(&thread, false, cx);
                        }
                        if thread.archived {
                            this.set_archived(&thread, false, cx);
                        }
                    }
                    if let Err(error) = threads::mark_used(session_id) {
                        let text = format!("Could not save when the thread was used: {error:#}");
                        this.notice = Some((text.into(), true));
                    }
                }
            }
            this.title_thread(view, cx);
            this.refresh(cx);
        })
        .detach();
        view
    }

    /// Marks a thread that you don't look at as unread, and shows a notification.
    fn tell(&mut self, view: &Entity<ThreadView>, text: &str, cx: &mut Context<Self>) {
        if self.active && self.current.as_ref() == Some(view) {
            return;
        }
        if let Some(id) = view.read(cx).session_id().cloned() {
            self.tell_of(id, text, cx);
        }
    }

    fn tell_of(&mut self, id: String, text: &str, cx: &mut Context<Self>) {
        let thread = self.threads.iter().find(|thread| thread.session_id == id);
        let title = thread.map_or("Vellkite".into(), |thread| thread.title.clone());
        let text: String = text.chars().take(200).collect();
        self.unread.insert(id.clone());
        if bundle::can_notify() {
            cx.show_system_notification(SystemNotification {
                tag: id.into(),
                title: title.into(),
                body: text.into(),
                actions: Vec::new(),
            });
            return;
        }
        let showing = cx.background_spawn(async move { notify::show(&title, &text) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = showing.await {
                // Fails only if the window closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    let text = format!("Could not show a notification: {error:#}");
                    this.notice = Some((text.into(), true));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Shows the thread of a notification.
    fn open(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        match self.threads.iter().find(|thread| thread.session_id == id) {
            Some(thread) => self.select(thread.clone(), window, cx),
            // The notification started the app, and the list isn't read yet.
            None if self.threads.is_empty() => self.wanted = Some(id),
            None => {}
        }
    }

    fn mark_read(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.unread.remove(id) && bundle::can_notify() {
            cx.dismiss_system_notification(id).detach();
        }
    }

    fn set_done(&mut self, thread: &ThreadInfo, done: bool, cx: &mut Context<Self>) {
        if let Err(error) = threads::set_done(&thread.session_id, done) {
            let text = format!("Could not save that the thread is done: {error:#}");
            self.notice = Some((text.into(), true));
        }
        self.store_done(thread, done, cx);
        self.refresh(cx);
    }

    fn store_done(&mut self, thread: &ThreadInfo, done: bool, cx: &mut Context<Self>) {
        let command =
            json!({"type": "set_session_settled", "settled": done, "by": {"kind": "user"}});
        self.store(thread, command, cx);
    }

    /// Only omo keeps this.
    fn set_archived(&mut self, thread: &ThreadInfo, archived: bool, cx: &mut Context<Self>) {
        let command = json!({"type": "set_session_archived", "archived": archived});
        self.store(thread, command, cx);
    }

    /// Saves a change in omo, so its other apps see it.
    fn store(&mut self, thread: &ThreadInfo, command: Value, cx: &mut Context<Self>) {
        // Vellkite has its own note of the others.
        let failed = if command["type"] == "set_session_archived" {
            "omo couldn't save this change"
        } else {
            "Only Vellkite shows this change, because omo couldn't save it"
        };
        let config = config_of(thread);
        let storing = cx.background_spawn(async move { host::change(&config, command) });
        cx.spawn(async move |this, cx| {
            let stored = storing.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                if let Err(error) = stored {
                    let text = format!("{failed}: {error:#}");
                    this.notice = Some((text.into(), true));
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    /// Shows what threads do that aren't open here, and changes from other apps.
    pub fn follow_threads(&mut self, cx: &mut Context<Self>) {
        let updates = match host::follow() {
            Ok(updates) => updates,
            Err(error) => {
                let text = format!("Could not follow the threads: {error:#}");
                self.notice = Some((text.into(), true));
                return;
            }
        };
        self._live = cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let mut batch = vec![update];
                while let Ok(update) = updates.try_recv() {
                    batch.push(update);
                }
                if this
                    .update(cx, |this, cx| this.show_live(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
    }

    fn show_live(&mut self, updates: Vec<Update>, cx: &mut Context<Self>) {
        if updates.contains(&Update::Listed) {
            self.refresh(cx);
        }
        for update in updates {
            match update {
                Update::Status(id, Some(status)) => {
                    self.live.insert(id, status);
                }
                Update::Status(id, None) => {
                    self.live.remove(&id);
                }
                Update::Listed => {}
                Update::News(id, news) => {
                    let view = self.views.get(&id).map(|view| view.read(cx));
                    // An open thread tells more by itself. Others, such as subagents,
                    // aren't in the list.
                    let open = view.is_some_and(|view| view.is_connected());
                    let listed = self.threads.iter().any(|thread| thread.session_id == id);
                    if listed && !open {
                        self.tell_of(id, news, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    /// The connection of an open thread knows more, and earlier.
    fn status_of(&self, thread: &ThreadInfo, cx: &App) -> Option<&'static str> {
        let id = &thread.session_id;
        let view = self.views.get(id).map(|view| view.read(cx));
        match view.filter(|view| view.is_connected()) {
            Some(view) => view.status(),
            // No engine tells about a paused thread once nobody has it open.
            None => {
                let live = self.live.get(id).copied();
                live.or(thread.paused.then_some("Paused"))
            }
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.highlighted = None;
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.found = None;
        cx.notify();
        let query = self.search.read(cx).value().to_string();
        if threads::words(&query).is_empty() {
            self._search = Task::ready(());
            return;
        }
        let threads = self.threads.clone();
        let searching = cx.background_spawn(async move { threads::search(&threads, &query) });
        self._search = cx.spawn(async move |this, cx| {
            let (found, problems) = searching.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                this.found = Some(found);
                if let Some(text) = summary(&problems) {
                    let text = format!("Could not search all messages: {text}");
                    this.notice = Some((text.into(), true));
                }
                cx.notify();
            });
        });
    }

    fn move_highlight(&mut self, down: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let rows = self.rows(cx);
        let current = self
            .highlighted
            .as_ref()
            .and_then(|target| rows.iter().position(|row| row.matches_target(target)));
        let selectable = |&ix: &usize| !matches!(rows[ix], Row::Heading(_));
        let next = if down {
            (current.map_or(0, |ix| ix + 1)..rows.len()).find(selectable)
        } else {
            (0..current.unwrap_or(rows.len())).rfind(selectable)
        };
        let Some(ix) = next else { return };
        self.highlighted = rows[ix].target();
        self.list_scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open_highlight(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut rows = self.rows(cx).into_iter();
        let row = match &self.highlighted {
            Some(target) => rows.find(|row| row.matches_target(target)),
            None => rows.find(|row| !matches!(row, Row::Heading(_))),
        };
        match row {
            Some(Row::Thread(thread, _)) => {
                self.highlighted = None;
                self.select(*thread, window, cx);
            }
            Some(Row::Draft(view)) => {
                self.highlighted = None;
                self.open_draft(view, window, cx);
            }
            Some(Row::Fold(fold, _)) => self.toggle(fold, cx),
            Some(Row::Heading(_)) | None => {}
        }
    }

    fn toggle(&mut self, fold: Fold, cx: &mut Context<Self>) {
        if !self.unfolded.remove(&fold) {
            self.unfolded.insert(fold);
        }
        cx.notify();
    }

    /// The thread list. In a search, matching titles and projects come first.
    fn rows(&self, cx: &App) -> Vec<Row> {
        let words = threads::words(&self.search.read(cx).value());
        if words.is_empty() {
            let mut rows = Vec::new();
            if !self.drafts.is_empty() {
                rows.push(Row::Heading("Drafts".into()));
                rows.extend(self.drafts.iter().cloned().map(Row::Draft));
            }
            let asks = |thread: &ThreadInfo| self.status_of(thread, cx) == Some("Needs an answer");
            let (by_project, unfolded) = (self.by_project, &self.unfolded);
            rows.extend(groups::rows(&self.threads, by_project, unfolded, asks));
            return rows;
        }
        let (named, others): (Vec<_>, Vec<_>) = self.threads.iter().partition(|thread| {
            let name = format!("{} {}", thread.title, thread.project).to_lowercase();
            words.iter().all(|word| name.contains(word))
        });
        let named = named
            .into_iter()
            .map(|thread| Row::Thread(thread.clone().into(), None));
        let others = others.into_iter().filter_map(|thread| {
            let line = self.found.as_ref()?.get(&thread.session_id)?;
            Some(Row::Thread(thread.clone().into(), Some(line.clone())))
        });
        named.chain(others).collect()
    }

    /// Shows a new thread. It joins the list with its first message.
    fn start(&mut self, config: EngineConfig, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.new_view(window, cx);
        self.selected = None;
        self.show(view, config, window, cx);
    }

    /// Opens a copy of a thread, up to one of its messages or all of it.
    fn fork(
        &mut self,
        mut config: EngineConfig,
        before: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Source::Session { file, .. } = &config.source {
            let from = file.display().to_string();
            config.source = Source::Fork { from, before };
            self.start(config, window, cx);
        }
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

    fn open_draft(
        &mut self,
        view: Entity<ThreadView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The thread was started before it became a draft, so it knows how.
        let Some(config) = view.read(cx).resume_config() else {
            return;
        };
        self.drafts.retain(|draft| *draft != view);
        self.selected = None;
        self.show(view, config, window, cx);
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
            // The list has no other way back to a thread without messages.
            let listed = self.views.values().any(|view| *view == previous);
            if !listed && previous.read(cx).has_draft(cx) {
                self.drafts.insert(0, previous.clone());
            }
            previous.update(cx, |previous, cx| previous.release(cx));
        }
        view.update(cx, |view, cx| {
            view.start(config, cx);
            view.focus(window, cx);
        });
        self.unload_views(cx);
        cx.notify();
    }

    fn keep_view(&mut self, session_id: String, view: Entity<ThreadView>) {
        self.recent.retain(|id| *id != session_id);
        self.recent.push(session_id.clone());
        self.views.insert(session_id, view);
    }

    fn view_of(
        &mut self,
        session_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ThreadView> {
        let view = match self.views.get(session_id) {
            Some(view) => view.clone(),
            None => {
                let view = self.new_view(window, cx);
                if let Some(place) = self.places.remove(session_id) {
                    view.update(cx, |view, _| view.resume(place));
                }
                view
            }
        };
        self.keep_view(session_id.into(), view.clone());
        view
    }

    /// Frees threads that you left a while ago. Ones with a draft or work stay.
    fn unload_views(&mut self, cx: &App) {
        let mut idle = 0;
        self.recent.reverse();
        self.recent.retain(|id| {
            let view = &self.views[id];
            if self.current.as_ref() == Some(view) || !view.read(cx).is_idle(cx) {
                return true;
            }
            idle += 1;
            if idle > IDLE_VIEWS {
                if let Some(place) = view.read(cx).place() {
                    self.places.insert(id.clone(), place);
                }
                self.views.remove(id);
            }
            idle <= IDLE_VIEWS
        });
        self.recent.reverse();
    }

    fn select(&mut self, thread: ThreadInfo, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&thread.session_id) {
            if let Some(view) = &self.current {
                view.update(cx, |view, cx| view.focus(window, cx));
            }
            cx.notify();
            return;
        }
        let view = self.view_of(&thread.session_id, window, cx);
        self.selected = Some(thread.session_id.clone());
        self.mark_read(&thread.session_id, cx);
        self.show(view.clone(), config_of(&thread), window, cx);
        view.update(cx, |view, cx| view.set_title(thread.title.clone(), cx));
    }

    fn render_new_thread(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = Button::new("new-thread")
            .w_full()
            .outline()
            .icon(IconName::Plus)
            .label("New thread")
            .tooltip(if cfg!(target_os = "macos") {
                "⌘ N"
            } else {
                "Ctrl N"
            });
        let toggle = cx.listener(|this, open: &bool, window, cx| {
            if *open {
                this.open_new_thread(window, cx);
            } else {
                this.new_thread.close();
                cx.notify();
            }
        });
        self.new_thread
            .render("new-thread-menu", Anchor::TopRight, button, toggle, cx)
    }

    fn open_new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_list(true, window, cx);
        let (view, projects) = (cx.entity(), self.projects.clone());
        let back = window.focused(cx);
        Menu::open(
            self,
            |this| &mut this.new_thread,
            back,
            move |menu, _, _| {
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
            },
            window,
            cx,
        );
    }

    /// What is there before you open a thread.
    fn render_start(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let projects = self.projects.iter().take(START_PROJECTS).enumerate();
        let projects: Vec<_> = projects
            .map(|(ix, (title, folder))| {
                let folder = folder.clone();
                Button::new(("start-in", ix))
                    .ghost()
                    .icon(IconName::Folder)
                    .label(title.clone())
                    .tooltip(folder.display().to_string())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_in(&folder, window, cx);
                    }))
            })
            .collect();
        let choose = Button::new("start-choose")
            .outline()
            .label("Choose folder…")
            .on_click(cx.listener(|this, _, window, cx| this.choose_folder(window, cx)));
        let about = if projects.is_empty() {
            "Choose the folder that the agent should work in."
        } else {
            "Choose a project, or open a thread from the list."
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap_1()
            .child(img(LOGO.clone()).size(rems(3.)))
            .child(
                div()
                    .pt_3()
                    .text_lg()
                    .font_semibold()
                    .child("Start a new thread"),
            )
            .child(div().pb_3().text_sm().text_color(muted).child(about))
            .child(v_flex().items_start().children(projects))
            .child(div().pt_2().child(choose))
    }

    fn render_draft(
        &self,
        view: &Entity<ThreadView>,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (title, folder) = view.read(cx).draft_label(cx);
        let theme = cx.theme();
        let (hover, ring) = (theme.muted, theme.ring);
        let view = view.clone();
        v_flex()
            .id(("draft", view.entity_id()))
            .role(Role::Button)
            .aria_label(title.clone())
            .w_full()
            .h(rems(3.))
            .px_3()
            .justify_center()
            .rounded_sm()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .hover(move |row| row.bg(hover))
            .when(highlighted, |row| row.border_color(ring))
            .cursor_pointer()
            .child(div().w_full().text_sm().truncate().child(title))
            .child(
                div()
                    .w_full()
                    .text_xs()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .child(folder),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.highlighted = None;
                this.open_draft(view.clone(), window, cx);
            }))
            .into_any_element()
    }

    fn render_fold(
        &self,
        fold: Fold,
        count: usize,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self.unfolded.contains(&fold);
        let arrow = if open { "▾" } else { "▸" };
        let (id, name) = match fold {
            Fold::Done => ("done", "Done"),
            Fold::Archived => ("archived", "Archived"),
        };
        let (hover, ring) = (cx.theme().muted, cx.theme().ring);
        h_flex()
            .id(id)
            .role(Role::Button)
            .aria_expanded(open)
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .hover(move |row| row.bg(hover))
            .when(highlighted, |row| row.border_color(ring))
            .size_full()
            .px_3()
            .cursor_pointer()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(format!("{arrow} {name} ({count})"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.highlighted = None;
                this.toggle(fold, cx);
            }))
            .into_any_element()
    }

    fn render_row(
        &self,
        thread: ThreadInfo,
        found: Option<String>,
        highlighted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let selected = self.selected.as_ref() == Some(&thread.session_id);
        let hover = if selected {
            theme.secondary
        } else {
            theme.muted
        };
        let unread = self.unread.contains(&thread.session_id);
        let status = self.status_of(&thread, cx);
        let status = status.or(unread.then_some("Finished"));
        let (icon, color) = match status {
            Some("Needs an answer") => (IconName::MessageCircleQuestionMark, theme.warning),
            Some("Waiting") => (IconName::Clock, theme.info),
            Some("Paused") => (IconName::CirclePause, theme.muted_foreground),
            Some("Finished") => (IconName::CircleCheck, theme.success),
            _ => (IconName::LoaderCircle, theme.info),
        };
        // The list is narrow, so found text takes the place of the project.
        let details = found.as_deref().unwrap_or(&thread.project).to_string();
        let time = groups::relative_time(thread.active, chrono::Utc::now().timestamp());
        let title = thread.title.clone();
        let actions = thread_menu::builder(&thread, cx);
        let more = Button::new(SharedString::from(format!("actions-{}", thread.session_id)))
            .xsmall()
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label("Thread actions")
            .tooltip("Thread actions")
            // Hidden, but there for the keyboard.
            .when(!selected, |button| {
                button
                    .opacity(0.)
                    .group_hover("thread", |button| button.opacity(1.))
                    .focus_visible(|button| button.opacity(1.))
            })
            .dropdown_menu_with_anchor(Anchor::TopRight, actions.clone());
        let body = v_flex()
            .id("open")
            .min_w_0()
            .flex_1()
            .h_full()
            .justify_center()
            .cursor_pointer()
            .role(Role::Button)
            .aria_label(title.clone())
            .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
            .child(
                h_flex()
                    .gap_1()
                    .children(
                        unread.then(|| div().flex_none().size(rems(0.38)).rounded_full().bg(color)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_sm()
                            .truncate()
                            .when(selected, |title| title.font_semibold())
                            .when(unread, |title| title.font_weight(FontWeight::BOLD))
                            .child(thread.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(time),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(div().min_w_0().flex_1().truncate().child(details))
                    .children(status.map(|status| {
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .text_color(color)
                            .child(Icon::new(icon).size(rems(0.75)))
                            .child(status)
                    })),
            );
        h_flex()
            .id(SharedString::from(format!("thread-{}", thread.session_id)))
            .group("thread")
            .relative()
            .w_full()
            .h(rems(3.))
            .pl_3()
            .pr_1()
            .gap_1()
            .rounded_sm()
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .hover(move |row| row.bg(hover))
            .when(highlighted, |row| row.border_color(theme.ring))
            .when(selected, |row| {
                row.bg(theme.secondary).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .h_full()
                        .w(px(2.))
                        .bg(theme.foreground),
                )
            })
            .child(body.on_click(cx.listener(move |this, _, window, cx| {
                this.highlighted = None;
                this.select(thread.clone(), window, cx);
            })))
            .child(more)
            .context_menu(actions)
            .into_any_element()
    }
}

fn config_of(thread: &ThreadInfo) -> EngineConfig {
    EngineConfig {
        program: engine::default_program(),
        cwd: thread.cwd.clone(),
        source: Source::Session {
            file: thread.file.clone(),
            id: thread.session_id.clone(),
        },
        permission: thread.permission,
    }
}

/// The first problem, and how many others there are. The list has little room.
fn summary(problems: &[String]) -> Option<SharedString> {
    let (first, others) = problems.split_first()?;
    Some(match others.len() {
        0 => first.clone().into(),
        others => format!("{first} (and {others} more)").into(),
    })
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = Layout::get(cx);
        let width = layout.width(window);
        let list_open = self.current.is_none() || layout.list_open(width);
        let list_width = if self.current.is_none() {
            layout.list
        } else {
            layout.left(width)
        };
        let theme = cx.theme().clone();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let rows = self.rows(cx);
        let searching_focused = self.search.focus_handle(cx).is_focused(window);
        let searching = !threads::words(&self.search.read(cx).value()).is_empty();
        let nothing = match (searching, &self.found) {
            (true, None) => Some("Searching the messages…"),
            (true, Some(_)) if rows.is_empty() => Some("No threads match."),
            _ => None,
        };
        let rem = window.rem_size();
        let heights = rows.iter().map(|row| size(px(0.), row.height() * rem));
        let (heights, rows) = (Rc::new(heights.collect()), Rc::new(rows));
        let settings = Button::new("settings")
            .ghost()
            .small()
            .icon(IconName::Settings)
            .accessibility_label("Settings")
            .tooltip(if cfg!(target_os = "macos") {
                "Settings (⌘,)"
            } else {
                "Settings (Ctrl+,)"
            })
            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
        h_flex()
            .size_full()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &FindInThread, window, cx| {
                if let Some(thread) = &this.current {
                    thread.update(cx, |thread, cx| thread.open_find(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                this.set_list(true, window, cx);
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &NewThread, window, cx| {
                this.open_new_thread(window, cx);
            }))
            .on_action(cx.listener(move |this, _: &ToggleList, window, cx| {
                if this.current.is_some() {
                    this.set_list(!list_open, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusMode, window, cx| {
                if this.current.is_some() {
                    let mut layout = Layout::get(cx);
                    layout.focus = !layout.focus;
                    this.apply_layout(layout, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| this.zoom(1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| this.zoom(-1, window, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, window, cx| this.zoom(0, window, cx)))
            .on_action(cx.listener(|this, _: &CheckForUpdates, window, cx| {
                // The result appears above the threads.
                this.set_list(true, window, cx);
                this.update_omo(cx);
            }))
            .on_action(|_: &app_menu::Close, window, _| window.remove_window())
            .on_action(|_: &app_menu::Minimize, window, _| window.minimize_window())
            .on_action(|_: &app_menu::Zoom, window, _| window.zoom_window())
            .on_action(|_: &app_menu::FullScreen, window, _| window.toggle_fullscreen())
            .on_action(|_: &app_menu::About, window, cx| {
                let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
                // Nobody waits for the only answer.
                drop(window.prompt(PromptLevel::Info, "Vellkite", Some(version), &["OK"], cx));
            })
            .on_action(cx.listener(|this, _: &StopTurn, window, cx| {
                let searching = this.search.read(cx).focus_handle(cx).is_focused(window);
                if let Some(thread) = this.current.as_ref().filter(|_| !searching) {
                    thread.update(cx, |thread, cx| thread.escape(cx));
                }
            }))
            .on_action(cx.listener(|_, _: &OpenSettings, window, cx| {
                settings::open(cx.entity(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &AllowOnce, _, cx| {
                if let Some(thread) = &this.current {
                    thread.update(cx, |thread, cx| thread.decide("Allow once", cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Deny, _, cx| {
                if let Some(thread) = &this.current {
                    thread.update(cx, |thread, cx| thread.decide("Deny", cx));
                }
            }))
            .on_action(cx.listener(|this, _: &TogglePanel, window, cx| {
                if let Some(thread) = &this.current {
                    thread.update(cx, |thread, cx| thread.toggle_panel(window, cx));
                }
            }))
            .items_start()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children((!list_open && !layout.focus).then(|| {
                v_flex()
                    .w(rems(list_width))
                    .h_full()
                    .flex_none()
                    .bg(theme.sidebar)
                    .items_center()
                    .pt(if cfg!(target_os = "macos") {
                        layout::TITLE_HEIGHT
                    } else {
                        px(8.)
                    })
                    .child(
                        Button::new("show-list")
                            .ghost()
                            .icon(IconName::PanelLeftOpen)
                            .accessibility_label("Show threads")
                            .tooltip("Show threads")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.set_list(true, window, cx)),
                            ),
                    )
            }))
            .children(list_open.then(|| {
                v_flex()
                    .relative()
                    .w(rems(list_width))
                    .h_full()
                    .flex_none()
                    .bg(theme.sidebar)
                    .child(
                        TitleBar::new()
                            .window_controls(false)
                            .h(layout::TITLE_HEIGHT)
                            .pr_2()
                            .border_0()
                            .bg(theme.sidebar)
                            // On macOS, the window buttons take this place.
                            .child(h_flex().gap_2().when(cfg!(windows), |brand| {
                                brand
                                    .child(img(LOGO.clone()).size(rems(1.8)))
                                    .child(div().text_lg().font_semibold().child("Vellkite"))
                            }))
                            .child(h_flex().occlude().child(settings).when(
                                self.current.is_some(),
                                |actions| {
                                    actions
                                        .child(
                                            Button::new("focus-mode")
                                                .ghost()
                                                .small()
                                                .icon(IconName::Maximize)
                                                .accessibility_label("Focus mode")
                                                .tooltip("Hide both sidebars")
                                                .on_click(|_, window, cx| {
                                                    window.dispatch_action(Box::new(FocusMode), cx)
                                                }),
                                        )
                                        .child(
                                            Button::new("hide-list")
                                                .ghost()
                                                .small()
                                                .icon(IconName::PanelLeftClose)
                                                .accessibility_label("Hide threads")
                                                .tooltip("Hide threads")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.set_list(false, window, cx)
                                                })),
                                        )
                                },
                            )),
                    )
                    .child(div().px_2().pb_2().child(self.render_new_thread(cx)))
                    .child(
                        h_flex()
                            .px_2()
                            .pb_2()
                            .gap_1()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                                        this.move_highlight(true, cx)
                                    }))
                                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                                        this.move_highlight(false, cx)
                                    }))
                                    .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                                        if !this.search.read(cx).value().is_empty() {
                                            this.search.update(cx, |search, cx| {
                                                search.set_value("", window, cx)
                                            });
                                            // set_value suppresses InputEvent::Change.
                                            this.search(cx);
                                            cx.stop_propagation();
                                        } else if let Some(thread) = &this.current {
                                            this.highlighted = None;
                                            thread
                                                .update(cx, |thread, cx| thread.focus(window, cx));
                                            cx.stop_propagation();
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        Input::new(&self.search)
                                            .prefix(IconName::Search)
                                            .cleanable(true),
                                    ),
                            )
                            .children((!searching).then(|| {
                                Button::new("thread-grouping")
                                    .ghost()
                                    .small()
                                    .icon(if self.by_project {
                                        IconName::Calendar
                                    } else {
                                        IconName::Folder
                                    })
                                    .tooltip(if self.by_project {
                                        "Group by date"
                                    } else {
                                        "Group by project"
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.by_project = !this.by_project;
                                        this.highlighted = None;
                                        this.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                                        cx.notify();
                                    }))
                            })),
                    )
                    .children(
                        self.list_error
                            .clone()
                            .map(|error| div().p_3().text_sm().text_color(danger).child(error)),
                    )
                    .children(self.notice.clone().map(|(text, error)| {
                        let color = if error { danger } else { muted };
                        div().px_3().pb_2().text_xs().text_color(color).child(text)
                    }))
                    .children(
                        nothing.map(|text| {
                            div().px_3().pb_2().text_xs().text_color(muted).child(text)
                        }),
                    )
                    .child(
                        v_virtual_list(
                            cx.entity(),
                            "threads",
                            heights,
                            move |this, range: std::ops::Range<usize>, _, cx| {
                                let row = |ix: usize| {
                                    let highlighted = searching_focused
                                        && this
                                            .highlighted
                                            .as_ref()
                                            .is_some_and(|target| rows[ix].matches_target(target));
                                    match &rows[ix] {
                                        Row::Heading(text) => h_flex()
                                            .size_full()
                                            .items_end()
                                            .px_3()
                                            .pb_1()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(muted)
                                            .child(div().min_w_0().truncate().child(text.clone()))
                                            .into_any_element(),
                                        Row::Draft(view) => {
                                            this.render_draft(view, highlighted, cx)
                                        }
                                        Row::Thread(thread, found) => this.render_row(
                                            (**thread).clone(),
                                            found.clone(),
                                            highlighted,
                                            cx,
                                        ),
                                        Row::Fold(fold, count) => {
                                            this.render_fold(*fold, *count, highlighted, cx)
                                        }
                                    }
                                };
                                range.map(row).collect::<Vec<_>>()
                            },
                        )
                        .track_scroll(&self.list_scroll)
                        .flex_1(),
                    )
                    .child(layout::divider(Side::List))
            }))
            .child(div().flex_1().min_w_0().h_full().map(|pane| {
                match &self.current {
                    Some(thread) => pane.child(thread.clone()),
                    None => pane
                        .flex()
                        .flex_col()
                        .children(thread_view::window_bar(window, cx))
                        .child(self.render_start(cx)),
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root, test::TestWindowExt as _};

    fn thread(id: &str) -> ThreadInfo {
        ThreadInfo {
            session_id: id.into(),
            title: id.into(),
            project: "test".into(),
            file: PathBuf::new(),
            cwd: PathBuf::new(),
            ..ThreadInfo::default()
        }
    }

    #[test]
    fn project_groups_keep_recency_and_separate_pinned_and_done() {
        let mut threads = ["a", "b", "c", "d", "e", "f"].map(thread);
        threads[1].project = "other".into();
        threads[3].pinned = true;
        threads[4].pinned = true;
        threads[4].done = true;
        threads[5].done = true;
        threads[5].archived = true;
        let labels = |unfolded: &[Fold], asks: &str| {
            let unfolded = unfolded.iter().copied().collect();
            groups::rows(&threads, true, &unfolded, |thread| {
                thread.session_id == asks
            })
            .into_iter()
            .map(|row| match row {
                Row::Heading(label) => label,
                Row::Thread(thread, _) => thread.session_id,
                Row::Fold(fold, count) => format!("{fold:?} {count}"),
                Row::Draft(_) => unreachable!("only the workspace adds drafts"),
            })
            .collect::<Vec<_>>()
        };
        let top = ["Pinned", "d", "test", "a", "c", "other", "b"];
        let with = |rest: &[&'static str]| [&top[..], rest].concat();
        assert_eq!(labels(&[], ""), with(&["Done 1", "Archived 1"]));
        let all = with(&["Done 1", "e", "Archived 1", "f"]);
        assert_eq!(labels(&[Fold::Done, Fold::Archived], ""), all);
        // A question comes first, also from a pinned or done thread.
        let asking = ["Needs you", "e", "Pinned", "d"];
        assert_eq!(labels(&[], "e")[..4], asking);
    }

    #[gpui_kit::test]
    fn escape_clears_search_results_and_keyboard_target(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
        });
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = Workspace::new(None, window, cx);
                workspace._refresh = Task::ready(());
                workspace.threads = ["one", "two"].map(thread).into();
                workspace.search.update(cx, |input, cx| {
                    input.set_value("match", window, cx);
                });
                workspace.found = Some(HashMap::from([("two".into(), "match".into())]));
                workspace
            });
            view = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let view = view.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("down", cx);
            assert!(view.read(cx).highlighted == Some(Target::Thread("two".into())));
            window.press("escape", cx);
            let workspace = view.read(cx);
            assert!(workspace.search.read(cx).value().is_empty());
            assert!(workspace.search.focus_handle(cx).is_focused(window));
            assert!(workspace.highlighted.is_none());
            assert!(workspace.found.is_none());
            window.press("down", cx);
            assert!(view.read(cx).highlighted == Some(Target::Thread("one".into())));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn search_arrows_follow_the_thread_when_results_move(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = Workspace::new(None, window, cx);
                workspace._refresh = Task::ready(());
                workspace.threads = ["one", "two"].map(thread).into();
                workspace.selected = Some("two".into());
                workspace
            });
            view = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let view = view.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.press("down", cx);
            assert!(view.read(cx).highlighted == Some(Target::Thread("one".into())));
            window.press("down", cx);
            assert!(view.read(cx).highlighted == Some(Target::Thread("two".into())));
            view.update(cx, |view, cx| {
                view.threads.reverse();
                view.current = Some(view.new_view(window, cx));
                view.search
                    .update(cx, |search, cx| search.focus(window, cx));
                cx.notify();
            });
            window.render_frame(cx);
            window.press("enter", cx);
        })
        .unwrap();
        view.update(cx, |view, _| {
            assert!(view.highlighted.is_none());
            assert_eq!(view.selected.as_deref(), Some("two"));
        });
    }

    #[gpui_kit::test]
    fn unloads_threads_you_left_but_not_their_drafts(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let config = EngineConfig {
            program: PathBuf::new(),
            cwd: PathBuf::new(),
            source: Source::New,
            permission: None,
        };
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None, window, cx));
            view = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let view = view.unwrap();
        let left: Vec<_> = (0..IDLE_VIEWS + 3)
            .map(|ix| {
                cx.update_window(window.into(), |_, window, cx| {
                    view.update(cx, |this, cx| {
                        let thread = this.new_view(window, cx);
                        // The oldest has a draft, and the next one an engine.
                        if ix < 2 {
                            let draft = if ix == 0 { "draft" } else { "" };
                            thread.update(cx, |thread, cx| {
                                drop(thread.record(config.clone(), draft, window, cx));
                            });
                        }
                        this.keep_view(ix.to_string(), thread.clone());
                        thread.downgrade()
                    })
                })
                .unwrap()
            })
            .collect();
        view.update(cx, |this, cx| this.unload_views(cx));
        cx.run_until_parked();
        let loaded: Vec<_> = left.iter().map(|view| view.upgrade().is_some()).collect();
        let mut expected = vec![true; IDLE_VIEWS + 3];
        expected[2] = false;
        assert_eq!(loaded, expected);
    }

    #[gpui_kit::test]
    fn unloaded_threads_keep_your_place(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| Workspace::new(None, window, cx));
            view = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let view = view.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                let left = this.view_of("left", window, cx);
                left.update(cx, |view, _| view.resume(Place::default()));
                for ix in 0..IDLE_VIEWS {
                    this.view_of(&ix.to_string(), window, cx);
                }
                this.unload_views(cx);
                assert!(!this.views.contains_key("left"));
                let back = this.view_of("left", window, cx);
                assert_eq!(back.read(cx).place(), Some(Place::default()));
                assert!(this.places.is_empty());
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn unsent_new_threads_stay_in_the_list(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let config = EngineConfig {
            program: PathBuf::new(),
            cwd: "/work/project".into(),
            source: Source::New,
            permission: None,
        };
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = Workspace::new(None, window, cx);
                workspace._refresh = Task::ready(());
                workspace.threads = vec![thread("one")];
                let listed = workspace.new_view(window, cx);
                listed.update(cx, |view, cx| {
                    drop(view.record(config.clone(), "", window, cx));
                });
                workspace.views.insert("one".into(), listed);
                workspace
            });
            view = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let view = view.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |this, cx| {
                for text in ["", "Fix the build\nand test it"] {
                    let new = this.new_view(window, cx);
                    new.update(cx, |view, cx| {
                        drop(view.record(config.clone(), text, window, cx));
                    });
                    this.show(new.clone(), config.clone(), window, cx);
                    this.select(thread("one"), window, cx);
                    // Only a thread with something in it is worth keeping.
                    assert_eq!(this.drafts.len(), usize::from(!text.is_empty()));
                    this.selected = None;
                }
                let rows = this.rows(cx);
                let Row::Draft(draft) = &rows[1] else {
                    panic!("the draft is not in the list");
                };
                let label = draft.read(cx).draft_label(cx);
                assert_eq!(label, ("Fix the build".into(), "project".into()));
                this.search
                    .update(cx, |search, cx| search.focus(window, cx));
            });
            window.render_frame(cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        view.update(cx, |view, cx| {
            assert!(view.drafts.is_empty());
            let current = view.current.as_ref().unwrap().read(cx);
            assert_eq!(current.draft_label(cx).0, "Fix the build");
        });
    }

    #[gpui_kit::test]
    fn workspace_shortcuts_preserve_sidebar_choices(cx: &mut TestAppContext) {
        let path =
            std::env::temp_dir().join(format!("vellkite-layout-{}.json", std::process::id()));
        assert!(!path.exists());
        cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            cx.set_global(layout::SettingsFile(path.clone()));
        });
        let window = cx.add_window(|window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = Workspace::new(None, window, cx);
                workspace.current = Some(workspace.new_view(window, cx));
                workspace
            });
            Root::new(workspace, window, cx)
        });
        let mut press = |key: &str| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.press(key, cx);
                window.render_frame(cx);
                let layout = Layout::get(cx);
                assert_eq!(cx.theme().font_size, px(layout.rem()));
                layout
            })
            .unwrap()
        };
        assert!(press(bundle::shortcut!("b")).collapsed);
        assert!(press(bundle::shortcut!("shift-j")).focus);
        let restored = press(bundle::shortcut!("shift-j"));
        assert!(!restored.focus && restored.collapsed);
        assert_eq!(press(bundle::shortcut!("=")).size, 19);
        assert_eq!(press(bundle::shortcut!("-")).size, 18);
        assert_eq!(press(bundle::shortcut!("-")).size, 17);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["textSize"], 17);
        assert_eq!(press(bundle::shortcut!("0")).size, 18);
        assert!(!press(bundle::shortcut!("f")).collapsed);
        std::fs::remove_file(path).unwrap();
    }
}

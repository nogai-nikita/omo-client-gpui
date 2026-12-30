//! The window content: one thread, its input box, and its approval prompts.

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, EventEmitter,
    ExternalPaths, Focusable as _, Image, InteractiveElement as _, IntoElement, MouseButton,
    MouseUpEvent, ParentElement as _, PathPromptOptions, Pixels, Rems, Render, Role, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement as _, StyleRefinement, Styled as _,
    Subscription, Task, Window,
    assets::IconName,
    base::{Easing, StyledExt as _, TestSupportExt as _, TextView, TextViewMotion},
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        clipboard::Clipboard,
        diff::{Diff, DiffFile, DiffState},
        h_flex,
        input::{
            Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, Textarea,
            TextareaState,
        },
        menu::{DropdownMenu as _, PopupMenuItem},
        switch::Switch,
        text::{CaretAffinity, TextViewState},
        v_flex,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, relative, rems,
};
use serde_json::{Value, json};

use crate::{
    accounts::{self, Account, Problem, Provider},
    attachments::{self, Attachment},
    background::{self, Job, Kind},
    engine::{self, APPROVAL_MODES, Engine, EngineConfig, EngineEvent, Source},
    folder::{self, Git},
    goal::{self, Goal},
    layout::{Layout, TITLE_HEIGHT},
    limits,
    menu::Menu,
    oneoff, outbox,
    picker::{self, Entry},
    picture::{self, Picture},
    prompts,
    reveal::Reveal,
    subagents::{self, Subagent},
    theme, threads, tools,
    transcript::{Changed, Item, Sent, Task as Todo, TaskStatus, ToolStatus, Transcript},
    usage::{self, Level, Usage},
    widgets::{self, Block, Tone, Widget},
};

mod activity;
mod branches;
mod find;
mod inspector;
mod links;
mod models;
mod panel;
mod rules;
mod scroll;
#[cfg(test)]
mod scroll_tests;
mod session;
mod sign_ins;
mod surfaces;
mod turns;

pub use panel::window_bar;
pub use scroll::Place;
pub use session::ThreadEvent;
use session::{Dialog, Model, Phase, Question, Queued, Request, Session};

/// From this width, the message box has room for the name of the Steer button.
const ROOMY_WIDTH: f32 = 58.;

/// Often enough to look continuous, because each bit also fades in.
const REVEAL_INTERVAL: Duration = Duration::from_millis(30);

/// While there is no connection.
const UNCONFIRMED: &str = "The engine didn't confirm the last message. When you reconnect, Vellkite sends it again if the engine doesn't have it.";
const UNCERTAIN: &str = "The engine didn't confirm the last message. Check whether the agent got it before you send it again.";

/// Sends a message for when the agent is done.
const LATER_KEYS: &str = if cfg!(target_os = "macos") {
    "⌘Enter"
} else {
    "Ctrl+Enter"
};

/// Answers an approval from the keyboard.
const ALLOW_KEYS: &str = if cfg!(target_os = "macos") {
    "⌘⇧A"
} else {
    "Ctrl+Shift+A"
};
const DENY_KEYS: &str = if cfg!(target_os = "macos") {
    "⌘⇧D"
} else {
    "Ctrl+Shift+D"
};

/// How long an approval must be in view, and its keys released, before they answer it.
/// Otherwise a held key would also answer the next one, which nobody has read.
const UNREAD: Duration = Duration::from_millis(500);

/// How many lines of a change an approval shows. The rest opens in the full window.
const MAX_CHANGE_LINES: usize = 200;

/// How many images a message or step shows before you open them.
const MAX_THUMBNAILS: usize = 4;

/// How long the engine may take to send the history of a thread.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(30);

/// How often a thread that was left is checked for remaining work.
const RELEASE_INTERVAL: Duration = Duration::from_secs(5);

impl EventEmitter<ThreadEvent> for ThreadView {}

enum Preview {
    Parsing(Arc<str>),
    Ready(Entity<DiffState>, Rems),
    Unavailable,
}

#[derive(Clone, Copy, PartialEq)]
struct ComposerLayout {
    rows: usize,
    tight: bool,
    suggestions: f32,
}

impl ComposerLayout {
    fn fit(width: f32, height: f32, picking: bool) -> Self {
        let tight = width < 23.;
        let chrome = if tight { 5.5 } else { 4.5 };
        let available = (height * 0.4 - chrome).max(1.5);
        let suggestions = if picking {
            (available - 1.5).clamp(2.25, 10.)
        } else {
            0.
        };
        let rows = ((available - suggestions) / 1.5).clamp(1., 10.) as usize;
        Self {
            rows,
            tight,
            suggestions,
        }
    }
}

/// A message of the thread that gets a new text. What follows it goes away.
#[derive(Clone)]
struct Revising {
    /// The id of the stored message.
    entry: String,
    /// The agent wrote it.
    reply: bool,
}

/// Why the thread doesn't go on from another message.
struct Stuck {
    /// It does, but could not be read.
    moved: bool,
    reason: String,
}

pub struct ThreadView {
    session: Session,
    title: String,
    inspector: Option<inspector::Inspector>,
    find: Option<find::Find>,
    composer_layout: Option<ComposerLayout>,
    placeholder: SharedString,
    rows: Vec<activity::Row>,
    open_groups: HashSet<usize>,
    scroll: scroll::Scroll,
    /// Parsed Markdown, created when a reply first scrolls into view.
    markdown: HashMap<usize, Entity<TextViewState>>,
    /// Live replies that are not fully shown yet.
    reveals: HashMap<usize, Reveal>,
    revealing: bool,
    _revealing: Task<()>,
    expanded: HashSet<usize>,
    diffs: HashMap<usize, Preview>,
    /// Thumbnails by image id, created when they first scroll into view.
    pictures: HashMap<u64, Entity<Picture>>,
    attachments: Vec<Arc<Image>>,
    pending_files: VecDeque<Result<Attachment>>,
    reading_file: Option<Task<()>>,
    loading_older: bool,
    input: Entity<TextareaState>,
    /// Shows the panel over the thread, because the window is too narrow for both.
    peeking: bool,
    /// What git says about the thread's folder.
    git: Option<Git>,
    _git: Task<()>,
    _changes: Task<()>,
    /// What a summary should keep.
    compact_input: Entity<TextareaState>,
    /// Holds the typed answer to the dialog named in `answering`.
    answer_input: Entity<TextareaState>,
    /// The queued message that you change, as it was, and its new text.
    editing: Option<Queued>,
    queue_input: Entity<TextareaState>,
    /// Hides what you type for the agent's tools.
    secret_input: Entity<InputState>,
    answering: Option<String>,
    /// The id of the question in view, and since when.
    asked: Option<(String, Instant)>,
    /// When a key for approvals was last pressed.
    decided: Option<Instant>,
    /// When the message box last sent something.
    sent: Option<Instant>,
    /// The message box holds a new text for a message of the thread.
    revising: Option<Revising>,
    /// The engine takes the thread back to an earlier message.
    rewinding: Task<()>,
    /// Shows what was said when the connection ended.
    show_outage: bool,
    show_todos: bool,
    show_subagents: bool,
    show_goal: bool,
    picked: usize,
    /// The text for which you closed the list of commands.
    unpicked: Option<String>,
    /// What you may want to say next, shown in the empty message box.
    proposal: Option<String>,
    _proposing: Task<()>,
    picker_scroll: ScrollHandle,
    model_picker: Option<Entity<models::ModelPicker>>,
    thinking_menu: Menu,
    approval_menu: Menu,
    /// The thread is out of view, and its engine was asked to let go of it.
    releasing: bool,
    _releasing: Task<()>,
    _deadline: Task<()>,
    _events: Task<()>,
    _input_events: [Subscription; 4],
}

impl ThreadView {
    pub fn set_title(&mut self, title: String, cx: &mut Context<Self>) {
        if self.title != title {
            self.title = title;
            cx.notify();
        }
    }

    pub fn layout_changed(&mut self, cx: &mut Context<Self>) {
        self.peeking = false;
        self.scroll.remeasure_all();
        cx.notify();
    }

    /// Creates an empty thread. Call [`Self::start`] to run its engine.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder("Message · $ skills · / commands")
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let answer_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder("Type an answer")
        });
        let queue_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
        });
        let queue_events = cx.subscribe_in(&queue_input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.save_queued(cx);
            }
        });
        let secret_input = cx.new(|cx| InputState::new(window, cx).masked(true));
        let secret_events = cx.subscribe_in(&secret_input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.answer_secret(window, cx);
            }
        });
        let answer_events = cx.subscribe_in(&answer_input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.answer_typed(cx);
            }
        });
        let input_events =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter {
                    shift: false,
                    secondary,
                } if !this.pick(window, cx) => {
                    this.submit(*secondary, window, cx);
                }
                InputEvent::Change => {
                    this.picked = 0;
                    this.picker_scroll.scroll_to_item(0);
                    if !this.input.read(cx).value().is_empty() {
                        this.session.report_typing();
                    }
                    cx.notify();
                }
                _ => {}
            });

        Self {
            session: Session::new(),
            title: "New thread".into(),
            inspector: None,
            find: None,
            composer_layout: None,
            placeholder: SharedString::default(),
            rows: Vec::new(),
            open_groups: HashSet::new(),
            scroll: scroll::Scroll::new(cx),
            markdown: HashMap::new(),
            reveals: HashMap::new(),
            revealing: false,
            _revealing: Task::ready(()),
            expanded: HashSet::new(),
            diffs: HashMap::new(),
            pictures: HashMap::new(),
            attachments: Vec::new(),
            pending_files: VecDeque::new(),
            reading_file: None,
            loading_older: false,
            input,
            peeking: false,
            git: None,
            _git: Task::ready(()),
            _changes: Task::ready(()),
            compact_input: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 4)
                    .placeholder("What to keep (optional)")
            }),
            answer_input,
            editing: None,
            queue_input,
            secret_input,
            answering: None,
            asked: None,
            decided: None,
            sent: None,
            revising: None,
            rewinding: Task::ready(()),
            show_outage: false,
            show_todos: false,
            show_subagents: false,
            show_goal: false,
            picked: 0,
            unpicked: None,
            proposal: None,
            _proposing: Task::ready(()),
            picker_scroll: ScrollHandle::new(),
            model_picker: None,
            thinking_menu: Menu::default(),
            approval_menu: Menu::default(),
            releasing: false,
            _releasing: Task::ready(()),
            _deadline: Task::ready(()),
            _events: Task::ready(()),
            _input_events: [input_events, answer_events, secret_events, queue_events],
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Opens the thread's engine. An engine that is still open is kept.
    pub fn start(&mut self, config: EngineConfig, cx: &mut Context<Self>) {
        self.releasing = false;
        if self.session.engine.is_some() {
            return;
        }
        self.session.phase = Phase::Opening;
        self.session.outage = None;
        self.show_outage = false;
        self.session.label = "Opening…".into();
        self.session.config = Some(config.clone());
        self.session.unlisted = !matches!(config.source, Source::Session { .. });
        match outbox::folder() {
            Ok(folder) => match &config.source {
                Source::Session { id, .. } => self.session.restore_unconfirmed(folder, id),
                _ => self.session.outbox = Some(folder),
            },
            Err(error) => {
                let text = format!("Vellkite can't keep unsent messages safe: {error:#}");
                self.notice(text, true, cx);
            }
        }
        if let Source::Session { file, .. } = &config.source {
            self.session.file = Some(file.clone());
            match threads::preview(file) {
                Ok(entries) => {
                    self.show(Transcript::from_entries(&entries, None), cx);
                    self.session.last_model = threads::last_model(&entries);
                    self.session.preview = entries;
                }
                Err(error) => {
                    let text = "Vellkite can't read the file of this thread.";
                    self.fail(text, format!("{error:#}"), cx);
                }
            }
        }
        let stored = !matches!(config.source, Source::New);
        let opening = cx.background_spawn(async move {
            let opened = Engine::open(&config);
            opened.map_err(|error| (error, engine::is_missing(&config.program)))
        });
        self._events = cx.spawn(async move |this, cx| {
            let events = match opening.await {
                Ok((engine, events)) => {
                    let opened = this.update(cx, |this, cx| this.opened(engine, stored, cx));
                    if opened.is_err() {
                        return;
                    }
                    events
                }
                Err((error, missing)) => {
                    let text = if missing {
                        "Vellkite can't find omo. Install it from get.omo.dev, and then reconnect."
                    } else {
                        "omo couldn't open this thread."
                    };
                    // Fails only if the window closed meanwhile.
                    let _ = this.update(cx, |this, cx| this.fail(text, format!("{error:#}"), cx));
                    return;
                }
            };
            while let Ok(event) = events.recv().await {
                // Take everything that is waiting, so a burst costs one redraw.
                let mut batch = vec![event];
                while let Ok(event) = events.try_recv() {
                    batch.push(event);
                }
                if this.update(cx, |this, cx| this.receive(batch, cx)).is_err() {
                    break;
                }
            }
        });
        cx.notify();
    }

    fn opened(&mut self, engine: Engine, stored: bool, cx: &mut Context<Self>) {
        self.session.engine = Some(engine);
        self.session.outage = None;
        self.session.requests.clear();
        self.session.typed = false;
        self.session.dialogs.clear();
        self.session
            .request(json!({"type": "get_state"}), Request::State);
        self.session
            .request(json!({"type": "get_available_models"}), Request::Models);
        self.session.request_thinking_levels();
        if stored {
            self.session.request(
                json!({"type": "get_entries", "tail": 1000}),
                Request::History,
            );
            self._deadline = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HISTORY_TIMEOUT).await;
                // Fails only if the window closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    if this.session.phase == Phase::Opening && this.session.engine.is_some() {
                        this.change(cx, |this| {
                            this.session.lose("it didn't send the history in time");
                            Vec::new()
                        });
                        this.disconnect();
                    }
                });
            });
        } else {
            self.session.phase = Phase::Ready;
            self.check_uncertain(cx);
        }
        self.session.request_stats();
        self.session
            .request(json!({"type": "get_subscription_limits"}), Request::Limits);
        self.session
            .request(json!({"type": "get_commands"}), Request::Commands);
        self.session.request_trust(false);
        self.session.request_accounts();
        self.session.request_surfaces();
        self.load_subagents();
        self.read_git(cx);
        cx.notify();
    }

    fn unblock(&mut self, problem: &Problem, cx: &mut Context<Self>) {
        self.session.request(
            json!({"type": "account_reset", "provider": problem.provider, "name": problem.account}),
            Request::Unblock(problem.clone()),
        );
        cx.notify();
    }

    /// Adds an account, or renews the one you sign in to again.
    fn sign_in(&mut self, provider: &str, cx: &mut Context<Self>) {
        self.session.signing_in = Some((provider.into(), String::new()));
        self.session.request(
            json!({"type": "login_start", "provider": provider}),
            Request::SignIn,
        );
        cx.notify();
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some((provider, _)) = &self.session.signing_in {
            let command = json!({"type": "login_cancel", "provider": provider});
            self.session.request(command, Request::CancelSignIn);
        }
        cx.notify();
    }

    fn stop_job(&mut self, job: &Job, cx: &mut Context<Self>) {
        if !self.session.stops_alone(job) {
            return self.send(job.stop_message(), Vec::new(), cx);
        }
        let command = match job.kind {
            Kind::Cell => json!({"type": "eval_cells.stop", "cellId": job.id}),
            _ => json!({"type": "interrupt", "background": "stop"}),
        };
        self.session.request(command, Request::StopJob);
        cx.notify();
    }

    fn stop_jobs(&mut self, cx: &mut Context<Self>) {
        let command = json!({"type": "interrupt", "background": "stop"});
        self.session.request(command, Request::StopJob);
        cx.notify();
    }

    /// The skills and commands that fit what you type.
    fn suggestions(&self, cx: &App) -> Vec<Entry> {
        let input = self.input.read(cx);
        let typed = input.value();
        if input.cursor() != typed.len() || self.unpicked.as_deref() == Some(&*typed) {
            return Vec::new();
        }
        picker::matches(&self.session.commands, &typed)
    }

    /// Puts the selected suggestion in the message. False if there is none.
    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let suggestions = self.suggestions(cx);
        let Some(entry) = suggestions.get(self.picked) else {
            return false;
        };
        self.input.update(cx, |input, cx| {
            let text = picker::complete(&input.value(), entry);
            input.set_value("", window, cx);
            // Unlike a new value, this moves the cursor to the end.
            input.insert(text, window, cx);
        });
        self.focus(window, cx);
        true
    }

    fn move_pick(&mut self, down: bool, cx: &mut Context<Self>) {
        let count = self.suggestions(cx).len();
        if count == 0 {
            return;
        }
        // The list must take the key before the message box moves its cursor.
        cx.stop_propagation();
        self.picked = (self.picked + if down { 1 } else { count - 1 }) % count;
        self.picker_scroll.scroll_to_item(self.picked);
        cx.notify();
    }

    fn load_subagents(&mut self) {
        self.session.subagents.clear();
        let config = self.session.config.as_ref().map(|config| &config.source);
        if let Some(Source::Session { id, .. }) = config {
            let id = id.clone();
            self.session.request_subagents(&id);
        }
    }

    /// Shows what a subagent or a job wrote so far.
    fn show_output(
        &mut self,
        title: String,
        command: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let again = command.clone();
        let answer = self.session.ask(command);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.recv().await.unwrap_or_default();
            let data = &answer["data"];
            let texts = [&data["transcript"], &data["outputTail"], &data["reason"]];
            let texts = texts.into_iter().chain([&answer["error"]]);
            let text = texts
                .filter_map(Value::as_str)
                .find(|text| !text.is_empty());
            let text = text.unwrap_or("Nothing yet.").to_string();
            // Fails only if the window closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| {
                let inspector = inspector::Inspector::output(title, text, window, cx);
                this.inspector = Some(inspector.refreshed_by(again));
                cx.notify();
            });
        })
        .detach();
    }

    fn run_command(&mut self, command: &str, cx: &mut Context<Self>) {
        self.session.request(
            json!({"type": "prompt", "message": command}),
            Request::Command,
        );
        cx.notify();
    }

    pub fn is_connected(&self) -> bool {
        self.session.engine.is_some()
    }

    pub fn status(&self) -> Option<&'static str> {
        self.session.status()
    }

    pub fn resume_config(&self) -> Option<EngineConfig> {
        self.session.resume_config()
    }

    /// Without the listener, the end of a connection that was left isn't reported.
    fn disconnect(&mut self) {
        self.session.disconnect();
        self._events = Task::ready(());
    }

    fn stop_subagent(&mut self, id: String, cx: &mut Context<Self>) {
        self.session.stop_subagent(id);
        cx.notify();
    }

    fn fail(&mut self, text: &'static str, details: String, cx: &mut Context<Self>) {
        self.session.fail(text, details);
        cx.notify();
    }

    /// Leaves the thread. A running turn, background work, and questions stay with
    /// the engine, and the connection stays to tell when they end. If there is none
    /// of that, the engine closes the thread, so OmO can open it.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        self.releasing = true;
        if self.session.phase != Phase::Ready || self.session.engine.is_none() {
            self.disconnect();
        } else if self.session.work().is_some() {
            // Closing the thread now would cancel an approval that waits for an answer.
            self.release_later(cx);
        } else if !self.session.engine.as_ref().is_some_and(Engine::is_own) {
            // OmO decides when its engine closes the thread.
            self.disconnect();
        } else {
            self.session
                .request(json!({"type": "unload_session"}), Request::Unload);
        }
        cx.notify();
    }

    /// The engine doesn't tell when the last background work of a thread ends.
    fn release_later(&mut self, cx: &mut Context<Self>) {
        self._releasing = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RELEASE_INTERVAL).await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                if this.releasing && this.session.engine.is_some() {
                    this.release(cx);
                }
            });
        });
    }

    /// Runs without a process, with a draft. Returns what is sent to the engine.
    #[cfg(test)]
    pub fn record(
        &mut self,
        config: EngineConfig,
        draft: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> std::sync::mpsc::Receiver<String> {
        let (engine, sent) = Engine::recording();
        self.session.config = Some(config);
        self.opened(engine, false, cx);
        self.insert_prompt(draft, window, cx);
        sent
    }

    pub fn session_id(&self) -> Option<&String> {
        self.session.session_id.as_ref()
    }

    pub fn goal(&self) -> Option<&str> {
        self.session.goal.as_ref().map(|goal| &*goal.objective)
    }

    pub fn sent_count(&self) -> usize {
        self.session.transcript.sent_count()
    }

    /// Lets the thread's own model write about it. None while a turn runs, unless
    /// there is a goal, which says enough.
    pub fn oneoff(&self) -> Option<oneoff::Request> {
        if self.session.busy && self.session.goal.is_none() {
            return None;
        }
        Some(oneoff::Request {
            program: self.session.config.as_ref()?.program.clone(),
            provider: self.session.provider.clone(),
            model: self.session.model_id.clone()?,
            conversation: self.session.transcript.conversation(),
        })
    }

    /// Finds out what you may want to say next, unless you are already writing.
    fn propose(&mut self, cx: &mut Context<Self>) {
        let waits = !self.releasing
            && self.session.status().is_none()
            && self.session.transcript.failed().is_none()
            && !self.has_draft(cx);
        let Some(request) = self.oneoff().filter(|_| waits) else {
            return;
        };
        let asking = cx.background_spawn(async move { request.next_message() });
        self._proposing = cx.spawn(async move |this, cx| {
            let proposal = asking.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                match proposal {
                    Ok(proposal) => this.proposal = proposal,
                    Err(error) => cx.emit(ThreadEvent::Problem(format!(
                        "Could not suggest a message: {error:#}"
                    ))),
                }
                cx.notify();
            });
        });
    }

    fn drop_proposal(&mut self) {
        self.proposal = None;
        self._proposing = Task::ready(());
    }

    /// Puts the proposal in the empty message box. False if there is none.
    fn accept_proposal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.input.read(cx).value().is_empty() {
            return false;
        }
        let Some(text) = self.proposal.take() else {
            return false;
        };
        self.input
            .update(cx, |input, cx| input.insert(text, window, cx));
        cx.notify();
        true
    }

    /// The engine closed the thread: it was idle for long, or omo was updated.
    fn reopen(&mut self, cx: &mut Context<Self>) {
        self.disconnect();
        if let Some(config) = self.session.resume_config().filter(|_| !self.releasing) {
            self.start(config, cx);
        }
    }

    /// Whether something here would be lost with this view.
    pub fn has_draft(&self, cx: &App) -> bool {
        !self.input.read(cx).value().trim().is_empty()
            || !self.attachments.is_empty()
            || self.reading_file.is_some()
            || !self.session.uncertain.is_empty()
            || self
                .session
                .requests
                .values()
                .any(|request| matches!(request, Request::Prompt(_) | Request::Delivery(_)))
    }

    /// Whether the thread can be read again from its file, and nothing else is lost.
    pub fn is_idle(&self, cx: &App) -> bool {
        self.session.engine.is_none() && self.session.work().is_none() && !self.has_draft(cx)
    }

    /// The first line of the draft, and the name of its folder.
    pub fn draft_label(&self, cx: &App) -> (String, String) {
        let typed = self.input.read(cx).value();
        let mut lines = typed
            .lines()
            .chain(self.session.transcript.last_sent())
            .map(str::trim);
        let title = lines.find(|line| !line.is_empty()).unwrap_or("Attachments");
        let folder = self
            .session
            .config
            .as_ref()
            .and_then(|config| config.cwd.file_name());
        let folder = folder.unwrap_or_default().to_string_lossy();
        (title.into(), folder.into())
    }

    fn check_uncertain(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            this.session.check_uncertain();
            Vec::new()
        });
    }

    /// Shows messages again that the engine may not have.
    fn restore_uncertain(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            for sent in &this.session.uncertain {
                // The ones from before Vellkite quit may never have been sent.
                if !this.session.restored.contains(&sent.id) {
                    this.session.transcript.push_sent(sent);
                }
            }
            Vec::new()
        });
        if self.session.engine.is_none() {
            self.warn_uncertain(cx);
        }
    }

    fn warn_uncertain(&mut self, cx: &mut Context<Self>) {
        let warned = matches!(self.session.transcript.items().last(),
            Some(Item::Notice { text, .. }) if text == UNCONFIRMED);
        let mut uncertain = self.session.uncertain.iter();
        // The ones from before Vellkite quit aren't sent again by themselves.
        let resent = uncertain.any(|sent| !self.session.restored.contains(&sent.id));
        if resent && !warned {
            self.notice(UNCONFIRMED, true, cx);
        }
    }

    /// Replaces the thread. If everything is shown already, nothing moves.
    fn show(&mut self, mut transcript: Transcript, cx: &mut Context<Self>) {
        transcript.retain_missing(&mut self.session.uncertain);
        let queue = &self.session.queue;
        let queued = |sent: &Sent| queue.iter().any(|m| m.sent_id.as_ref() == Some(&sent.id));
        self.session.uncertain.retain(|sent| !queued(sent));
        if !self.session.transcript.contains(&transcript) {
            let kept = transcript.continue_from(std::mem::take(&mut self.session.transcript));
            self.session.transcript = transcript;
            self.markdown.retain(|ix, _| *ix < kept);
            self.reveals.retain(|ix, _| *ix < kept);
            self.expanded.retain(|ix| *ix < kept);
            self.diffs.retain(|ix, _| *ix < kept);
            self.open_groups.retain(|ix| *ix < kept);
            if kept == 0 {
                self.show_anew(cx);
            } else {
                let changed = (kept..self.session.transcript.items().len()).collect();
                self.sync_rows(None);
                self.arrived(kept, &changed);
                self.restore_uncertain(cx);
                self.follow_find(&changed, cx);
            }
        } else {
            self.session.transcript.update_todos(transcript);
        }
        cx.notify();
    }

    /// Reads the messages before the first one shown.
    fn load_older(&mut self, cx: &mut Context<Self>) {
        let (Some(Item::Older(leaf)), Some(file)) =
            (self.session.transcript.items().first(), &self.session.file)
        else {
            return;
        };
        if self.loading_older || self.session.phase != Phase::Ready {
            return;
        }
        self.loading_older = true;
        let (leaf, file) = (leaf.clone(), file.clone());
        let last = leaf.clone();
        let reading = cx.background_spawn(async move {
            let (entries, whole) = threads::older(&file, &last, threads::OLDER_BYTES)?;
            let mut older = Transcript::from_entries(&entries, Some(&last)).into_items();
            if whole && let Some(first @ Item::Older(_)) = older.items.first_mut() {
                *first = missing();
            }
            anyhow::Ok(older)
        });
        cx.spawn(async move |this, cx| {
            let older = reading.await;
            // Fails only if the thread closed meanwhile.
            let _ = this.update(cx, |this, cx| this.show_older(&leaf, older, cx));
        })
        .detach();
    }

    fn show_older(
        &mut self,
        leaf: &str,
        older: Result<impl Into<crate::transcript::History>>,
        cx: &mut Context<Self>,
    ) {
        let older = older.map(Into::into);
        let parsed = older
            .as_ref()
            .ok()
            .and_then(|older| self.parse_ends(&older.items, cx));
        let Some(parsed) = parsed else {
            return self.insert_older(leaf, older, HashMap::new(), cx);
        };
        let leaf = leaf.to_string();
        cx.spawn(async move |this, cx| {
            let states = parsed.finish().await;
            // Fails only if the thread closed meanwhile.
            let _ = this.update(cx, |this, cx| this.insert_older(&leaf, older, states, cx));
        })
        .detach();
    }

    fn insert_older(
        &mut self,
        leaf: &str,
        older: Result<crate::transcript::History>,
        states: HashMap<usize, Entity<TextViewState>>,
        cx: &mut Context<Self>,
    ) {
        self.loading_older = false;
        // The thread may have been replaced while the file was being read.
        if !matches!(self.session.transcript.items().first(), Some(Item::Older(id)) if id == leaf) {
            return;
        }
        let mut older = older.unwrap_or_else(|error| {
            let text = format!("Could not read older messages: {error:#}");
            vec![Item::Notice { text, error: true }].into()
        });
        if older.items.is_empty() {
            older.items.push(missing());
        }

        let count = older.items.len();
        self.session.transcript.prepend(older);
        let moved = |ix: usize| ix + count - 1;
        self.markdown = self
            .markdown
            .drain()
            .map(|(ix, state)| (moved(ix), state))
            .chain(states)
            .collect();
        self.diffs = self
            .diffs
            .drain()
            .map(|(ix, state)| (moved(ix), state))
            .collect();
        self.reveals = self
            .reveals
            .drain()
            .map(|(ix, reveal)| (moved(ix), reveal))
            .collect();
        self.expanded = self.expanded.drain().map(moved).collect();
        self.open_groups = self.open_groups.drain().map(moved).collect();
        self.sync_rows(Some(count));
        self.scroll.shift(count - 1);
        self.extend_find(cx);
        cx.notify();
    }

    fn show_history(&mut self, data: &Value, cx: &mut Context<Self>) {
        let newest = data["entries"].as_array().cloned().unwrap_or_default();
        let mut leaf = data["leafId"].as_str().map(str::to_string);
        let known: HashSet<_> = newest
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .collect();
        let is_new = |entry: &Value| entry["id"].as_str().is_some_and(|id| !known.contains(id));

        let mut entries = std::mem::take(&mut self.session.preview);
        entries.retain(is_new);
        let mut late = std::mem::take(&mut self.session.late_entries);
        late.retain(is_new);
        if let Some(last) = late.last() {
            leaf = last["id"].as_str().map(str::to_string);
        }
        entries.extend(newest);
        entries.extend(late);
        self.session.phase = Phase::Ready;
        self.show(Transcript::from_entries(&entries, leaf.as_deref()), cx);
        if let Some(text) = self.session.recovered.take() {
            self.change(cx, |this| {
                this.session.transcript.push_once(text, true);
                Vec::new()
            });
        }
        self.report_other_model(cx);
        self.check_uncertain(cx);
    }

    /// An engine that doesn't know a thread's model silently picks another one.
    fn report_other_model(&mut self, cx: &mut Context<Self>) {
        let (Some(before), Some(now)) = (self.session.last_model.take(), &self.session.model_id)
        else {
            return;
        };
        if before == *now {
            return;
        }
        let text = format!(
            "This thread last used {before}, but the engine opened it with {now}. To change the model, select its name below."
        );
        self.change(cx, |this| {
            this.session.transcript.push_once(text, true);
            Vec::new()
        });
    }

    fn can_send(&self, cx: &App) -> bool {
        self.session.phase == Phase::Ready
            && self.reading_file.is_none()
            && self.rewinding.is_ready()
            && !(self.revising.is_some() && self.session.busy)
            && (!self.attachments.is_empty() || !self.input.read(cx).value().trim().is_empty())
    }

    /// Sends what is in the message box. `later` lets a running agent finish first.
    fn submit(&mut self, later: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let text = self.input.read(cx).value().trim().to_string();
        if let Some(revising) = self.revising.take() {
            self.input
                .update(cx, |input, cx| input.set_value("", window, cx));
            let images = std::mem::take(&mut self.attachments);
            self.revise(revising, text, images, window, cx);
            return;
        }
        if self.session.busy && text.split_whitespace().next() == Some("/compact") {
            self.notice(
                "You can compact the thread after the agent finishes.",
                false,
                cx,
            );
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        if self.run_own_command(&text, window, cx) {
            return;
        }
        let images = std::mem::take(&mut self.attachments);
        self.sent = Some(cx.background_executor().now());
        self.send_when(later, text, images, cx);
    }

    /// Stop is where Send was, so the second click of a double-click must not count.
    fn click_stop(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if self.sent.is_none_or(|at| now.duration_since(at) >= UNREAD) {
            self.stop(cx);
        }
    }

    /// Takes the thread back to a message, and goes on from there with a new text. The
    /// engine keeps the replaced messages in the thread's file.
    fn revise(
        &mut self,
        revising: Revising,
        text: String,
        images: Vec<Arc<Image>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = if revising.reply {
            json!({"type": "edit_assistant_message", "entryId": revising.entry, "text": text})
        } else {
            json!({"type": "navigate_tree", "entryId": revising.entry})
        };
        let moving = self.move_to(command, cx);
        self.rewinding = cx.spawn_in(window, async move |this, cx| {
            let result = moving.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(history) => {
                    this.rewind(&history, cx);
                    if !revising.reply {
                        this.send(text, images, cx);
                    }
                }
                Err(Stuck { moved, reason }) => {
                    this.notice(format!("Could not change the message: {reason}"), true, cx);
                    this.insert_prompt(&text, window, cx);
                    this.attachments.extend(images);
                    // The thread already ends before the message, so the text is a new one.
                    this.revising = (!moved).then_some(revising);
                }
            });
        });
        cx.notify();
    }

    /// Runs a command that lets the thread go on from another message, and reads the
    /// thread as it is then.
    fn move_to(&mut self, command: Value, cx: &mut Context<Self>) -> Task<Result<Value, Stuck>> {
        let changed = self.session.ask(command);
        cx.spawn(async move |this, cx| {
            let stuck = |answer: &Value, moved| {
                let reason = answer["error"].as_str().unwrap_or("omo didn't answer");
                let reason = reason.to_string();
                Stuck { moved, reason }
            };
            let answer = changed.recv().await.unwrap_or_default();
            if answer["success"] != true || answer["data"]["outcome"] == "cancelled" {
                return Err(stuck(&answer, false));
            }
            let read = json!({"type": "get_entries", "tail": 1000});
            let history = this.update(cx, |this, _| this.session.ask(read));
            let Ok(history) = history else {
                return Err(stuck(&Value::Null, true));
            };
            let mut history = history.recv().await.unwrap_or_default();
            if history["success"] != true {
                return Err(stuck(&history, true));
            }
            Ok(history["data"].take())
        })
    }

    /// Whether the thread can go on from another branch now.
    fn can_switch(&self) -> bool {
        self.session.phase == Phase::Ready
            && !self.session.busy
            && self.revising.is_none()
            && self.rewinding.is_ready()
    }

    /// Goes on from the end of another branch.
    fn open_branch(&mut self, tip: String, cx: &mut Context<Self>) {
        if !self.can_switch() {
            return;
        }
        let command = json!({"type": "navigate_tree", "entryId": tip, "intent": "resume"});
        let moving = self.move_to(command, cx);
        self.rewinding = cx.spawn(async move |this, cx| {
            let result = moving.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| match result {
                Ok(history) => this.rewind(&history, cx),
                Err(Stuck { reason, .. }) => {
                    this.notice(format!("Could not open the branch: {reason}"), true, cx);
                }
            });
        });
        cx.notify();
    }

    /// Shows the thread as it is after the engine went back to an earlier message.
    fn rewind(&mut self, data: &Value, cx: &mut Context<Self>) {
        let entries = data["entries"].as_array();
        // Without a leaf, the thread has no messages anymore.
        self.session.transcript = match (entries, data["leafId"].as_str()) {
            (Some(entries), Some(leaf)) => Transcript::from_entries(entries, Some(leaf)),
            _ => Transcript::default(),
        };
        self.markdown.clear();
        self.reveals.clear();
        self.expanded.clear();
        self.diffs.clear();
        self.open_groups.clear();
        self.show_anew(cx);
        self.session.request_stats();
        cx.notify();
    }

    /// Lists the thread from scratch, after another one took its place.
    fn show_anew(&mut self, cx: &mut Context<Self>) {
        self.rows = activity::rows(self.session.transcript.items(), &self.open_groups);
        self.open_scroll(cx);
        self.restore_uncertain(cx);
        self.refresh_find(cx);
    }

    fn stop_revising(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revising = None;
        self.attachments.clear();
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn render_revising(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let text = if self.revising.as_ref()?.reply {
            "Your text replaces this reply and everything after it. The agent continues from it when you send a message."
        } else {
            "Your text replaces this message and everything after it. Files that the agent changed stay as they are."
        };
        let cancel = Button::new("stop-revising")
            .ghost()
            .small()
            .label("Cancel")
            .on_click(cx.listener(|this, _, window, cx| this.stop_revising(window, cx)));
        Some(
            h_flex()
                .gap_2()
                .px_1()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(div().min_w_0().flex_1().child(text))
                .child(cancel),
        )
    }

    /// Fills the message box of a thread that was just forked.
    pub fn prefill(
        &mut self,
        text: &str,
        images: Vec<Arc<Image>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_prompt(text, window, cx);
        self.attachments = images;
    }

    /// Runs a command that the engine leaves to its clients. False if it's none.
    pub fn run_own_command(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (command, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        match command {
            "/compact" => self.compact(rest.trim(), cx),
            "/model" => self.open_models(window, cx),
            "/thinking" => self.open_thinking(window, cx),
            "/tree" => {
                let view = cx.entity();
                window.defer(cx, move |window, cx| branches::open(view, window, cx));
            }
            "/trust" => self.session.request_trust(true),
            // With more words, omo itself can do something.
            "/mcp" if rest.trim().is_empty() => {
                let view = cx.entity();
                window.defer(cx, move |window, cx| surfaces::open(view, window, cx));
            }
            "/login" => {
                let view = cx.entity();
                window.defer(cx, move |window, cx| sign_ins::open(view, window, cx));
            }
            _ => return false,
        }
        true
    }

    fn notice(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            this.session.transcript.push_notice(text, error);
            Vec::new()
        });
    }

    /// Sends your last message again in its place. After a canceled retry, the engine has
    /// no reply that it could continue.
    fn repeat_last(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.session.transcript.items().iter().enumerate().rev();
        let last = items.filter_map(|(ix, item)| match item {
            Item::User { text, images } => Some((ix, text.clone(), images.clone())),
            _ => None,
        });
        let Some((ix, text, images)) = last.take(1).next() else {
            return;
        };
        let info = self.session.transcript.details(ix);
        if let Some(entry) = info.and_then(|info| info.entry.clone()) {
            let revising = Revising {
                entry,
                reply: false,
            };
            self.revise(revising, text, images, window, cx);
        }
    }

    /// Continues after a failed reply, without another message.
    fn retry(&mut self, cx: &mut Context<Self>) {
        self.session
            .request(json!({"type": "continue_from_leaf"}), Request::Retry);
        cx.notify();
    }

    /// What Escape does if no menu or list is open.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_some() || self.revising.take().is_some() {
            cx.notify();
        } else if self.peeking {
            self.peeking = false;
            cx.notify();
        } else if self.session.busy && self.session.dialogs.is_empty() {
            // While the agent asks something, only the Stop button ends the turn.
            self.stop(cx);
        }
    }

    /// Puts your last message in the empty message box.
    fn recall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).value().is_empty()
            && let Some(text) = self.session.transcript.last_sent().map(str::to_string)
        {
            cx.stop_propagation();
            self.input
                .update(cx, |input, cx| input.insert(text, window, cx));
        }
    }

    fn insert_prompt(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            let text = prompts::continuing(&input.value()[..input.cursor()], prompt);
            input.insert(text, window, cx);
        });
        self.focus(window, cx);
    }

    /// Puts messages that the engine doesn't have back in the message box.
    fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for sent in std::mem::take(&mut self.session.returned) {
            self.insert_prompt(&sent.text, window, cx);
            self.attachments.extend(sent.images);
        }
        cx.notify();
    }

    fn queued_images(&self, message: &Queued) -> &[Arc<Image>] {
        let images = message.sent_id.as_ref();
        let images = images.and_then(|id| self.session.sent_images.get(id));
        images.map(Vec::as_slice).unwrap_or_default()
    }

    fn prepare_queue_pictures(&mut self, cx: &mut Context<Self>) {
        let queue = self.session.queue.iter();
        let shown =
            queue.flat_map(|message| self.queued_images(message).iter().take(MAX_THUMBNAILS));
        let shown: Vec<_> = shown.cloned().collect();
        self.prepare_pictures(shown, cx);
    }

    fn save_prompt(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        match prompts::save(&text) {
            Ok(()) => self.notice("Saved the prompt. You find it under Prompts.", false, cx),
            Err(error) => self.notice(format!("Could not save the prompt: {error:#}"), true, cx),
        }
    }

    fn remove_prompt(&mut self, prompt: &str, cx: &mut Context<Self>) {
        if let Err(error) = prompts::remove(prompt) {
            self.notice(format!("Could not remove the prompt: {error:#}"), true, cx);
        }
    }

    fn render_prompts(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let view = cx.entity();
        Button::new("prompts")
            .ghost()
            .icon(IconName::Bookmark)
            .accessibility_label("Prompts")
            .tooltip("Prompts")
            .when(compact, |button| button.small())
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, window, cx| {
                let empty = view.read(cx).input.read(cx).value().trim().is_empty();
                let saving = view.clone();
                let save = PopupMenuItem::new("Save this message as a prompt")
                    .disabled(empty)
                    .on_click(move |_, _, cx| saving.update(cx, |view, cx| view.save_prompt(cx)));
                let prompts = match prompts::all() {
                    Ok(prompts) => prompts,
                    Err(error) => return menu.label(format!("{error:#}")),
                };
                if prompts.is_empty() {
                    return menu.item(save);
                }
                let menu = prompts.iter().fold(menu, |menu, prompt| {
                    let (view, prompt) = (view.clone(), prompt.clone());
                    let item = PopupMenuItem::new(prompts::title(&prompt));
                    menu.item(item.on_click(move |_, window, cx| {
                        view.update(cx, |view, cx| view.insert_prompt(&prompt, window, cx));
                    }))
                });
                let view = view.clone();
                menu.separator()
                    .item(save)
                    .submenu("Remove", window, cx, move |menu, _, _| {
                        prompts.iter().fold(menu, |menu, prompt| {
                            let (view, prompt) = (view.clone(), prompt.clone());
                            let item = PopupMenuItem::new(prompts::title(&prompt));
                            menu.item(item.on_click(move |_, _, cx| {
                                view.update(cx, |view, cx| view.remove_prompt(&prompt, cx));
                            }))
                        })
                    })
            })
    }

    fn send(&mut self, text: String, images: Vec<Arc<Image>>, cx: &mut Context<Self>) {
        self.send_when(false, text, images, cx);
    }

    fn send_when(
        &mut self,
        later: bool,
        text: String,
        images: Vec<Arc<Image>>,
        cx: &mut Context<Self>,
    ) {
        self.drop_proposal();
        if !self.session.busy {
            self.scroll.follow();
        }
        let mut id = [0; 16];
        getrandom::fill(&mut id).expect("no random numbers available");
        let sent = Sent {
            id: hex::encode(id),
            thread: self.session.session_id.clone(),
            text,
            images,
            at: chrono::Utc::now().timestamp_millis(),
            later,
        };
        // The agent gets it later, so until then it's in the queue.
        if !self.session.busy {
            self.change(cx, |this| {
                this.session.transcript.push_sent(&sent);
                Vec::new()
            });
        }
        self.session.deliver(sent, self.session.busy);
    }

    fn queue_files(
        &mut self,
        files: impl IntoIterator<Item = Result<Attachment>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_files.extend(files);
        if self.reading_file.is_none() {
            self.read_next(window, cx);
        }
        cx.notify();
    }

    fn read_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(file) = self.pending_files.pop_front() {
            let Ok(Attachment::File(path)) = file else {
                self.attach(vec![file], window, cx);
                continue;
            };
            let reading = cx.background_spawn(async move { attachments::read(&path) });
            self.reading_file = Some(cx.spawn_in(window, async move |this, cx| {
                let file = reading.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.attach(vec![Ok(file)], window, cx);
                    this.read_next(window, cx);
                });
            }));
            return;
        }
        self.reading_file = None;
        cx.notify();
    }

    fn attach(
        &mut self,
        attachments: Vec<Result<Attachment>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut images = Vec::new();
        for attachment in attachments {
            match attachment {
                Ok(Attachment::Image(image)) => images.push(Ok(image)),
                Ok(Attachment::File(path)) => self.input.update(cx, |input, cx| {
                    let typed = input.value();
                    let before = typed[..input.cursor()].chars().next_back();
                    let space = before.is_some_and(|last| !last.is_whitespace());
                    let space = if space { " " } else { "" };
                    let text = format!("{space}{} ", attachments::mention(&path));
                    input.insert(text, window, cx);
                }),
                Err(error) => images.push(Err(error)),
            }
        }
        self.change(cx, |this| {
            for image in images {
                let size: usize = this.attachments.iter().map(|image| image.bytes.len()).sum();
                match image {
                    Ok(image) if size + image.bytes.len() <= attachments::MAX_BYTES => {
                        this.attachments.push(image);
                    }
                    Ok(_) => {
                        let text = "The images of one message can't be larger than 11 MB in total.";
                        this.session.transcript.push_notice(text, true);
                    }
                    Err(error) => this
                        .session
                        .transcript
                        .push_notice(format!("{error:#}"), true),
                }
            }
            Vec::new()
        });
    }

    fn choose_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let files = match chosen.await {
                Ok(Ok(Some(paths))) => paths
                    .into_iter()
                    .map(|path| Ok(Attachment::File(path)))
                    .collect(),
                Ok(Err(error)) => vec![Err(error)],
                Ok(Ok(None)) | Err(_) => return,
            };
            // Fails only if the thread closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| this.queue_files(files, window, cx));
        })
        .detach();
    }

    /// Ends the turn and pauses the thread, so background work and goals don't start
    /// the agent again. A message or [`Self::end_pause`] ends the pause.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.session
            .request(json!({"type": "abort", "intent": "stop"}), Request::Abort);
        cx.notify();
    }

    fn end_pause(&mut self, cx: &mut Context<Self>) {
        self.session
            .request(json!({"type": "resume_session"}), Request::Resume);
        cx.notify();
    }

    fn receive(&mut self, batch: Vec<EngineEvent>, cx: &mut Context<Self>) {
        let turned = |event: &EngineEvent| matches!(event, EngineEvent::Record(record) if record["type"] == "turn_end");
        if batch.iter().any(turned) {
            self.read_git(cx);
        }
        let mut events = Vec::new();
        for event in batch {
            if let EngineEvent::Record(record) = &event
                && record["success"] == true
                && let Some(id) = record["id"].as_str()
                && matches!(self.session.requests.get(id), Some(Request::History))
            {
                self.session.requests.remove(id);
                self.receive_events(std::mem::take(&mut events), cx);
                self.show_history(&record["data"], cx);
            } else {
                events.push(event);
            }
        }
        self.receive_events(events, cx);
        for (id, timeout) in std::mem::take(&mut self.session.expiring) {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(timeout).await;
                // Fails only if the window closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    this.change(cx, |this| {
                        this.session.expire(&id);
                        Vec::new()
                    });
                    cx.notify();
                });
            })
            .detach();
        }
        if self.session.engine.is_none() {
            self.disconnect();
        }
        let finished = |event: &ThreadEvent| matches!(event, ThreadEvent::Finished(_));
        if self.session.busy {
            self.drop_proposal();
        } else if self.session.events.iter().any(finished) {
            self.propose(cx);
        }
        for event in self.session.events.drain(..) {
            cx.emit(event);
        }
        if let Some(page) = self.session.page.take() {
            cx.open_url(&page);
        }
        if self.session.closed {
            self.session.closed = false;
            self.reopen(cx);
        }
        if std::mem::take(&mut self.session.kept) {
            self.release_later(cx);
        }
        self.follow_edited(cx);
        if self.session.engine.is_none() {
            self.restore_uncertain(cx);
        }
    }

    fn receive_events(&mut self, batch: Vec<EngineEvent>, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            let changes = batch.into_iter().filter_map(|event| match event {
                EngineEvent::Record(record) => this.session.receive_record(&record),
                EngineEvent::Disconnected(reason) => {
                    this.session.lose(&reason);
                    None
                }
            });
            changes.collect()
        });
    }

    fn set_auto_compaction(&mut self, on: bool, cx: &mut Context<Self>) {
        self.session.request_auto_compaction(on);
        let saved = self
            .session
            .session_id
            .as_ref()
            .map(|id| threads::set_auto_compaction(id, on));
        if let Some(Err(error)) = saved {
            self.change(cx, |this| {
                this.session
                    .transcript
                    .push_notice(format!("Could not save the setting: {error:#}"), true);
                Vec::new()
            });
        }
        cx.notify();
    }

    /// `keep` says what the summary should keep, if anything.
    fn compact(&mut self, keep: &str, cx: &mut Context<Self>) {
        let mut command = json!({"type": "compact"});
        if !keep.is_empty() {
            command["customInstructions"] = json!(keep);
        }
        self.session.request(command, Request::Compact);
        self.session.compacting = true;
        cx.notify();
    }

    fn cancel_compaction(&mut self, cx: &mut Context<Self>) {
        self.session.request(
            json!({"type": "abort_compaction"}),
            Request::CancelCompaction,
        );
        cx.notify();
    }

    fn edit_queued(&mut self, message: Queued, window: &mut Window, cx: &mut Context<Self>) {
        self.queue_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            // Unlike a new value, this moves the cursor to the end.
            input.insert(message.text.clone(), window, cx);
            input.focus(window, cx);
        });
        self.editing = Some(message);
        cx.notify();
    }

    fn save_queued(&mut self, cx: &mut Context<Self>) {
        let text = self.queue_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        if let Some(message) = self.editing.take()
            && *message.text != text
        {
            self.session.edit_queued(&message, text);
        }
        cx.notify();
    }

    /// Ends a change of a message that isn't queued anymore, and keeps its text.
    fn follow_edited(&mut self, cx: &mut Context<Self>) {
        let queue = &self.session.queue;
        let gone = |edited: &mut Queued| queue.iter().all(|message| message.id != edited.id);
        if let Some(message) = self.editing.take_if(gone) {
            let text = self.queue_input.read(cx).value().to_string();
            if *message.text != text {
                self.change(cx, |this| {
                    this.session.report_unsaved(&text);
                    Vec::new()
                });
            }
            cx.notify();
        }
    }

    /// Moves the cursor to the answer box when the agent asks for text.
    fn prepare_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asks = |dialog: &&Dialog| dialog.typed.is_some() || !dialog.questions.is_empty();
        let asked = self.session.dialogs.front().filter(asks);
        let id = asked.map(|dialog| dialog.id.clone());
        if id == self.answering {
            return;
        }
        // Nothing of a secret stays behind, however its question ended.
        self.secret_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        match asked {
            Some(dialog) if dialog.secret => {
                self.secret_input
                    .update(cx, |input, cx| input.focus(window, cx));
            }
            Some(dialog) => self.answer_input.update(cx, |input, cx| {
                input.set_value(dialog.typed.clone().unwrap_or_default(), window, cx);
                // A question can come at any time, so it must not catch what you type.
                if dialog.typed.is_some() {
                    input.focus(window, cx);
                }
            }),
            None => self.focus(window, cx),
        }
        self.answering = id;
    }

    fn choose(&mut self, question: usize, option: usize, cx: &mut Context<Self>) {
        let nothing_typed = self.answer_input.read(cx).value().trim().is_empty();
        let Some(dialog) = self.session.dialogs.front_mut() else {
            return;
        };
        let single = dialog.questions.len() == 1;
        let Some(question) = dialog.questions.get_mut(question) else {
            return;
        };
        if question.multiple {
            if !question.selected.remove(&option) {
                question.selected.insert(option);
            }
        } else {
            question.selected = BTreeSet::from([option]);
            if single && nothing_typed {
                self.answer_questions(cx);
            }
        }
        cx.notify();
    }

    fn answer_questions(&mut self, cx: &mut Context<Self>) {
        let text = self.answer_input.read(cx).value().trim().to_string();
        let Some(dialog) = self.session.dialogs.front() else {
            return;
        };
        let one = dialog.questions.len() == 1;
        let mut answers = serde_json::Map::new();
        for question in &dialog.questions {
            let labels = question.selected.iter().map(|ix| &*question.options[*ix].0);
            let mut answer = json!({"selected": labels.collect::<Vec<_>>()});
            if one && !text.is_empty() {
                answer["text"] = json!(text);
            } else if question.selected.is_empty() {
                continue;
            }
            answers.insert(question.id.clone(), answer);
        }
        let mut answer = json!({"answers": answers});
        if !one && !text.is_empty() {
            answer["comment"] = json!(text);
        } else if answers.is_empty() {
            return;
        }
        if let Some(dialog) = self.session.dialogs.pop_front() {
            self.session.answer(&dialog, answer);
        }
        cx.notify();
    }

    fn answer_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let secret = self.secret_input.read(cx).value().to_string();
        let asked = |dialog: &mut Dialog| dialog.secret && !secret.is_empty();
        if let Some(dialog) = self.session.dialogs.pop_front_if(asked) {
            self.secret_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.session.answer(&dialog, json!({"value": secret}));
        }
        cx.notify();
    }

    fn answer_typed(&mut self, cx: &mut Context<Self>) {
        if self
            .session
            .dialogs
            .front()
            .is_some_and(|dialog| !dialog.questions.is_empty())
        {
            return self.answer_questions(cx);
        }
        let text = self.answer_input.read(cx).value().to_string();
        if let Some(dialog) = self
            .session
            .dialogs
            .pop_front_if(|dialog| dialog.typed.is_some())
        {
            self.session.answer(&dialog, json!({"value": text}));
        }
        cx.notify();
    }

    /// Switches this thread only. Without the scope, the engine also changes
    /// the default model of every new thread on this computer.
    fn set_model(&mut self, model: &Model, cx: &mut Context<Self>) {
        let command = json!({
            "type": "set_model",
            "provider": model.provider,
            "modelId": model.id,
            "scope": "session",
        });
        self.session.request(command, Request::SetModel);
        cx.notify();
    }

    /// Changes this thread only, like [`Self::set_model`].
    fn set_thinking(&mut self, level: &str, cx: &mut Context<Self>) {
        let command = json!({"type": "set_thinking_level", "level": level, "scope": "turn"});
        self.session
            .request(command, Request::SetThinking(level.into()));
        cx.notify();
    }

    fn render_thinking(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = models::thinking_label(&self.session.thinking);
        let button = Button::new("thinking")
            .ghost()
            .dropdown_caret(!self.composer_layout.is_some_and(|l| l.tight))
            .tooltip(format!("Thinking level: {label}"))
            .when(compact, |button| button.small())
            .map(|button| {
                if self.composer_layout.is_some_and(|l| l.tight) {
                    button
                        .icon(IconName::Brain)
                        .accessibility_label(format!("Thinking: {label}"))
                } else {
                    button.icon(IconName::Brain).label(label)
                }
            })
            .disabled(self.session.phase != Phase::Ready);
        let toggle = cx.listener(|this, open: &bool, window, cx| {
            if *open {
                this.open_thinking(window, cx);
            } else {
                this.thinking_menu.close();
                cx.notify();
            }
        });
        self.thinking_menu
            .render("thinking-menu", Anchor::BottomLeft, button, toggle, cx)
    }

    fn open_thinking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.thinking_levels.len() < 2 {
            return self.notice("This model has no thinking levels.", false, cx);
        }
        let (view, levels) = (cx.entity(), self.session.thinking_levels.clone());
        let current = self.session.thinking.clone();
        let back = self.input.focus_handle(cx);
        Menu::open(
            self,
            |this| &mut this.thinking_menu,
            Some(back),
            move |menu, _, _| {
                levels.iter().fold(menu, |menu, level| {
                    let (view, level) = (view.clone(), level.clone());
                    let item = PopupMenuItem::new(models::thinking_label(&level))
                        .checked(level == current)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| view.set_thinking(&level, cx));
                        });
                    menu.item(item)
                })
            },
            window,
            cx,
        );
    }

    /// omo has fast mode only for models of a ChatGPT subscription, and remembers it for
    /// each model.
    fn render_fast(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if self.session.provider != "chatgpt-subscription" {
            return None;
        }
        let fast = self.session.fast;
        let tooltip = if fast {
            "Fast mode is on for this model"
        } else {
            "Turn on fast mode for this model, in all threads"
        };
        let button = Button::new("fast-mode")
            .ghost()
            .small()
            .icon(IconName::Zap)
            .text_color(if fast {
                cx.theme().warning
            } else {
                cx.theme().muted_foreground
            })
            .tooltip(tooltip)
            .accessibility_label(tooltip)
            .disabled(self.session.phase != Phase::Ready)
            .on_click(cx.listener(move |this, _, _, cx| {
                let command = json!({"type": "set_fast_mode", "enabled": !fast});
                this.session.request(command, Request::FastMode);
                cx.notify();
            }));
        Some(button)
    }

    /// Changes this thread only. It counts from the agent's next request.
    fn set_approval(&mut self, mode: &'static str, cx: &mut Context<Self>) {
        let command = json!({"type": "set_permission_preset", "permissionPreset": mode});
        self.session.request(command, Request::SetApproval(mode));
        cx.notify();
    }

    fn open_approval(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (view, current) = (cx.entity(), self.session.approval.clone());
        let back = self.input.focus_handle(cx);
        Menu::open(
            self,
            |this| &mut this.approval_menu,
            Some(back),
            move |menu, _, cx| {
                // The library's limit would cut off the longest line.
                let menu = menu.max_w(px(Layout::get(cx).rem() * 36.));
                let menu = APPROVAL_MODES.iter().fold(menu, |menu, mode| {
                    let view = view.clone();
                    let (label, meaning) = approval(Some(mode));
                    let item = PopupMenuItem::new(format!("{label}: {meaning}"))
                        .checked(current.as_deref() == Some(mode))
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| view.set_approval(mode, cx));
                        });
                    menu.item(item)
                });
                let view = view.clone();
                let rules = PopupMenuItem::new("Always allowed in this project…");
                menu.separator().item(rules.on_click(move |_, window, cx| {
                    let view = view.clone();
                    window.defer(cx, move |window, cx| rules::open(view, window, cx));
                }))
            },
            window,
            cx,
        );
    }

    fn render_approval(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (label, meaning) = approval(self.session.approval.as_deref());
        let color = match self.session.approval.as_deref() {
            Some("full-access") | None => cx.theme().warning,
            _ => cx.theme().muted_foreground,
        };
        let button = Button::new("approval")
            .ghost()
            .small()
            .dropdown_caret(true)
            .text_color(color)
            .accessibility_label(format!("Approval mode: {label}. {meaning}"))
            .tooltip(meaning)
            .label(label)
            .disabled(self.session.phase != Phase::Ready);
        let toggle = cx.listener(|this, open: &bool, window, cx| {
            if *open {
                this.open_approval(window, cx);
            } else {
                this.approval_menu.close();
                cx.notify();
            }
        });
        self.approval_menu
            .render("approval-menu", Anchor::BottomLeft, button, toggle, cx)
    }

    /// Saves an answer for this folder, also for omo in the terminal.
    fn answer_trust(&mut self, choice: &str, cx: &mut Context<Self>) {
        if let Some(trust) = &self.session.trust {
            let command =
                json!({"type": "set_project_trust", "choice": choice, "expectedCwd": trust.cwd});
            self.session.request(command, Request::SetTrust);
        }
        cx.notify();
    }

    /// Why there is no connection, and how to get one.
    fn render_outage(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        self.session.config.as_ref()?;
        if self.session.phase != Phase::Stopped {
            return None;
        }
        let outage = self.session.outage.as_ref();
        let text = outage.map_or("Disconnected".into(), |outage| outage.text.clone());
        let details = outage.map(|outage| &*outage.details);
        let toggle = details.map(|_| {
            Button::new("outage-details")
                .small()
                .ghost()
                .label(if self.show_outage {
                    "Hide details"
                } else {
                    "Details"
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_outage = !this.show_outage;
                    cx.notify();
                }))
        });
        let reconnect = Button::new("reconnect")
            .small()
            .outline()
            .label("Reconnect")
            .on_click(cx.listener(|this, _, _, cx| this.reopen(cx)));
        let details = details.filter(|_| self.show_outage);
        Some(
            v_flex()
                .gap_2()
                // Above the buttons, so that they stay in place. Messages in the thread
                // count from the start.
                .children(
                    details
                        .map(|details| self.output_block(usize::MAX, "Details", details, None, cx)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().min_w_0().flex_1().child(text))
                        .children(toggle)
                        .child(reconnect),
                ),
        )
    }

    /// Asks whether to trust the project. An answer reloads the thread's skills and
    /// settings, so this waits for the end of a turn.
    fn render_trust(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let trust = self.session.trust.as_ref();
        let trust = trust.filter(|_| !self.session.busy)?;
        let question = if trust.trusted {
            "omo trusts this project and loads these files:"
        } else {
            "Do you trust this project? omo skips or limits these files until you do:"
        };
        let choices = trust
            .choices
            .iter()
            .enumerate()
            .map(|(ix, (choice, label))| {
                let choice = choice.clone();
                Button::new(("trust", ix))
                    .outline()
                    .label(label.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.answer_trust(&choice, cx)))
            });
        let later = Button::new("trust-later")
            .ghost()
            .label("Not now")
            .on_click(cx.listener(|this, _, _, cx| {
                this.session.trust = None;
                cx.notify();
            }));
        Some(
            v_flex()
                .gap_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(cx.theme().border)
                .text_sm()
                .child(question)
                .child(trust.files.join("\n"))
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child("They can run commands on your computer without asking."),
                )
                .child(h_flex().flex_wrap().gap_2().children(choices).child(later)),
        )
    }

    /// That the thread is paused, and how to continue it.
    fn render_paused(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let waiting = self.session.paused.filter(|_| !self.session.busy)?;
        let text = match waiting {
            0 => "Paused. Send a message or resume to continue.".into(),
            1 => "Paused with 1 update waiting. Send a message or resume to continue.".into(),
            _ => format!(
                "Paused with {waiting} updates waiting. Send a message or resume to continue."
            ),
        };
        let resume = Button::new("resume")
            .small()
            .outline()
            .label("Resume")
            .on_click(cx.listener(|this, _, _, cx| this.end_pause(cx)));
        Some(
            h_flex()
                .gap_2()
                .px_1()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(div().min_w_0().flex_1().child(text))
                .child(resume),
        )
    }

    /// Says that the limits of the model's provider run short, also without the panel.
    fn render_limit_warning(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let provider = &self.session.provider;
        // An account that reached its limit has a message of its own.
        let problems = &mut self.session.problems.iter();
        if problems.any(|problem| problem.provider == *provider) {
            return None;
        }
        let model = self.session.model_id.as_deref().unwrap_or_default();
        let now = chrono::Local::now();
        let warning = limits::warning(&self.session.usage.accounts, provider, model, now)?;
        let closed = cx.try_global::<limits::Closed>();
        if closed.is_some_and(|closed| closed.has(&warning, now)) {
            return None;
        }
        let text = warning.text.clone();
        let close = Button::new("close-limit-warning")
            .ghost()
            .small()
            .icon(IconName::Close)
            .accessibility_label("Close until the limit resets")
            .tooltip("Close until the limit resets")
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.default_global::<limits::Closed>().close(&warning);
                cx.notify();
            }));
        Some(
            h_flex()
                .gap_2()
                .px_1()
                .text_sm()
                .text_color(cx.theme().warning)
                .child(div().min_w_0().flex_1().child(text))
                .child(close),
        )
    }

    /// The messages that the agent gets later. You can still change or remove them.
    fn render_queue(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let queue = &self.session.queue;
        let title = if !self.session.busy {
            "Queued. The agent gets this when it continues."
        } else if queue.iter().all(|message| message.later) {
            "Queued. The agent gets this when it's done."
        } else {
            "Queued. The agent gets this after its current step."
        };
        let mixed = queue.iter().any(|message| !message.later);
        let editing = self.editing.as_ref().map(|message| &message.id);
        let rows = queue.iter().enumerate().map(|(ix, message)| {
            if editing == Some(&message.id) {
                let save = Button::new("save-queued")
                    .primary()
                    .small()
                    .label("Save")
                    .on_click(cx.listener(|this, _, _, cx| this.save_queued(cx)));
                let cancel = Button::new("cancel-queued")
                    .ghost()
                    .small()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.editing = None;
                        cx.notify();
                    }));
                return v_flex()
                    .gap_1()
                    .child(Textarea::new(&self.queue_input))
                    .child(h_flex().gap_1().child(save).child(cancel));
            }
            let (edited, id) = (message.clone(), message.id.clone());
            let edit = Button::new(("edit-queued", ix))
                .ghost()
                .small()
                .icon(IconName::Pencil)
                .accessibility_label("Edit the queued message")
                .tooltip("Edit")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.edit_queued(edited.clone(), window, cx);
                }));
            let remove = Button::new(("remove-queued", ix))
                .ghost()
                .small()
                .icon(IconName::Close)
                .accessibility_label("Remove the queued message")
                .tooltip("Remove")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.session.remove_queued(&id);
                    cx.notify();
                }));
            let text = div().min_w_0().flex_1().line_clamp(3).text_ellipsis();
            let images = self.queued_images(message);
            // Messages in the thread count from the start.
            let images = (!images.is_empty()).then(|| self.thumbnails(usize::MAX - ix, images, cx));
            v_flex().children(images).child(
                h_flex()
                    .gap_1()
                    .items_start()
                    .child(text.child(message.text.clone()))
                    .children((mixed && message.later).then(|| {
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("When it's done")
                    }))
                    .child(edit)
                    .child(remove),
            )
        });
        let rows: Vec<_> = rows.collect();
        (!rows.is_empty()).then(|| {
            v_flex()
                .id("queue")
                .max_h(px(200.))
                .overflow_y_scroll()
                .gap_1()
                .px_1()
                .text_sm()
                .child(div().text_color(cx.theme().muted_foreground).child(title))
                .children(rows)
        })
    }

    /// The sign-in that runs, or the accounts that keep this thread's model from answering.
    fn render_accounts(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let ready = self.session.phase == Phase::Ready;
        let row = |text: String| {
            h_flex()
                .gap_2()
                .px_1()
                .text_sm()
                .child(div().min_w_0().flex_1().child(text))
        };
        let button = |id: (&'static str, usize), label: &'static str| {
            Button::new(id)
                .small()
                .outline()
                .label(label)
                .disabled(!ready)
        };
        if let Some((provider, progress)) = &self.session.signing_in {
            let name = usage::provider_name(provider);
            let cancel = button(("cancel-sign-in", 0), "Cancel")
                .on_click(cx.listener(|this, _, _, cx| this.cancel_sign_in(cx)));
            let text = format!("Signing in to {name}… {progress}");
            return Some(v_flex().child(row(text).child(cancel)));
        }
        let problems = if self.session.failure.is_empty() {
            &self.session.problems
        } else {
            &self.session.failure
        };
        let problems = problems.iter().enumerate();
        let mut problems = problems
            .filter(|(_, problem)| problem.provider == self.session.provider)
            .peekable();
        problems.peek()?;
        let warning = cx.theme().warning;
        let rows = problems.map(|(ix, problem)| {
            let (blocked, provider) = (problem.clone(), problem.provider.clone());
            row(problem.text.clone())
                .text_color(warning)
                .children(problem.blocked.then(|| {
                    button(("unblock", ix), "Unblock")
                        .on_click(cx.listener(move |this, _, _, cx| this.unblock(&blocked, cx)))
                }))
                .child(
                    button(("sign-in-again", ix), "Sign in")
                        .on_click(cx.listener(move |this, _, _, cx| this.sign_in(&provider, cx))),
                )
        });
        Some(v_flex().gap_2().children(rows))
    }

    fn render_suggestions(
        &self,
        suggestions: Vec<Entry>,
        layout: ComposerLayout,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if suggestions.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (muted, accent) = (theme.muted_foreground, theme.accent);
        let rows = suggestions.into_iter().enumerate().map(|(ix, entry)| {
            h_flex()
                .id(("suggestion", ix))
                .flex_none()
                .gap_3()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(ix == self.picked, |row| row.bg(accent))
                .child(div().min_w_0().truncate().child(entry.text))
                .children((!layout.tight).then(|| {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(muted)
                        .child(entry.description)
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.picked = ix;
                    this.pick(window, cx);
                }))
        });
        Some(
            v_flex()
                .id("suggestions")
                .track_scroll(&self.picker_scroll)
                .max_h(rems(layout.suggestions))
                .overflow_y_scroll()
                .p_1()
                .rounded_lg()
                .border_1()
                .border_color(theme.border)
                .text_sm()
                .children(rows.collect::<Vec<_>>()),
        )
    }

    fn render_model(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = Button::new("model")
            .ghost()
            .dropdown_caret(true)
            .max_w(rems(if compact { 10. } else { 17. }))
            .tooltip(self.session.label.clone())
            .when(compact, |button| button.small())
            .label(self.session.label.clone())
            .disabled(self.session.phase != Phase::Ready || self.session.models.is_empty());
        let toggle = cx.listener(|this, open: &bool, window, cx| {
            if *open {
                this.open_models(window, cx);
            } else {
                this.model_picker = None;
                this.focus(window, cx);
                cx.notify();
            }
        });
        let picker = self.model_picker.clone();
        gpui_kit::component::popover::Popover::new("model-menu")
            .anchor(Anchor::BottomLeft)
            .trigger(button)
            .open(picker.is_some())
            .on_open_change(toggle)
            .when_some(picker.as_ref(), |popover, picker| {
                popover.track_focus(&picker.read(cx).search.focus_handle(cx))
            })
            .content(move |_, window, _| {
                let width = rems(21.)
                    .to_pixels(window.rem_size())
                    .min(window.viewport_size().width - px(32.));
                div().w(width).children(picker.clone())
            })
    }

    fn open_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.models.is_empty() {
            return self.notice("The engine offers no other model.", false, cx);
        }
        let view = cx.weak_entity();
        let picker = cx.new(|cx| models::ModelPicker::new(self, view, window, cx));
        let search = picker.read(cx).search.focus_handle(cx);
        self.model_picker = Some(picker);
        cx.notify();
        window.defer(cx, move |window, cx| search.focus(window, cx));
    }

    fn answer(&mut self, choice: usize, cx: &mut Context<Self>) {
        if let Some(mut dialog) = self.session.dialogs.pop_front() {
            let (_, answer) = dialog.choices.swap_remove(choice);
            self.session.answer(&dialog, answer);
        }
        cx.notify();
    }

    /// Answers the approval in view with one of its choices, unless it only just appeared.
    pub fn decide(&mut self, choice: &str, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let pressed = self.decided.replace(now);
        let Some(dialog) = self.session.dialogs.front() else {
            return;
        };
        let read = |since: Instant| now.duration_since(since) >= UNREAD;
        let seen = self.asked.as_ref().filter(|(id, _)| *id == dialog.id);
        if dialog.permission.is_none()
            || !seen.is_some_and(|(_, since)| read(*since))
            || !pressed.is_none_or(read)
        {
            return;
        }
        let choice = dialog.choices.iter().position(|(label, _)| label == choice);
        if let Some(choice) = choice {
            self.answer(choice, cx);
        }
    }

    /// Runs an update of the transcript and brings the list and Markdown in line with it.
    fn change(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut Self) -> Vec<Changed>) {
        let known = self.session.transcript.items().len();
        let changes = update(self);
        let added = self.session.transcript.items().len() - known;

        let mut changed: HashSet<usize> = changes.into_iter().map(|Changed(ix)| ix).collect();
        changed.extend(known..known + added);
        for ix in &changed {
            let Item::Assistant(text) = &self.session.transcript.items()[*ix] else {
                continue;
            };
            let reveal = self.reveals.entry(*ix).or_default();
            if cx.reduce_motion() || !reveal.retarget(text) {
                *reveal = Reveal::complete(text);
                if let Some(state) = self.markdown.get(ix) {
                    state.update(cx, |state, cx| state.set_text(text, cx));
                }
            }
        }
        if added > 0
            || changed
                .iter()
                .any(|&ix| activity::pinned(&self.session.transcript.items()[ix]))
        {
            self.sync_rows(None);
        }
        self.follow_find(&changed, cx);
        self.arrived(known, &changed);
        for ix in changed.into_iter().filter(|ix| *ix < known) {
            if let Some(row) = activity::position(&self.rows, ix) {
                self.scroll.remeasure(row..row + 1);
            }
        }
        if !self.reveals.is_empty() && !self.revealing {
            self.reveal(cx);
        }
        cx.notify();
    }

    /// Shows the waiting text of live replies bit by bit until all of it is there.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        self.revealing = true;
        self._revealing = cx.spawn(async move |this, cx| {
            let mut last = cx.background_executor().now();
            loop {
                cx.background_executor().timer(REVEAL_INTERVAL).await;
                let now = cx.background_executor().now();
                let elapsed = now - last;
                last = now;
                let more = this.update(cx, |this, cx| this.reveal_more(elapsed, cx));
                if !more.unwrap_or(false) {
                    break;
                }
            }
        });
    }

    /// Returns whether text is still waiting.
    fn reveal_more(&mut self, elapsed: Duration, cx: &mut Context<Self>) -> bool {
        let (items, markdown, scroll) = (
            self.session.transcript.items(),
            &self.markdown,
            &self.scroll,
        );
        let streaming = self.session.transcript.streaming();
        self.reveals.retain(|ix, reveal| {
            let Item::Assistant(text) = &items[*ix] else {
                return false;
            };
            let next = reveal.advance(text, elapsed, !streaming.contains(ix));
            if !next.is_empty() {
                if let Some(state) = markdown.get(ix) {
                    state.update(cx, |state, cx| state.push_str(next, cx));
                }
                if let Some(row) = activity::position(&self.rows, *ix) {
                    scroll.remeasure(row..row + 1);
                }
            }
            // A reply that may still grow keeps its place.
            reveal.shown().len() < text.len() || streaming.contains(ix)
        });
        self.revealing = self.reveals.iter().any(|(ix, reveal)| {
            matches!(&items[*ix], Item::Assistant(text) if reveal.shown().len() < text.len())
        });
        cx.notify();
        self.revealing
    }

    /// Shows or hides the details of an item.
    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&ix) {
            self.expanded.insert(ix);
        }
        if let Some(row) = activity::position(&self.rows, ix) {
            self.scroll.pin_click();
            self.scroll.remeasure(row..row + 1);
        }
        cx.notify();
    }

    fn prepare_diff(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.contains(&ix) || self.diffs.contains_key(&ix) {
            return;
        }
        let Item::Tool {
            patch: Some(patch), ..
        } = &self.session.transcript.items()[ix]
        else {
            return;
        };
        let text = patch.text.clone();
        self.diffs.insert(ix, Preview::Parsing(text.clone()));
        let parsing = cx.background_spawn(async move {
            let files = DiffFile::parse(&text)
                .ok()
                .filter(|files| !files.is_empty());
            let height = diff_height(&text);
            (text, files, height)
        });
        cx.spawn(async move |this, cx| {
            let (text, files, height) = parsing.await;
            let _ = this.update(cx, |this, cx| {
                // Loading history can shift the index or replace the transcript entirely.
                let Some(ix) = this.diffs.iter().find_map(|(&ix, preview)| {
                    matches!(preview, Preview::Parsing(key) if Arc::ptr_eq(key, &text))
                        .then_some(ix)
                }) else {
                    return;
                };
                let preview = match files {
                    Some(files) => Preview::Ready(cx.new(|cx| DiffState::new(files, cx)), height),
                    None => Preview::Unavailable,
                };
                this.diffs.insert(ix, preview);
                if let Some(row) = activity::position(&this.rows, ix) {
                    this.scroll.remeasure(row..row + 1);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn prepare_pictures(
        &mut self,
        images: impl IntoIterator<Item = Arc<Image>>,
        cx: &mut Context<Self>,
    ) {
        for image in images {
            self.pictures
                .entry(image.id())
                .or_insert_with(|| Picture::new(image, Some(picture::THUMBNAIL), cx));
        }
    }

    fn render_item(&mut self, ix: usize, keyboard: bool, cx: &mut Context<Self>) -> AnyElement {
        if matches!(self.session.transcript.items()[ix], Item::Older(_)) {
            self.load_older(cx);
        }
        let gallery = activity::gallery(self.session.transcript.items(), ix, &self.open_groups);
        let own = match &self.session.transcript.items()[ix] {
            Item::User { images, .. } | Item::Tool { images, .. } => images.as_slice(),
            _ => &[],
        };
        let shown = gallery.as_deref().unwrap_or(own).iter();
        let shown: Vec<_> = shown.take(MAX_THUMBNAILS).cloned().collect();
        self.prepare_pictures(shown, cx);
        if let Some(images) = gallery {
            return div()
                .px_5()
                .py_1()
                .child(self.thumbnails(ix, &images, cx))
                .into_any_element();
        }
        self.prepare_diff(ix, cx);
        let theme = cx.theme();
        let item = &self.session.transcript.items()[ix];
        let activity = matches!(item, Item::Thinking(_) | Item::Tool { .. });
        let row = if activity {
            div().w_full().px_3().text_color(theme.muted_foreground)
        } else {
            div().w_full().px_5().py_1()
        };
        let content = match item {
            Item::Older(_) => row
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Loading older messages…")
                .into_any_element(),
            Item::User { .. } => row
                .child(self.user_message(ix, keyboard, cx))
                .into_any_element(),
            Item::Assistant(text) => {
                let progress = self
                    .session
                    .transcript
                    .details(ix)
                    .is_some_and(|info| info.progress);
                let text = text.clone();
                let state = match self.markdown.get(&ix) {
                    Some(state) => state.clone(),
                    None => {
                        let shown = self
                            .reveals
                            .get(&ix)
                            .map(|reveal| reveal.shown().to_string());
                        self.markdown_state(ix, shown.as_ref().unwrap_or(&text), cx)
                    }
                };
                let copy_control = move |button: Clipboard| {
                    let hover = |style: StyleRefinement| style.visible();
                    div()
                        .when(!keyboard, |row| row.invisible().group_hover("reply", hover))
                        .child(button)
                };
                let view = cx.entity();
                let color = if progress {
                    cx.theme().muted_foreground
                } else {
                    cx.theme().foreground
                };
                let prose = theme::prose(cx.theme(), color);
                let done = !self.reveals.contains_key(&ix)
                    && !self.session.transcript.streaming().contains(&ix);
                let copy = Clipboard::new(("copy", ix))
                    .tooltip("Copy the reply")
                    .value(text);
                row.group("reply")
                    .when(progress, |row| {
                        row.py_1().text_sm().text_color(cx.theme().muted_foreground)
                    })
                    .when(!progress, |row| row.py_3().text_size(rems(1.)))
                    .relative()
                    // Leaves room for the button, so it never covers text.
                    .pr(rems(3.))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                            if event.modifiers.secondary(cx) {
                                this.open_named(ix, event, window, cx);
                            }
                        }),
                    )
                    .child(
                        TextView::new(&state)
                            .style(prose)
                            .selectable(true)
                            .on_link_click(move |link, _, window, cx| {
                                view.update(cx, |this, cx| this.open_link(link, window, cx));
                            })
                            .motion(if cx.reduce_motion() {
                                TextViewMotion::default()
                            } else {
                                TextViewMotion::default()
                                    .with_stream_fade(Duration::from_millis(280))
                                    .with_stream_fade_stagger(Duration::from_millis(10))
                                    .with_stream_fade_easing(Easing::EaseOut)
                            })
                            // Each update would color all of a block again, which takes
                            // longer than a frame for a hundred lines.
                            .when(!done, |view| view.code_block_highlighter(|_| Vec::new()))
                            .code_block_actions(move |code, _, _| {
                                let copy = Clipboard::new("copy-code").tooltip("Copy the code");
                                copy_control(copy.value(code.code()))
                            }),
                    )
                    .children(
                        done.then(|| div().absolute().top_1().right_4().child(copy_control(copy))),
                    )
                    .into_any_element()
            }
            Item::Thinking(text) => {
                let expanded = self.expanded.contains(&ix);
                let mut lines = text.lines().filter(|line| !line.trim().is_empty());
                // While the model thinks, its latest line says the most.
                let line = if self.session.transcript.streaming().contains(&ix) {
                    lines.next_back()
                } else {
                    lines.next()
                };
                let line = line.unwrap_or_default().to_string();
                row.py(px(3.))
                    .child(
                        step(
                            ("thinking-text", ix),
                            tools::THINKING,
                            "Thinking",
                            expanded,
                            cx,
                        )
                        .children((!expanded).then(|| div().min_w_0().truncate().child(line)))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)))
                        .test_support(),
                    )
                    .children(expanded.then(|| div().mt_1().pl_3().child(text.trim().to_string())))
                    .into_any_element()
            }
            Item::Tool {
                name,
                summary,
                output,
                patch,
                images,
                status,
            } => {
                let info = self.session.transcript.details(ix);
                let (mark, color) = match status {
                    ToolStatus::Running => ("Running", theme.info),
                    ToolStatus::Done => ("✓", theme.muted_foreground),
                    ToolStatus::Failed => ("Failed", theme.danger),
                };
                let (icon, name) = tools::look(name);
                let expanded = self.expanded.contains(&ix);
                let preview = self.diffs.get(&ix).filter(|_| expanded);
                let command = info.and_then(|info| info.command.as_deref());
                let full = info.and_then(|info| info.full_output.clone());
                let page = info.and_then(|info| info.page.clone()).map(|page| {
                    Button::new(("open-page", ix))
                        .outline()
                        .small()
                        .label("Open in browser")
                        .on_click(move |_, _, cx| cx.open_with_system(&page))
                });
                row.py(px(3.))
                    .child(
                        step(("tool", ix), icon, name, expanded, cx)
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .when(!expanded, |text| text.truncate())
                                    .child(summary.clone()),
                            )
                            .children(patch.as_ref().map(|patch| {
                                div()
                                    .flex_none()
                                    .child(format!("+{} −{}", patch.added, patch.removed))
                            }))
                            .children(info.and_then(|i| i.elapsed).map(|ms| {
                                div().flex_none().child(if ms < 1000 {
                                    format!("{ms}ms")
                                } else {
                                    format!("{:.1}s", ms as f64 / 1000.)
                                })
                            }))
                            .child(div().flex_none().text_color(color).child(mark))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)))
                            .test_support(),
                    )
                    .children(page.map(|page| h_flex().py_1().child(page)))
                    .children((!images.is_empty()).then(|| self.thumbnails(ix, images, cx)))
                    .children(
                        command
                            .filter(|_| expanded)
                            .map(|command| self.output_block(ix, "Command", command, None, cx)),
                    )
                    .children(
                        patch
                            .as_ref()
                            .filter(|_| expanded)
                            .map(|patch| self.output_bar(ix, "Patch", patch.text.clone(), cx)),
                    )
                    .children(preview.map(|preview| {
                        match preview {
                            Preview::Parsing(_) => div().mt_1().text_xs().child("Preparing diff…"),
                            Preview::Unavailable => div()
                                .text_xs()
                                .child("Preview unavailable. Open the patch to see the raw diff."),
                            Preview::Ready(diff, height) => div()
                                .mt_1()
                                .h(*height)
                                .rounded_md()
                                .overflow_hidden()
                                .border_1()
                                .border_color(theme.border)
                                .child(Diff::new(diff).header_visible(false).size_full().text_xs()),
                        }
                    }))
                    .children((expanded && !output.is_empty()).then(|| {
                        self.output_block(
                            ix,
                            if *status == ToolStatus::Failed {
                                "Error"
                            } else {
                                "Output"
                            },
                            output,
                            full,
                            cx,
                        )
                    }))
                    .children(
                        (expanded && output.is_empty() && patch.is_none() && images.is_empty())
                            .then(|| {
                                div()
                                    .py_1()
                                    .text_xs()
                                    .child(if *status == ToolStatus::Running {
                                        "Waiting for output…"
                                    } else {
                                        "No output returned."
                                    })
                            }),
                    )
                    .children(info.and_then(|i| i.exit).filter(|_| expanded).map(|code| {
                        div()
                            .text_xs()
                            .text_color(color)
                            .child(format!("Exit {code}"))
                    }))
                    .into_any_element()
            }
            Item::Compaction(compaction) => row
                .text_sm()
                .text_color(if compaction.lost {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(usage::compaction_line(compaction))
                .into_any_element(),
            Item::Stats(stats) => row
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(self.turn_stats(ix, stats, cx))
                .into_any_element(),
            Item::Notice { text, error } => row
                .text_sm()
                .text_color(if *error {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                // Always leaves room for the button, so the text never wraps anew.
                .when(*error, |row| row.relative().pr(rems(6.)))
                .child(text.clone())
                .when(
                    self.session.transcript.failed() == Some(ix) && !self.session.busy,
                    |row| {
                        let retry = Button::new("retry")
                            .small()
                            .outline()
                            .label("Retry")
                            .disabled(self.session.phase != Phase::Ready)
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx)));
                        row.child(div().absolute().top_1().right_5().child(retry))
                    },
                )
                .into_any_element(),
        };
        if activity {
            div().px_5().child(content).into_any_element()
        } else {
            content
        }
    }

    fn render_question(
        &self,
        ix: usize,
        question: &Question,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_2()
            .pb_2()
            .child(question.text.clone())
            .when(question.multiple, |pane| {
                pane.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child("Select all that apply"),
                )
            })
            .children(
                question
                    .options
                    .iter()
                    .enumerate()
                    .map(|(option, (label, description))| {
                        let button =
                            Button::new(("option", ix * 100 + option)).label(label.clone());
                        let button = if question.selected.contains(&option) {
                            button.primary()
                        } else {
                            button.outline()
                        };
                        h_flex()
                            .gap_3()
                            .child(button.on_click(
                                cx.listener(move |this, _, _, cx| this.choose(ix, option, cx)),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_color(muted)
                                    .child(description.clone()),
                            )
                    }),
            )
    }

    /// The lines that a call would write. They scroll in this many rems.
    fn render_change(&self, change: &Arc<str>, room: f32, cx: &Context<Self>) -> Div {
        let (theme, count) = (cx.theme(), change.lines().count());
        let lines = change.lines().take(MAX_CHANGE_LINES).map(|line| {
            let row = h_flex().items_start().min_h(rems(1.));
            let color = match line.as_bytes().first() {
                Some(b'+') => theme.success,
                Some(b'-') => theme.danger,
                _ => return row.child(line.to_string()),
            };
            let (sign, text) = line.split_at(1);
            row.bg(color.opacity(0.14))
                .child(div().flex_none().text_color(color).child(sign.to_string()))
                .child(div().min_w_0().flex_1().child(text.to_string()))
        });
        v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .bg(theme.muted)
            // Messages in the thread count from the start.
            .child(self.output_bar(usize::MAX, "Change", change.clone(), cx))
            .children((count > MAX_CHANGE_LINES).then(|| {
                div().text_xs().child(format!(
                    "Showing {MAX_CHANGE_LINES} of {count} lines. Open the change to see all of it."
                ))
            }))
            .child(
                v_flex()
                    .id("dialog-change")
                    .max_h(rems(room))
                    .overflow_y_scroll()
                    .text_sm()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines),
            )
    }

    fn render_dialog(
        &self,
        dialog: &Dialog,
        room: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let typed = dialog.typed.is_some() || !dialog.questions.is_empty();
        let approval = dialog.permission.is_some();
        let change = dialog.tool.as_ref().filter(|_| approval);
        let change = change.and_then(|call| self.session.transcript.proposed_change(call));
        let unknown = change.is_none() && dialog.permission.as_deref() == Some("edit");
        v_flex()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .id("dialog-text")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .text_sm()
                    .when(!dialog.title.is_empty(), |pane| {
                        pane.child(dialog.title.clone())
                    })
                    .when(!dialog.subject.is_empty(), |pane| {
                        pane.child(
                            div()
                                .my_2()
                                .p_2()
                                .rounded_md()
                                .bg(cx.theme().muted)
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(dialog.subject.clone()),
                        )
                    })
                    .children(
                        dialog
                            .questions
                            .iter()
                            .enumerate()
                            .map(|(ix, question)| self.render_question(ix, question, cx)),
                    ),
            )
            .children(change.map(|change| self.render_change(change, room, cx)))
            .children(unknown.then(|| {
                div()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .child("omo didn't say what would change in the file.")
            }))
            // Stays in view however long the code above is.
            .when(!dialog.details.is_empty(), |pane| {
                pane.child(
                    div()
                        .id("dialog-details")
                        .max_h(px(96.))
                        .overflow_y_scroll()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(dialog.details.clone()),
                )
            })
            .when(typed && !dialog.secret, |pane| {
                pane.child(Textarea::new(&self.answer_input))
            })
            .when(dialog.secret, |pane| {
                pane.child(Input::new(&self.secret_input))
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .when(typed, |row| {
                        row.child(Button::new("answer").primary().label("Answer").on_click(
                            cx.listener(|this, _, window, cx| {
                                let asked = this.session.dialogs.front();
                                if asked.is_some_and(|dialog| dialog.secret) {
                                    this.answer_secret(window, cx);
                                } else {
                                    this.answer_typed(cx);
                                }
                            }),
                        ))
                    })
                    .children(
                        dialog
                            .choices
                            .iter()
                            .enumerate()
                            .map(|(choice, (label, _))| {
                                let button = Button::new(("choice", choice)).label(label.clone());
                                let button = match &**label {
                                    "Allow once" if approval => button.primary(),
                                    "Deny" => button.outline(),
                                    _ if approval => button.ghost(),
                                    _ => button.outline(),
                                };
                                button.on_click(
                                    cx.listener(move |this, _, _, cx| this.answer(choice, cx)),
                                )
                            }),
                    ),
            )
            .children(approval.then(|| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{ALLOW_KEYS} allows once · {DENY_KEYS} denies"))
            }))
    }
}

/// The name of an approval mode, and what the agent may do in it.
fn approval(mode: Option<&str>) -> (SharedString, &'static str) {
    let (label, meaning) = match mode {
        Some("full-access") => (
            "Full access",
            "Runs commands and edits files without asking.",
        ),
        Some("workspace") => (
            "Workspace",
            "Edits and runs commands. Asks before it leaves the folder.",
        ),
        Some("accept-edits") => (
            "Accept edits",
            "Edits files without asking. Asks before it runs commands.",
        ),
        Some("read-only") => (
            "Read only",
            "Reads files without asking. Asks before edits and commands.",
        ),
        Some("ask") => ("Ask", "Asks before each action."),
        Some("auto") => (
            "Auto",
            "Edits project files without asking. Asks before most commands.",
        ),
        Some(other) => {
            return (
                other.to_string().into(),
                "A mode that Vellkite doesn't know.",
            );
        }
        None => (
            "Approval unknown",
            "The engine didn't name a valid approval mode. Check permissionPreset in omo's settings.",
        ),
    };
    (label.into(), meaning)
}

fn missing() -> Item {
    Item::Notice {
        text: "Older messages are missing from the thread's file.".into(),
        error: true,
    }
}

/// The line of something the agent did on the way to its reply. Selecting it shows more.
fn step(
    id: impl Into<ElementId>,
    icon: IconName,
    name: impl Into<SharedString>,
    expanded: bool,
    cx: &App,
) -> Stateful<Div> {
    let name = name.into();
    h_flex()
        .id(id)
        .map(|row| activity::disclosure(row, expanded, cx))
        .gap_2()
        .text_xs()
        .child(div().flex_none().child(if expanded { "▾" } else { "▸" }))
        .child(Icon::new(icon).size(rems(0.75)).flex_none())
        .child(div().flex_none().font_medium().child(name))
}

/// Fits a short diff. A long one scrolls inside its box.
fn diff_height(text: &str) -> Rems {
    let rows = text
        .lines()
        .skip_while(|line| !line.starts_with("@@"))
        .take(24)
        .count();
    rems(rows as f32 * 1.25 + 0.75)
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_answer(window, cx);
        let front = self.session.dialogs.front().map(|dialog| &dialog.id);
        if front != self.asked.as_ref().map(|(id, _)| id) {
            let now = cx.background_executor().now();
            self.asked = front.map(|id| (id.clone(), now));
        }
        if self.editing.is_none() && self.queue_input.focus_handle(cx).is_focused(window) {
            self.focus(window, cx);
        }
        self.prepare_pictures(self.attachments.clone(), cx);
        self.prepare_queue_pictures(cx);
        if std::mem::take(&mut self.session.repeats) {
            cx.defer_in(window, |this, window, cx| this.repeat_last(window, cx));
        }
        if !self.session.returned.is_empty() {
            cx.defer_in(window, |this, window, cx| this.take_back(window, cx));
        }
        let view = cx.entity();
        let can_send = self.can_send(cx);
        let send_label = match (&self.revising, self.session.busy) {
            (Some(_), _) => "Replace",
            (None, true) => "Steer",
            (None, false) => "Send",
        };
        let silent = self.session.silent.filter(|_| self.session.busy);
        // The Stop button says that the agent works.
        let status = match (self.session.compacting, silent) {
            (true, _) => Some("Compacting…".to_string()),
            (_, Some(since)) => Some(format!("No response since {}", since.format("%H:%M:%S"))),
            _ => None,
        };

        let paste = view.clone();
        let open = self.panel_open(window, cx);
        let layout = Layout::get(cx);
        let width = layout.width(window);
        let chat_width = width
            - layout.left(width)
            - if open && !self.peeking {
                layout.panel
            } else {
                0.
            };
        let compact = chat_width < 47.;
        let suggestions = self.suggestions(cx);
        let height = f32::from(window.viewport_size().height) / layout.rem();
        let fit = ComposerLayout::fit(chat_width, height, !suggestions.is_empty());
        if self.composer_layout != Some(fit) {
            self.composer_layout = Some(fit);
            self.input.update(cx, |input, cx| {
                input.set_auto_grow(1, fit.rows, cx);
            });
        }
        let placeholder: SharedString = match &self.proposal {
            Some(proposal) => format!("{proposal}  (Tab)").into(),
            None if fit.tight => "Message…".into(),
            None => "Message · $ skills · / commands".into(),
        };
        if self.placeholder != placeholder {
            self.placeholder = placeholder.clone();
            self.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx);
            });
        }
        // Without the list, the window buttons of macOS reach into the conversation.
        let mac_inset = cfg!(target_os = "macos") && !layout.list_open(width);
        let inset = if mac_inset {
            88. - layout.left(width) * layout.rem()
        } else {
            0.
        };

        let thread = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                let files = paths
                    .paths()
                    .iter()
                    .cloned()
                    .map(|path| Ok(Attachment::File(path)));
                this.queue_files(files, window, cx);
                this.focus(window, cx);
            }))
            .child(self.conversation_bar(
                chat_width,
                !open || self.peeking || mac_inset,
                inset,
                layout.focus,
                cx,
            ))
            .children(self.find_bar(cx))
            .children(
                (self.rows.is_empty() && self.session.phase == Phase::Ready).then(|| {
                    v_flex()
                        .px(layout.margin())
                        .pt_4()
                        .gap_1()
                        .child(div().font_semibold().child("Start a conversation"))
                        .child(
                            div().text_color(cx.theme().muted_foreground).child(
                                "Ask about this project, drop a file, or type / for commands.",
                            ),
                        )
                }),
            )
            .child(
                div()
                    .id("transcript")
                    .flex_1()
                    .min_h_0()
                    .test_support()
                    .child(self.render_transcript(cx)),
            )
            .child(
                v_flex()
                    .w_full()
                    .max_w(layout.reading_width())
                    .mx_auto()
                    .px(layout.margin())
                    .pt_1()
                    .pb_3()
                    .gap_2()
                    .when(fit.tight, |row| row.px_2().pb_1().gap_1())
                    .children(self.render_outage(cx))
                    .children(self.render_accounts(cx))
                    .children(self.render_limit_warning(cx))
                    .children(self.render_trust(cx))
                    .children(self.render_paused(cx))
                    .children(self.render_queue(cx))
                    .children(self.session.retry.clone().map(|text| {
                        let cancel = Button::new("cancel-retry")
                            .ghost()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.session
                                    .request(json!({"type": "abort_retry"}), Request::CancelRetry);
                                cx.notify();
                            }));
                        h_flex()
                            .id("retry-wait")
                            .gap_2()
                            .px_1()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(div().min_w_0().flex_1().child(text))
                            .child(cancel)
                            .test_support()
                    }))
                    .children(self.render_revising(cx))
                    .children(
                        self.session
                            .dialogs
                            .front()
                            .map(|dialog| self.render_dialog(dialog, (height * 0.25).max(4.), cx)),
                    )
                    .children(self.reading_file.is_some().then(|| {
                        let count = self.pending_files.len() + 1;
                        h_flex()
                            .gap_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Loading attachments… {count} left"))
                            .child(
                                Button::new("cancel-files")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pending_files.clear();
                                        this.reading_file = None;
                                        cx.notify();
                                    })),
                            )
                    }))
                    .children((!self.attachments.is_empty()).then(|| {
                        h_flex()
                            .id("attachment-strip")
                            .overflow_x_scroll()
                            .gap_2()
                            .children(self.attachments.iter().enumerate().map(|(ix, image)| {
                                h_flex()
                                    .flex_none()
                                    .gap_1()
                                    .child(
                                        div()
                                            .size(px(56.))
                                            .children(self.pictures.get(&image.id()).cloned()),
                                    )
                                    .child(
                                        Button::new(("remove", ix))
                                            .ghost()
                                            .label("Remove")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.attachments.remove(ix);
                                                cx.notify();
                                            })),
                                    )
                            }))
                    }))
                    .children(self.render_suggestions(suggestions, fit, cx))
                    .child(
                        div()
                            .bg(cx.theme().muted)
                            .border_1()
                            .border_color(if self.input.focus_handle(cx).is_focused(window) {
                                cx.theme().ring
                            } else {
                                cx.theme().input
                            })
                            .rounded_md()
                            .px_2()
                            .pb_1()
                            .child(
                                div()
                                    .px_1()
                                    .py_3()
                                    .when(compact, |row| row.py_1())
                                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                                        this.move_pick(true, cx)
                                    }))
                                    .capture_action(cx.listener(|this, _: &MoveUp, window, cx| {
                                        this.recall(window, cx);
                                        this.move_pick(false, cx);
                                    }))
                                    .capture_action(cx.listener(
                                        |this, _: &IndentInline, window, cx| {
                                            if this.pick(window, cx)
                                                || this.accept_proposal(window, cx)
                                            {
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                                        if !this.suggestions(cx).is_empty() {
                                            this.unpicked =
                                                Some(this.input.read(cx).value().to_string());
                                            cx.stop_propagation();
                                            cx.notify();
                                        } else if this.peeking || this.session.busy {
                                            cx.stop_propagation();
                                            this.escape(cx);
                                        }
                                    }))
                                    .child(
                                        Textarea::new(&self.input)
                                            .text_size(rems(1.))
                                            .appearance(false)
                                            .bordered(false)
                                            .disabled(self.session.phase == Phase::Stopped)
                                            .on_paste(move |item, window, cx| {
                                                let Some(files) = attachments::from_clipboard(item)
                                                else {
                                                    return false;
                                                };
                                                paste.update(cx, |this, cx| {
                                                    this.queue_files(files, window, cx)
                                                });
                                                true
                                            }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .border_t_1()
                                    .border_color(cx.theme().border)
                                    .pt_1()
                                    .flex_wrap()
                                    .gap_y_1()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .flex_wrap()
                                            .gap_x_2()
                                            .gap_y_1()
                                            .when(compact, |row| row.gap_x_1())
                                            .child(self.render_model(compact, cx))
                                            // A model that can't think only has "off".
                                            .children(
                                                (self.session.thinking_levels.len() > 1)
                                                    .then(|| self.render_thinking(compact, cx)),
                                            )
                                            .children(self.render_fast(cx))
                                            .when(self.session.phase == Phase::Ready, |row| {
                                                row.child(self.render_approval(cx))
                                            })
                                            // The open panel shows it.
                                            .children(
                                                (!open && !fit.tight)
                                                    .then(|| self.render_context(compact, cx)),
                                            )
                                            .children(status)
                                            .when(self.session.compacting, |row| {
                                                row.child(
                                                    Button::new("cancel-compaction")
                                                        .ghost()
                                                        .small()
                                                        .label("Cancel")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.cancel_compaction(cx)
                                                        })),
                                                )
                                            }),
                                    )
                                    .child(
                                        h_flex()
                                            .ml_auto()
                                            .flex_wrap()
                                            .gap_2()
                                            .when(compact, |row| row.gap_1())
                                            .children(
                                                (!open && fit.tight)
                                                    .then(|| self.render_context(true, cx)),
                                            )
                                            .child(self.render_prompts(compact, cx))
                                            .child(
                                                Button::new("attach")
                                                    .ghost()
                                                    .when(compact, |button| button.small())
                                                    .icon(IconName::Paperclip)
                                                    .tooltip("Attach files")
                                                    .accessibility_label("Attach files")
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.choose_files(window, cx)
                                                        },
                                                    )),
                                            )
                                            .children((self.session.busy && can_send).then(|| {
                                                Button::new("send-later")
                                                    .ghost()
                                                    .when(compact, |button| button.small())
                                                    .label("Later")
                                                    .tooltip(format!(
                                                        "Send when the agent is done ({LATER_KEYS})"
                                                    ))
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.submit(true, window, cx)
                                                    }))
                                            }))
                                            .children((!self.session.busy || can_send).then(|| {
                                                Button::new("send")
                                                    .primary()
                                                    .when(compact, |button| button.small())
                                                    .icon(IconName::ArrowUp)
                                                    .tooltip(if self.session.busy {
                                                        "Steer the running agent (Enter)"
                                                    } else {
                                                        "Send (Enter)"
                                                    })
                                                    .accessibility_label(send_label)
                                                    .when(
                                                        self.session.busy
                                                            && chat_width >= ROOMY_WIDTH,
                                                        |button| button.label("Steer"),
                                                    )
                                                    .disabled(!can_send)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.submit(false, window, cx)
                                                    }))
                                            }))
                                            // At the end, so that it stays in the corner whatever
                                            // comes before it.
                                            .when(self.session.busy, |row| {
                                                row.child(
                                                    Button::new("stop")
                                                        .danger()
                                                        .when(compact, |button| button.small())
                                                        .label("Stop")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.click_stop(cx)
                                                        })),
                                                )
                                            }),
                                    ),
                            ),
                    ),
            );

        h_flex()
            .size_full()
            .relative()
            .items_start()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(thread)
            .children(open.then(|| self.render_panel(cx)))
            .children(self.render_inspector(cx))
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{App, TestAppContext, base::Root, test::TestWindowExt as _};

    use super::*;

    #[test]
    fn short_windows_reserve_space_for_conversation() {
        let short = ComposerLayout::fit(16., 555. / 24., false);
        assert!(short.tight);
        assert_eq!(short.rows, 2);
        let picking = ComposerLayout::fit(16., 555. / 24., true);
        assert_eq!(picking.rows, 1);
        assert!(picking.suggestions < 3.);
        assert_eq!(ComposerLayout::fit(44., 100., false).rows, 10);
    }

    #[gpui_kit::test]
    fn queued_paths_keep_order_and_block_early_send(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let paths = ["Cargo.toml", "assets/logo.png", "README.md"].map(|name| root.join(name));
        cx.update_window(window.into(), |_, window, cx| {
            view.update(cx, |view, cx| {
                view.session.phase = Phase::Ready;
                view.input
                    .update(cx, |input, cx| input.set_value("draft", window, cx));
                for path in &paths {
                    view.queue_files([Ok(Attachment::File(path.clone()))], window, cx);
                }
                view.submit(false, window, cx);
                assert_eq!(view.input.read(cx).value(), "draft");
                assert!(view.reading_file.is_some());
            });
        })
        .unwrap();
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(view.reading_file.is_none());
            assert_eq!(view.attachments.len(), 1);
            let text = view.input.read(cx).value().to_string();
            assert!(text.contains("draft"));
            assert!(text.find("Cargo.toml").unwrap() < text.find("README.md").unwrap());
        });
    }

    #[gpui_kit::test]
    fn tab_accepts_a_proposal_only_in_an_empty_box(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let mut press_tab = |typed: &str| {
            cx.update_window(window.into(), |_, window, cx| {
                view.update(cx, |view, cx| {
                    view.session.phase = Phase::Ready;
                    view.proposal = Some("run the tests".into());
                    view.input
                        .update(cx, |input, cx| input.set_value(typed, window, cx));
                    view.focus(window, cx);
                    cx.notify();
                });
                window.render_frame(cx);
                assert_eq!(view.read(cx).placeholder, "run the tests  (Tab)");
                window.press("tab", cx);
                view.read(cx).input.read(cx).value().to_string()
            })
            .unwrap()
        };
        assert_eq!(press_tab(""), "run the tests");
        assert!(!press_tab("wait").contains("run the tests"));
        let (engine, _sent) = Engine::recording();
        view.update(cx, |view, cx| {
            assert!(view.proposal.is_some());
            view.session.engine = Some(engine);
            let start = json!({"type": "agent_start"});
            view.receive(vec![EngineEvent::Record(start)], cx);
            assert!(view.session.busy && view.proposal.is_none());
        });
    }

    #[gpui_kit::test]
    fn background_diff_follows_its_edit_after_prepend(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let _window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let patch = format!(
            "--- a/file.txt\n+++ b/file.txt\n@@ -0,0 +1,2000 @@\n{}",
            "+line\n".repeat(2000)
        );
        let before = Instant::now();
        assert_eq!(DiffFile::parse(&patch).unwrap().len(), 1);
        let direct = before.elapsed();
        view.update(cx, |view, cx| {
            let entries = [
                json!({"id":"a","parentId":"old","type":"message","message":{
                    "role":"assistant","content":[{"type":"toolCall","id":"edit","name":"edit","arguments":{}}]}}),
                json!({"id":"b","parentId":"a","type":"message","message":{
                    "role":"toolResult","toolCallId":"edit","details":{"patch":patch},"content":[]}}),
            ];
            view.show_history(&json!({"entries":entries}), cx);
            view.expanded.insert(1);
            let before = Instant::now();
            view.prepare_diff(1, cx);
            eprintln!("2000-line diff: direct parse {direct:?}, UI dispatch {:?}", before.elapsed());
            assert!(matches!(view.diffs.get(&1), Some(Preview::Parsing(_))));
            view.show_older("old", Ok(vec![Item::user("a"), Item::Assistant("b".into())]), cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(matches!(view.diffs.get(&2), Some(Preview::Ready(_, _))));
            assert!(!view.diffs.contains_key(&1));
        });
    }

    #[gpui_kit::test]
    fn shows_the_approval_mode_that_counts(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            let changed = json!({"type": "extension_event", "name": "permission_preset_changed"});
            view.receive(vec![EngineEvent::Record(changed)], cx);
        });
        let request: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
        assert_eq!(request["type"], "get_state");
        view.update(cx, |view, cx| {
            let state =
                json!({"permissionPreset": "full-access", "effectivePermissionPreset": "ask"});
            let state =
                json!({"type": "response", "id": request["id"], "success": true, "data": state});
            view.receive(vec![EngineEvent::Record(state)], cx);
            assert_eq!(view.session.approval.as_deref(), Some("ask"));
            view.session.show_approval(
                &json!({"permissionPreset": "x", "effectivePermissionPreset": null}),
            );
            assert_eq!(view.session.approval, None);
            view.session
                .show_approval(&json!({"permissionPreset": "full-access"}));
            assert_eq!(view.session.approval.as_deref(), Some("full-access"));
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("approval").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn hides_a_secret_and_drops_a_question_that_ended(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let ask = |record: Value, cx: &mut TestAppContext| {
            view.update(cx, |view, cx| {
                view.receive(vec![EngineEvent::Record(record)], cx);
            });
            cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        };
        view.update(cx, |view, _| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
        });
        let secret = json!({"type": "extension_ui_request", "id": "s", "method": "input",
            "secret": true, "title": "Key"});
        ask(secret, cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.input("hunter2", cx);
            assert_eq!(view.read(cx).answer_input.read(cx).value(), "");
            window.press("enter", cx);
        })
        .unwrap();
        let answer: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
        assert_eq!(
            (&answer["value"], &answer["secret"]),
            (&json!("hunter2"), &json!(true))
        );
        view.update(cx, |view, cx| {
            assert_eq!(view.secret_input.read(cx).value(), "");
            assert!(view.session.dialogs.is_empty());
        });

        let timed = json!({"type": "extension_ui_request", "id": "t", "method": "confirm",
            "title": "Sure?", "timeout": 1500});
        ask(timed, cx);
        view.update(cx, |view, _| assert_eq!(view.session.dialogs.len(), 1));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1500));
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(view.session.dialogs.is_empty());
            view.set_approval("read-only", cx);
        });
        let set: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
        assert_eq!(set["permissionPreset"], "read-only");
        view.update(cx, |view, cx| {
            let done = json!({"type": "response", "id": set["id"], "success": true, "data": {}});
            view.receive(vec![EngineEvent::Record(done)], cx);
            assert_eq!(view.session.approval.as_deref(), Some("read-only"));
        });
    }

    #[gpui_kit::test]
    fn trusts_a_project_when_asked_between_turns(cx: &mut TestAppContext) {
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
        let answer = |request: &Value, data: Value| {
            let answer =
                json!({"type": "response", "id": request["id"], "success": true, "data": data});
            vec![EngineEvent::Record(answer)]
        };
        view.update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            view.session.busy = true;
            view.session.request_trust(false);
            let data = json!({"cwd": "/p", "projectTrusted": false, "basis": "untrusted",
                "requiresTrust": true, "saved": null, "locked": false,
                "trustGatedPaths": ["/p/.agents/skills"],
                "choices": [{"choice": "trust", "label": "Trust"}]});
            view.receive(answer(&next(), data), cx);
        });
        let button = ("trust", 0_usize);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(button).is_none());
            view.update(cx, |view, cx| {
                view.session.busy = false;
                cx.notify();
            });
        })
        .unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(button, cx);
        })
        .unwrap();
        let set = next();
        assert_eq!(
            (&set["type"], &set["choice"], &set["expectedCwd"]),
            (&json!("set_project_trust"), &json!("trust"), &json!("/p"))
        );
        view.update(cx, |view, cx| {
            view.receive(answer(&set, json!({"projectTrusted": true})), cx);
            assert!(view.session.trust.is_none());
        });
        assert_eq!(next()["type"], "get_commands");
    }

    #[gpui_kit::test]
    fn keys_answer_only_an_approval_that_was_in_view(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            view.session.busy = true;
            for id in ["a", "b"] {
                let approval = json!({"type": "extension_ui_request", "id": id,
                    "method": "select", "options": ["Allow once", "Deny"],
                    "permissionRequest": {"permission": "edit"}});
                view.receive(vec![EngineEvent::Record(approval)], cx);
            }
        });
        let show = |cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        };
        let press = |choice: &str, cx: &mut TestAppContext| {
            view.update(cx, |view, cx| view.decide(choice, cx));
            let answer = sent.try_recv().ok()?;
            let answer: Value = serde_json::from_str(&answer).unwrap();
            Some((answer["id"].to_string(), answer["value"].to_string()))
        };
        let answered = |id: &str, value: &str| Some((format!("\"{id}\""), format!("\"{value}\"")));

        show(cx);
        assert_eq!(press("Allow once", cx), None);
        cx.executor().advance_clock(UNREAD);
        assert_eq!(press("Allow once", cx), answered("a", "Allow once"));
        // The key is still down when the next one appears.
        show(cx);
        for _ in 0..3 {
            cx.executor().advance_clock(UNREAD / 2);
            assert_eq!(press("Allow once", cx), None);
        }
        cx.executor().advance_clock(UNREAD);
        view.update(cx, |view, cx| view.escape(cx));
        assert!(sent.try_recv().is_err());
        assert_eq!(press("Deny", cx), answered("b", "Deny"));
        view.update(cx, |view, cx| view.escape(cx));
        assert!(sent.try_recv().unwrap().contains("abort"));
    }

    #[gpui_kit::test]
    fn a_paused_thread_offers_to_resume_once_its_turn_ended(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let offers = |busy: bool, cx: &mut TestAppContext| {
            view.update(cx, |view, cx| {
                view.session.busy = busy;
                cx.notify();
            });
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.try_find("resume").is_some()
            })
            .unwrap()
        };
        assert!(!offers(false, cx));
        view.update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            let paused = json!({"type": "session_paused", "noticeCount": 0});
            view.receive(vec![EngineEvent::Record(paused)], cx);
        });
        assert!(!offers(true, cx));
        assert!(offers(false, cx));
        cx.update_window(window.into(), |_, window, cx| window.click("resume", cx))
            .unwrap();
        let resume: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
        assert_eq!(resume["type"], "resume_session");
        view.update(cx, |view, cx| {
            let refused = json!({"type": "response", "id": resume["id"], "success": true,
                "data": {"resumed": false, "reason": "resume_through_parent"}});
            view.receive(vec![EngineEvent::Record(refused)], cx);
            let Some(Item::Notice { text, .. }) = view.session.transcript.items().last() else {
                panic!("no notice");
            };
            assert_eq!(text, "Could not resume: resume through parent");
        });
    }

    #[gpui_kit::test]
    fn follows_a_thread_in_omos_engine_until_its_work_ends(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording_for_omo();
        let mut view = None;
        let _window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let finished = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = finished.clone();
        let _events = cx.update(|cx| {
            cx.subscribe(&view, move |_, event, _| {
                if matches!(event, ThreadEvent::Finished(_)) {
                    seen.set(true);
                }
            })
        });
        view.update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            view.session.busy = true;
            view.release(cx);
            assert!(view.session.engine.is_some());
            let settled = json!({"type": "agent_settled"});
            view.receive(vec![EngineEvent::Record(settled)], cx);
        });
        cx.run_until_parked();
        assert!(finished.get());
        cx.executor().advance_clock(RELEASE_INTERVAL);
        cx.run_until_parked();
        view.update(cx, |view, _| assert!(view.session.engine.is_none()));
        assert!(
            sent.try_iter()
                .all(|record| !record.contains("unload_session"))
        );
    }

    #[gpui_kit::test]
    fn gives_up_on_an_engine_that_sends_no_history(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, _sent) = Engine::recording();
        let mut view = None;
        let _window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, cx| view.opened(engine, true, cx));
        cx.run_until_parked();
        view.update(cx, |view, _| assert!(view.session.phase == Phase::Opening));
        cx.executor().advance_clock(HISTORY_TIMEOUT);
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(view.session.phase == Phase::Stopped && view.session.engine.is_none());
        });
    }

    #[gpui_kit::test]
    fn unconfirmed_messages_survive_a_reconnect(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let mut view = None;
        let _window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let user = |id: &str, text: &str, at: i64| {
            json!({"id": id, "type": "message", "message": {"role": "user", "timestamp": at,
                "content": [{"type": "text", "text": text}]}})
        };
        let warning = Item::Notice {
            text: UNCONFIRMED.into(),
            error: true,
        };
        view.unwrap().update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            view.send("accepted".into(), Vec::new(), cx);
            let request: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
            let accepted = json!({"type": "response", "id": request["id"], "success": true});
            view.receive(vec![EngineEvent::Record(accepted)], cx);
            view.send("important".into(), Vec::new(), cx);
            view.receive(vec![EngineEvent::Disconnected("gone".into())], cx);
            assert_eq!(view.session.transcript.items().last(), Some(&warning));

            // The engine never got it.
            let first = user("a", "accepted", 1);
            view.show_history(&json!({"entries": [first]}), cx);
            let expected = [Item::user("accepted"), Item::user("important"), warning];
            assert_eq!(view.session.transcript.items(), expected);
            assert_eq!(view.rows.len(), 3);

            // The engine got it after all.
            let mut second = user("b", "important", i64::MAX);
            second["parentId"] = json!("a");
            view.show_history(&json!({"entries": [first, second]}), cx);
            assert_eq!(view.session.transcript.items(), &expected[..2]);
            assert!(view.session.uncertain.is_empty());
        });
    }

    #[gpui_kit::test]
    fn sends_a_lost_message_again_only_if_the_engine_lacks_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut view = None;
        let _window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let source = |id: &str| EngineConfig {
            program: "omo".into(),
            cwd: PathBuf::new(),
            source: Source::Session {
                file: PathBuf::new(),
                id: id.into(),
            },
            permission: None,
        };
        let lose = |view: &mut ThreadView, cx: &mut Context<ThreadView>| {
            view.receive(vec![EngineEvent::Disconnected("gone".into())], cx);
        };
        // Reconnects to a thread, and returns what it was asked about the message.
        let reconnect = |view: &mut ThreadView, thread: &str, cx: &mut Context<ThreadView>| {
            let (engine, sent) = Engine::recording();
            view.session.engine = Some(engine);
            view.session.config = Some(source(thread));
            view.show_history(&json!({"entries": []}), cx);
            let asked: Vec<Value> = sent
                .try_iter()
                .map(|record| serde_json::from_str(&record).unwrap())
                .collect();
            (asked, sent)
        };
        let answer = |view: &mut ThreadView, asked: &Value, data: Value, cx: &mut Context<_>| {
            let record =
                json!({"type": "response", "id": asked["id"], "success": true, "data": data});
            view.receive(vec![EngineEvent::Record(record)], cx);
        };
        view.unwrap().update(cx, |view, cx| {
            let (engine, sent) = Engine::recording();
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            view.session.session_id = Some("t".into());
            view.send("hi".into(), Vec::new(), cx);
            let first: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
            lose(view, cx);

            // The connection ends again before the engine says whether it has the message.
            let (asked, _) = reconnect(view, "t", cx);
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0]["type"], "get_effect_status");
            assert_eq!(asked[0]["effectId"], first["clientMessageId"]);
            assert!(view.has_draft(cx));
            lose(view, cx);

            let (asked, sent) = reconnect(view, "t", cx);
            answer(view, &asked[0], json!({"found": false}), cx);
            let again: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
            assert_eq!(again["message"], "hi");
            assert_eq!(again["clientMessageId"], first["clientMessageId"]);
            lose(view, cx);

            let (asked, sent) = reconnect(view, "t", cx);
            answer(
                view,
                &asked[0],
                json!({"found": true, "effect": {"state": "done"}}),
                cx,
            );
            assert!(sent.try_recv().is_err() && !view.has_draft(cx));
            let shown = view.session.transcript.items().iter();
            assert_eq!(shown.filter(|item| **item == Item::user("hi")).count(), 1);

            // Another thread can't tell, so you decide.
            view.send("bye".into(), Vec::new(), cx);
            lose(view, cx);
            let (asked, _) = reconnect(view, "other", cx);
            assert!(asked.is_empty() && view.session.uncertain.len() == 1);
            assert!(matches!(view.session.transcript.items().last(),
                Some(Item::Notice { text, .. }) if text == UNCERTAIN));
        });
    }

    #[gpui_kit::test]
    fn changes_and_removes_queued_messages(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let next = || serde_json::from_str::<Value>(&sent.try_recv().unwrap()).unwrap();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        let receive = |record: Value, cx: &mut TestAppContext| {
            view.update(cx, |view, cx| {
                view.receive(vec![EngineEvent::Record(record)], cx);
            });
        };
        let act = |act: &dyn Fn(&mut Window, &mut App), cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                act(window, cx);
            })
            .unwrap();
        };
        let queue = |texts: &[(&str, &str, u64)]| {
            let ordered = texts.iter().map(|(id, text, revision)| {
                json!({"queuedId": id, "clientMessageId": id, "text": text, "revision": revision})
            });
            json!({"type": "queue_update", "ordered": ordered.collect::<Vec<_>>()})
        };
        let items = |cx: &mut TestAppContext| {
            view.update(cx, |view, _| view.session.transcript.items().len())
        };
        view.update(cx, |view, cx| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
            view.session.busy = true;
            view.send("first".into(), Vec::new(), cx);
        });
        let id = next()["clientMessageId"].as_str().unwrap().to_string();

        // It joins the conversation once the agent has it.
        assert_eq!(items(cx), 0);
        receive(queue(&[(&id, "first", 1), ("b", "second", 1)]), cx);
        act(&|window, cx| window.click(("edit-queued", 0_usize), cx), cx);
        act(&|window, cx| window.input(" more", cx), cx);
        act(&|window, cx| window.press("enter", cx), cx);
        let edit = next();
        assert_eq!(edit["type"], "edit_queued_message");
        assert_eq!(
            (&edit["queuedId"], &edit["text"]),
            (&json!(id), &json!("first more"))
        );
        assert_eq!(edit["expectedRevision"], 1);

        // Escape ends the change and not the turn.
        act(&|window, cx| window.click(("edit-queued", 1_usize), cx), cx);
        view.update(cx, |view, cx| {
            view.escape(cx);
            assert!(view.editing.is_none());
        });
        assert!(sent.try_recv().is_err());
        act(
            &|window, cx| window.click(("remove-queued", 1_usize), cx),
            cx,
        );
        let remove = next();
        assert_eq!(
            (&remove["type"], &remove["queuedId"]),
            (&json!("dequeue_message"), &json!("b"))
        );

        // The agent gets the message while you change it again.
        receive(queue(&[(&id, "first more", 2)]), cx);
        act(&|window, cx| window.click(("edit-queued", 0_usize), cx), cx);
        act(&|window, cx| window.input("!", cx), cx);
        receive(queue(&[]), cx);
        let echo = json!({"type": "message_start", "message": {"role": "user",
            "clientMessageId": id, "content": [{"type": "text", "text": "first more"}]}});
        receive(echo, cx);
        view.update(cx, |view, _| {
            assert!(view.editing.is_none());
            let [Item::Notice { text, .. }, message] = view.session.transcript.items() else {
                panic!("the change or the message is missing");
            };
            assert!(text.ends_with("first more!"));
            assert_eq!(*message, Item::user("first more"));
        });
        act(&|window, cx| window.input("next", cx), cx);
        view.update(cx, |view, cx| {
            assert_eq!(view.input.read(cx).value(), "next")
        });

        // A refused message stays visible.
        view.update(cx, |view, cx| view.send("late".into(), Vec::new(), cx));
        let late = next();
        receive(
            json!({"type": "response", "id": late["id"], "success": false, "error": "no"}),
            cx,
        );
        view.update(cx, |view, _| {
            let shown = view.session.transcript.items();
            assert!(shown.contains(&Item::user("late")));
        });
    }

    /// Moves the cursor to the end of the text.
    const END: &str = if cfg!(target_os = "macos") {
        "cmd-down"
    } else {
        "ctrl-end"
    };

    #[gpui_kit::test]
    fn sends_stops_and_answers_through_the_ui(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (engine, sent) = Engine::recording();
        let next = || serde_json::from_str::<Value>(&sent.try_recv().unwrap()).unwrap();
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let view = view.unwrap();
        view.update(cx, |view, cx| view.opened(engine, false, cx));
        assert_eq!(next()["type"], "get_state");
        for kind in [
            "get_available_models",
            "get_available_thinking_levels",
            "get_session_stats",
            "get_subscription_limits",
            "get_commands",
            "get_project_trust",
            "get_provider_accounts",
            "get_provider_accounts",
            "get_loaded_surfaces",
        ] {
            assert_eq!(next()["type"], kind);
        }

        // Events are delivered when an update ends, so each action is its own update.
        let mut act = |action: &dyn Fn(&mut Window, &mut App)| {
            let result = cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
            });
            result.unwrap();
        };
        let receive = |value: Value, cx: &mut App| {
            view.update(cx, |view, cx| {
                view.receive(vec![EngineEvent::Record(value)], cx)
            });
        };

        act(&|window, cx| {
            assert_eq!(window.find("send").disabled(), Some(true));
            window.input("hello", cx);
        });
        act(&|window, cx| {
            assert_eq!(window.find("send").disabled(), None);
            assert!(view.read(cx).can_send(cx));
            assert_eq!(window.find("send").label(), Some("Send"));
        });
        assert_eq!(next()["type"], "record_user_activity");
        act(&|window, cx| window.press("enter", cx));
        let prompt = next();
        assert_eq!(prompt["type"], "prompt");
        assert_eq!(prompt["message"], "hello");
        assert_eq!(prompt.get("streamingBehavior"), None);
        act(&|window, cx| {
            assert_eq!(view.read(cx).input.read(cx).value(), "");
            assert_eq!(
                view.read(cx).session.transcript.items(),
                [Item::user("hello")]
            );
            assert!(window.try_find("stop").is_none());
            receive(json!({"type": "agent_start"}), cx);
        });

        act(&|window, cx| {
            assert!(window.try_find("send").is_none());
            window.input("wait", cx);
        });
        act(&|window, _| assert_eq!(window.find("send").label(), Some("Steer")));
        act(&|window, cx| window.click("send", cx));
        assert_eq!(next()["streamingBehavior"], "steer");
        act(&|window, cx| window.input("after that", cx));
        act(&|window, cx| window.click("send-later", cx));
        assert_eq!(next()["streamingBehavior"], "followUp");
        // The second click of a double-click on Send lands on Stop.
        act(&|window, cx| window.click("stop", cx));
        assert!(sent.try_recv().is_err());
        act(&|_, cx| view.update(cx, |view, _| view.sent = None));
        act(&|window, cx| window.click("stop", cx));
        let stop = next();
        assert_eq!(
            (&stop["type"], &stop["intent"]),
            (&json!("abort"), &json!("stop"))
        );

        act(&|_, cx| {
            let dialog = json!({"type": "extension_ui_request", "id": "d", "method": "select",
                "title": "Run it?", "options": ["Allow once", "Deny"]});
            receive(dialog, cx);
        });
        act(&|window, cx| window.click(("choice", 1_usize), cx));
        let answer = json!({"type": "extension_ui_response", "id": "d", "value": "Deny"});
        assert_eq!(next(), answer);
        act(&|window, _| assert!(window.try_find(("choice", 1_usize)).is_none()));

        act(&|_, cx| {
            let dialog = json!({"type": "extension_ui_request", "id": "e", "method": "editor",
                "title": "Why?", "prefill": "Because"});
            receive(dialog, cx);
        });
        act(&|window, cx| window.press(END, cx));
        act(&|window, cx| window.input(" not", cx));
        act(&|window, cx| window.click("answer", cx));
        let answer = json!({"type": "extension_ui_response", "id": "e", "value": "Because not"});
        assert_eq!(next(), answer);

        act(&|_, cx| {
            view.update(cx, |view, cx| {
                let model = Model {
                    provider: "p".into(),
                    id: "m".into(),
                    name: "M".into(),
                };
                view.set_model(&model, cx);
            })
        });
        assert_eq!(next()["scope"], "session");
        act(&|_, cx| view.update(cx, |view, cx| view.set_thinking("high", cx)));
        let thinking = next();
        assert_eq!(
            (&thinking["level"], &thinking["scope"]),
            (&json!("high"), &json!("turn"))
        );
        act(&|_, cx| {
            receive(
                json!({"type": "response", "id": thinking["id"], "success": true}),
                cx,
            );
            assert_eq!(view.read(cx).session.thinking, "high");
        });

        act(&|window, cx| {
            view.update(cx, |view, cx| {
                let png = Image::from_bytes(gpui_kit::ImageFormat::Png, b"\x89PNG".to_vec());
                view.attach(
                    vec![
                        Ok(Attachment::Image(Arc::new(png))),
                        Ok(Attachment::File("/a/my plan.docx".into())),
                        Err(anyhow::anyhow!("not an image")),
                    ],
                    window,
                    cx,
                );
            })
        });
        act(&|window, cx| window.click("send", cx));
        let prompt = next();
        assert_eq!(prompt["message"], "\"/a/my plan.docx\"");
        let image = json!({"type": "image", "data": "iVBORw==", "mimeType": "image/png"});
        assert_eq!(prompt["images"], json!([image]));
        act(&|_, cx| assert!(view.read(cx).attachments.is_empty()));

        act(&|_, cx| {
            let question = json!({"type": "extension_ui_request", "id": "q", "requestId": "r",
                "method": "question", "questions": [
                    {"id": "q1", "question": "Which?", "multiSelect": true,
                        "options": [{"label": "A", "description": "First"}, {"label": "B"}]},
                    {"id": "q2", "question": "When?", "options": [{"label": "Now"}]}]});
            receive(question.clone(), cx);
            receive(question, cx);
            receive(json!({"type": "agent_settled"}), cx);
        });
        for _ in accounts::PROVIDERS {
            assert_eq!(next()["type"], "get_provider_accounts");
        }
        act(&|_, cx| assert_eq!(view.read(cx).session.dialogs.len(), 1));
        act(&|window, cx| window.click(("option", 0_usize), cx));
        act(&|window, cx| window.click(("option", 1_usize), cx));
        act(&|window, cx| window.click(("option", 100_usize), cx));
        act(&|window, cx| window.click("answer", cx));
        let answers = json!({"q1": {"selected": ["A", "B"]}, "q2": {"selected": ["Now"]}});
        let answer = json!({"type": "extension_ui_response", "id": "q", "answers": answers});
        assert_eq!(next(), answer);

        act(&|_, cx| {
            let question = json!({"type": "extension_ui_request", "id": "q", "requestId": "r",
                "method": "question", "questions": [{"id": "q1", "question": "Which?"}]});
            receive(question, cx);
            receive(json!({"type": "question_resolved", "requestId": "r"}), cx);
            assert!(view.read(cx).session.dialogs.is_empty());
        });

        act(&|_, cx| {
            let tasks = json!([{"task_id": "st_1", "status": "running", "task_summary": "Look"}]);
            receive(
                json!({"type": "extension_event", "name": "omo.task.updated",
                "data": {"tasks": tasks}}),
                cx,
            );
        });
        act(&|window, cx| window.click(("stop-subagent", 0_usize), cx));
        let stop = next();
        assert_eq!(
            (&stop["name"], &stop["data"]["task_id"]),
            (&json!("omo.task.cancel"), &json!("st_1"))
        );
        act(&|_, cx| {
            assert!(view.read(cx).session.stopping.contains("st_1"));
            let gone = json!({"type": "response", "id": stop["id"], "success": true,
                "data": {"kind": "not_found", "reason": "Task not found."}});
            receive(gone, cx);
            assert!(view.read(cx).session.stopping.is_empty());
        });
        act(&|window, cx| window.click(("subagent-output", 0_usize), cx));
        let read = next();
        assert_eq!(read["name"], "omo.task.output");
        act(&|_, cx| {
            let output = json!({"type": "response", "id": read["id"], "success": true,
                "data": {"kind": "transcript", "transcript": "assistant: Hi"}});
            receive(output, cx);
        });
        cx.run_until_parked();
        let mut act = |action: &dyn Fn(&mut Window, &mut App)| {
            let result = cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
            });
            result.unwrap();
        };
        act(&|window, cx| {
            assert!(view.read(cx).inspector.is_some());
            window.click("refresh-output", cx);
        });
        assert_eq!(next()["name"], "omo.task.output");
        act(&|window, cx| window.press("escape", cx));
        act(&|_, cx| assert!(view.read(cx).inspector.is_none()));

        act(&|_, cx| {
            let item = |id: &str| json!({"id": id, "label": id});
            let lifecycle = json!({"waitingOn": {"background": [
                {"source": "senpi-codemode", "items": [item("cell")]},
                {"source": "terminal-background-sessions", "items": [item("bash_1")]}]}});
            receive(
                json!({"type": "session_lifecycle", "lifecycle": lifecycle}),
                cx,
            );
            view.update(cx, |view, _| {
                view.session.busy = false;
                assert_eq!(view.session.status(), Some("Waiting"));
            });
        });
        act(&|window, cx| window.click(("stop-job", 0_usize), cx));
        assert_eq!(next()["cellId"], "cell");
        act(&|window, cx| window.click("stop-jobs", cx));
        assert_eq!(next()["background"], "stop");
        act(&|window, cx| window.click(("job-output", 0_usize), cx));
        assert_eq!(next()["type"], "eval_cells.peek");
        act(&|window, cx| window.click(("stop-job", 1_usize), cx));
        let asked = next();
        assert_eq!(asked["type"], "prompt");
        assert!(asked["message"].as_str().unwrap().contains("bash_1"));
        act(&|_, cx| receive(json!({"type": "session_lifecycle", "lifecycle": {}}), cx));

        act(&|_, cx| {
            view.update(cx, |view, _| {
                let accounts = json!([{"name": "a", "blocked": true}]);
                view.session.problems = accounts::problems(accounts::PROVIDERS[0], &accounts);
                view.session.provider = accounts::PROVIDERS[0].into();
            });
        });
        act(&|window, cx| window.click(("unblock", 0_usize), cx));
        let unblock = next();
        assert_eq!(
            (&unblock["type"], &unblock["name"]),
            (&json!("account_reset"), &json!("a"))
        );
        act(&|window, cx| window.click(("sign-in-again", 0_usize), cx));
        assert_eq!(next()["type"], "login_start");
        act(&|_, cx| {
            receive(
                json!({"type": "extension_ui_request", "id": "s", "method": "input",
                "title": "Paste the code", "raisedBy": "socket-1"}),
                cx,
            );
            receive(json!({"type": "agent_settled"}), cx);
            assert_eq!(view.read(cx).session.dialogs.len(), 1);
            receive(
                json!({"type": "auth_login_end", "provider": accounts::PROVIDERS[0], "success": true}),
                cx,
            );
            assert!(view.read(cx).session.dialogs.is_empty());
        });
        for kind in [
            "get_provider_accounts",
            "get_provider_accounts",
            "get_available_models",
            "get_subscription_limits",
        ] {
            assert_eq!(next()["type"], kind);
        }

        act(&|_, cx| {
            let commands = json!([{"name": "skill:git"}, {"name": "skill:github"}]);
            receive(
                json!({"type": "commands_changed", "commands": commands}),
                cx,
            );
        });
        act(&|window, cx| {
            view.read(cx)
                .input
                .clone()
                .update(cx, |input, cx| input.focus(window, cx))
        });
        act(&|window, cx| window.input("use $gi", cx));
        act(&|window, cx| window.press("down", cx));
        act(&|window, cx| window.press("enter", cx));
        act(&|_, cx| assert_eq!(view.read(cx).input.read(cx).value(), "use $github "));
        act(&|window, cx| window.press("enter", cx));
        assert_eq!(next()["message"], "use $github");

        let focus = |window: &mut Window, cx: &mut App| {
            view.update(cx, |view, cx| view.focus(window, cx));
        };
        act(&|window, cx| {
            let input = view.read(cx).input.clone();
            input.update(cx, |input, cx| input.set_value("", window, cx));
        });
        act(&focus);
        act(&|window, cx| window.press("up", cx));
        act(&|_, cx| {
            let input = view.read(cx).input.clone();
            assert_eq!(input.read(cx).value(), "use $github");
        });
        act(&|window, cx| {
            let input = view.read(cx).input.clone();
            input.update(cx, |input, cx| input.set_value("Check it.", window, cx));
        });
        act(&|window, cx| window.press(END, cx));
        act(&|window, cx| {
            view.update(cx, |view, cx| view.insert_prompt("Be honest", window, cx));
            let input = view.read(cx).input.clone();
            assert_eq!(input.read(cx).value(), "Check it. Be honest");
            input.update(cx, |input, cx| input.set_value("", window, cx));
        });

        act(&|_, cx| receive(json!({"type": "agent_start"}), cx));
        act(&|window, cx| window.press("escape", cx));
        assert_eq!(next()["type"], "abort");
        act(&|window, cx| window.input("/compact the API", cx));
        act(&|window, cx| window.press("enter", cx));
        assert!(sent.try_recv().is_err());
        act(&|_, cx| {
            receive(
                json!({"type": "message_end", "message": {"role": "assistant", "content": [],
                    "stopReason": "error", "errorMessage": "No network"}}),
                cx,
            );
        });
        act(&|window, cx| {
            assert!(window.try_find("retry").is_none());
            receive(json!({"type": "agent_settled"}), cx);
        });
        act(&|window, cx| window.click("retry", cx));
        // The client also asks whether an account made the reply fail.
        let asked =
            std::iter::repeat_with(&next).find(|sent| sent["type"] != "get_provider_accounts");
        assert_eq!(asked.unwrap()["type"], "continue_from_leaf");
        act(&focus);
        act(&|window, cx| window.press("enter", cx));
        let compact = next();
        assert_eq!(compact["customInstructions"], "the API");
        act(&|_, cx| {
            assert!(view.read(cx).session.compacting);
            let refused = json!({"type": "response", "id": compact["id"], "success": false,
                "error": "Nothing to compact"});
            receive(refused, cx);
            assert!(!view.read(cx).session.compacting);
        });

        act(&|_, cx| {
            view.update(cx, |view, _| {
                view.session.models = ["a", "b"]
                    .map(|id| Model {
                        provider: "p".into(),
                        id: id.into(),
                        name: id.into(),
                    })
                    .into();
            });
        });
        act(&|window, cx| window.input("/model", cx));
        act(&|window, cx| window.press("enter", cx));
        act(&|window, cx| {
            assert!(window.try_find(("model-choice", 0_usize)).is_some());
            window.press("down", cx)
        });
        act(&|window, cx| {
            assert!(window.try_find(("model-choice", 0_usize)).is_some());
            window.press("enter", cx)
        });
        assert_eq!(next()["modelId"], "a");
        act(&|window, cx| window.input("/model", cx));
        act(&|window, cx| window.press("enter", cx));
        act(&|window, cx| window.press("escape", cx));
        act(&|window, cx| window.input("x", cx));
        act(&|window, cx| {
            let input = view.read(cx).input.clone();
            assert_eq!(input.read(cx).value(), "x");
            input.update(cx, |input, cx| input.set_value("", window, cx));
        });

        act(&|window, cx| {
            assert!(window.try_find("compact").is_none());
            window.click("toggle-compaction", cx);
        });
        act(&|window, cx| {
            let input = view.read(cx).compact_input.clone();
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        act(&|window, cx| window.input("the plan", cx));
        act(&|window, cx| window.click("compact", cx));
        assert_eq!(next()["customInstructions"], "the plan");
        cx.simulate_window_resize(window.into(), gpui_kit::size(px(800.), px(600.)));
        let mut act = |action: &dyn Fn(&mut Window, &mut App)| {
            let result = cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
            });
            result.unwrap();
        };
        act(&|window, cx| {
            assert!(window.try_find("compact").is_none());
            window.click("context", cx);
        });
        act(&|window, cx| {
            assert!(window.try_find("compact").is_some());
            view.update(cx, |view, cx| view.escape(cx));
        });
        act(&|window, _| assert!(window.try_find("compact").is_none()));

        act(&|_, cx| view.update(cx, |view, cx| view.release(cx)));
        let unload = next();
        assert_eq!(unload["type"], "unload_session");
        act(&|_, cx| {
            receive(json!({"type": "agent_start"}), cx);
            receive(
                json!({"type": "response", "id": unload["id"], "success": false}),
                cx,
            );
            assert_eq!(view.read(cx).status(), Some("Working"));
            receive(json!({"type": "agent_settled"}), cx);
        });
        for _ in accounts::PROVIDERS {
            assert_eq!(next()["type"], "get_provider_accounts");
        }
        cx.executor().advance_clock(RELEASE_INTERVAL);
        cx.run_until_parked();
        assert_eq!(next()["type"], "unload_session");
    }
}

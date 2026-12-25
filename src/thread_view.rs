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
    ExternalPaths, Focusable as _, Image, InteractiveElement as _, IntoElement, ParentElement as _,
    PathPromptOptions, Pixels, Rems, Render, Role, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, Subscription, Task, Window,
    assets::IconName,
    base::{StyledExt as _, TestSupportExt as _},
    component::{
        ActiveTheme as _, Disableable as _, Icon, Sizable as _,
        button::{Button, ButtonVariants as _},
        clipboard::Clipboard,
        diff::{Diff, DiffFile, DiffState},
        h_flex,
        input::{Escape, IndentInline, InputEvent, MoveDown, MoveUp, Textarea, TextareaState},
        menu::{DropdownMenu as _, PopupMenuItem},
        message_scroller::{MessageScroller, MessageScrollerState},
        switch::Switch,
        text::{TextView, TextViewState},
        tooltip::Tooltip,
        v_flex,
    },
    div, img,
    prelude::FluentBuilder as _,
    px, relative, rems,
};
use serde_json::{Value, json};

use crate::{
    accounts::{self, Problem},
    attachments::{self, Attachment},
    background::{self, Job, Kind},
    engine::{Engine, EngineConfig, EngineEvent, Source},
    folder::{self, Git},
    goal::{self, Goal},
    menu::Menu,
    picker::{self, Entry},
    picture::{self, Picture},
    prompts,
    reveal::Reveal,
    subagents::{self, Subagent},
    threads, tools,
    transcript::{Changed, Item, Sent, Task as Todo, TaskStatus, ToolStatus, Transcript},
    usage::{self, Level, Usage},
};

mod activity;
mod find;
mod inspector;
mod models;
mod panel;
mod turns;

pub use panel::window_bar;

/// The most width that the messages and the message box take. They fill all but very
/// wide windows, where lines would get too long to read.
const READING_WIDTH: Pixels = px(1600.);

/// Often enough to look continuous, because each bit also fades in.
const REVEAL_INTERVAL: Duration = Duration::from_millis(30);

const UNCERTAIN: &str = "The engine didn't confirm the last message. Check whether the agent got it before you send it again.";

/// How many images a message or step shows before you open them.
const MAX_THUMBNAILS: usize = 4;

/// How long the engine may take to send the history of a thread.
const HISTORY_TIMEOUT: Duration = Duration::from_secs(30);

/// How often a thread that was left is checked for remaining work.
const RELEASE_INTERVAL: Duration = Duration::from_secs(5);

/// What a pending command asked for, so its response can be handled.
enum Request {
    State,
    /// The state again, but only for the approval mode.
    Approval,
    History,
    Models,
    SetModel,
    ThinkingLevels,
    SetThinking(String),
    Prompt(Sent),
    Abort,
    Stats,
    Limits,
    Compact,
    Retry,
    /// A command of the engine, like `/goal pause`.
    Command,
    AutoCompaction(bool),
    /// The accounts of this provider.
    Accounts(String),
    Unblock(Problem),
    SignIn,
    CancelSignIn,
    StopJob,
    Commands,
    Unload,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// The engine or its history is not here yet. Typing works, sending does not.
    Opening,
    Ready,
    Stopped,
}

/// What the engine asks next after `/task-kill`.
#[derive(Clone, Copy, PartialEq)]
enum StopStep {
    Select,
    Confirm,
    Answered,
}

#[derive(Clone)]
struct Model {
    provider: String,
    id: String,
    name: SharedString,
}

struct Question {
    id: String,
    text: SharedString,
    /// Each option's label and description.
    options: Vec<(SharedString, SharedString)>,
    multiple: bool,
    selected: BTreeSet<usize>,
}

struct Dialog {
    id: String,
    /// The question tool's own id for its request.
    request: String,
    /// Belongs to a sign-in, and ends with it.
    sign_in: bool,
    /// Questions from the agent. They stay until someone answers, also after the turn.
    questions: Vec<Question>,
    title: SharedString,
    /// The text to start from, when the agent asks for a typed answer.
    typed: Option<String>,
    /// Each button's label and the answer it sends.
    choices: Vec<(SharedString, Value)>,
}

pub enum ThreadEvent {
    /// The stored thread changed, for example its title.
    Changed,
    /// The thread with this session id got a message.
    Used(String),
    /// The agent finished a turn. Carries the start of its reply.
    Finished(String),
    /// The agent needs an answer or approval.
    Asks(String),
}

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

pub struct ThreadView {
    title: String,
    inspector: Option<inspector::Inspector>,
    find: Option<find::Find>,
    composer_layout: Option<ComposerLayout>,
    /// None until the engine opens, and after it stops or lets go of the thread.
    engine: Option<Engine>,
    /// The model that the stored thread last used, until the engine opened it.
    last_model: Option<String>,
    model_id: Option<String>,
    provider: String,
    /// How to open the thread again.
    config: Option<EngineConfig>,
    requests: HashMap<String, Request>,
    /// Messages that the engine hadn't accepted when the connection ended.
    uncertain: Vec<Sent>,
    transcript: Transcript,
    rows: Vec<activity::Row>,
    open_groups: HashSet<usize>,
    scroller: Entity<MessageScrollerState>,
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
    /// Where the engine stores the thread, once known.
    file: Option<PathBuf>,
    session_id: Option<String>,
    /// The thread is new, so its first message must be announced.
    unlisted: bool,
    events: Vec<ThreadEvent>,
    loading_older: bool,
    dialogs: VecDeque<Dialog>,
    input: Entity<TextareaState>,
    usage: Usage,
    /// Shows the panel over the thread, because the window is too narrow for both.
    peeking: bool,
    /// What git says about the thread's folder.
    git: Option<Git>,
    _git: Task<()>,
    /// What a summary should keep.
    compact_input: Entity<TextareaState>,
    compacting: bool,
    auto_compaction: bool,
    /// Holds the typed answer to the dialog named in `answering`.
    answer_input: Entity<TextareaState>,
    answering: Option<String>,
    models: Vec<Model>,
    /// How much the model thinks, and what else it can do.
    thinking: String,
    thinking_levels: Vec<String>,
    /// What the agent may do without asking, in the engine's words. None if unknown.
    approval: Option<String>,
    show_todos: bool,
    subagents: Vec<Subagent>,
    show_subagents: bool,
    /// The subagent to choose when the engine asks which one to stop.
    stopping: Option<(String, StopStep)>,
    goal: Option<Goal>,
    show_goal: bool,
    jobs: Vec<Job>,
    problems: Vec<Problem>,
    /// The providers with an account that is signed in.
    signed_in: HashSet<String>,
    /// The accounts that made the latest reply fail.
    failure: Vec<Problem>,
    /// The provider that you sign in to, and how far that is.
    signing_in: Option<(String, String)>,
    /// A sign-in page to open.
    page: Option<String>,
    commands: Vec<Entry>,
    picked: usize,
    /// The text for which you closed the list of commands.
    unpicked: Option<String>,
    picker_scroll: ScrollHandle,
    model_picker: Option<Entity<models::ModelPicker>>,
    thinking_menu: Menu,
    session: SharedString,
    phase: Phase,
    busy: bool,
    /// The engine closed the thread, but it can be opened again.
    closed: bool,
    /// The thread is out of view, and its engine was asked to let go of it.
    releasing: bool,
    /// The engine still works on something, and keeps the thread.
    kept: bool,
    _releasing: Task<()>,
    _deadline: Task<()>,
    /// Entries read from the file, which can reach further back than the engine's answer.
    preview: Vec<Value>,
    /// Entries that arrive while the history is being read.
    late_entries: Vec<Value>,
    _events: Task<()>,
    _input_events: [Subscription; 2],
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
        self.scroller
            .update(cx, |scroller, cx| scroller.remeasure(cx));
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
        let answer_events = cx.subscribe_in(&answer_input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.answer_typed(cx);
            }
        });
        let input_events =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::PressEnter { shift: false, .. } if !this.pick(window, cx) => {
                    this.submit(window, cx);
                }
                InputEvent::Change => {
                    this.picked = 0;
                    this.picker_scroll.scroll_to_item(0);
                    cx.notify();
                }
                _ => {}
            });

        Self {
            title: "New thread".into(),
            inspector: None,
            find: None,
            composer_layout: None,
            engine: None,
            last_model: None,
            model_id: None,
            provider: String::new(),
            config: None,
            requests: HashMap::new(),
            uncertain: Vec::new(),
            transcript: Transcript::default(),
            rows: Vec::new(),
            open_groups: HashSet::new(),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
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
            file: None,
            session_id: None,
            unlisted: false,
            events: Vec::new(),
            loading_older: false,
            dialogs: VecDeque::new(),
            input,
            usage: Usage::default(),
            peeking: false,
            git: None,
            _git: Task::ready(()),
            compact_input: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 4)
                    .placeholder("What to keep (optional)")
            }),
            compacting: false,
            auto_compaction: true,
            answer_input,
            answering: None,
            models: Vec::new(),
            thinking: String::new(),
            thinking_levels: Vec::new(),
            approval: None,
            show_todos: false,
            subagents: Vec::new(),
            show_subagents: false,
            stopping: None,
            goal: None,
            show_goal: false,
            jobs: Vec::new(),
            problems: Vec::new(),
            signed_in: HashSet::new(),
            failure: Vec::new(),
            signing_in: None,
            page: None,
            commands: Vec::new(),
            picked: 0,
            unpicked: None,
            picker_scroll: ScrollHandle::new(),
            model_picker: None,
            thinking_menu: Menu::default(),
            session: "Starting…".into(),
            phase: Phase::Opening,
            busy: false,
            closed: false,
            releasing: false,
            kept: false,
            _releasing: Task::ready(()),
            _deadline: Task::ready(()),
            preview: Vec::new(),
            late_entries: Vec::new(),
            _events: Task::ready(()),
            _input_events: [input_events, answer_events],
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    /// Opens the thread's engine. An engine that is still open is kept.
    pub fn start(&mut self, config: EngineConfig, cx: &mut Context<Self>) {
        self.releasing = false;
        if self.engine.is_some() {
            return;
        }
        self.phase = Phase::Opening;
        self.session = "Opening…".into();
        self.config = Some(config.clone());
        self.unlisted = !matches!(config.source, Source::Session { .. });
        if let Source::Session { file, .. } = &config.source {
            self.file = Some(file.clone());
            match threads::preview(file) {
                Ok(entries) => {
                    self.show(Transcript::from_entries(&entries, None), cx);
                    self.last_model = threads::last_model(&entries);
                    self.preview = entries;
                }
                Err(error) => self.fail(format!("Could not read the thread: {error:#}"), cx),
            }
        }
        let stored = !matches!(config.source, Source::New);
        let opening = cx.background_spawn(async move { Engine::open(&config) });
        self._events = cx.spawn(async move |this, cx| {
            let events = match opening.await {
                Ok((engine, events)) => {
                    let opened = this.update(cx, |this, cx| this.opened(engine, stored, cx));
                    if opened.is_err() {
                        return;
                    }
                    events
                }
                Err(error) => {
                    // Fails only if the window closed meanwhile.
                    let _ = this.update(cx, |this, cx| this.fail(format!("{error:#}"), cx));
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
        self.engine = Some(engine);
        self.requests.clear();
        self.dialogs.clear();
        self.request(json!({"type": "get_state"}), Request::State);
        self.request(json!({"type": "get_available_models"}), Request::Models);
        self.request_thinking_levels();
        if stored {
            self.request(
                json!({"type": "get_entries", "tail": 1000}),
                Request::History,
            );
            self._deadline = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HISTORY_TIMEOUT).await;
                // Fails only if the window closed meanwhile.
                let _ = this.update(cx, |this, cx| {
                    if this.phase == Phase::Opening && this.engine.is_some() {
                        this.change(cx, |this| {
                            this.lose("it didn't send the history in time");
                            Vec::new()
                        });
                    }
                });
            });
        } else {
            self.phase = Phase::Ready;
        }
        self.request_stats();
        self.request(json!({"type": "get_subscription_limits"}), Request::Limits);
        self.request(json!({"type": "get_commands"}), Request::Commands);
        self.request_accounts();
        self.load_subagents(cx);
        self.read_git(cx);
        cx.notify();
    }

    fn request_accounts(&mut self) {
        for provider in accounts::PROVIDERS {
            self.request(
                json!({"type": "get_provider_accounts", "provider": provider}),
                Request::Accounts(provider.into()),
            );
        }
    }

    fn unblock(&mut self, problem: &Problem, cx: &mut Context<Self>) {
        self.request(
            json!({"type": "account_reset", "provider": problem.provider, "name": problem.account}),
            Request::Unblock(problem.clone()),
        );
        cx.notify();
    }

    /// Adds an account, or renews the one you sign in to again.
    fn sign_in(&mut self, provider: &str, cx: &mut Context<Self>) {
        self.signing_in = Some((provider.into(), String::new()));
        self.request(
            json!({"type": "login_start", "provider": provider}),
            Request::SignIn,
        );
        cx.notify();
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some((provider, _)) = &self.signing_in {
            let command = json!({"type": "login_cancel", "provider": provider});
            self.request(command, Request::CancelSignIn);
        }
        cx.notify();
    }

    /// Follows a sign-in that started here. Other apps can start one too.
    fn follow_sign_in(&mut self, record: &Value) {
        let Some((provider, progress)) = &mut self.signing_in else {
            return;
        };
        if record["provider"] != **provider {
            return;
        }
        let text = |key: &str| record[key].as_str().unwrap_or_default().to_string();
        match record["type"].as_str() {
            Some("auth_login_url") => {
                self.page = Some(text("url")).filter(|url| url.starts_with("https://"));
            }
            Some("device_code") => *progress = format!("Enter the code {}", text("userCode")),
            Some("auth_login_progress") => *progress = text("text"),
            _ => {
                let name = usage::provider_name(provider).to_string();
                self.signing_in = None;
                self.dialogs.retain(|dialog| !dialog.sign_in);
                if record["success"] == true {
                    self.failure.clear();
                }
                let (text, error) = if record["error"] == "Login cancelled" {
                    (format!("Canceled signing in to {name}."), false)
                } else if record["success"] != true {
                    (format!("Not signed in to {name}: {}", text("error")), true)
                } else if record["check"]["outcome"] == "failed" {
                    let reason = record["check"]["reason"]
                        .as_str()
                        .unwrap_or("unknown reason");
                    (
                        format!("Signed in to {name}, but a test message failed: {reason}"),
                        true,
                    )
                } else {
                    (format!("Signed in to {name}."), false)
                };
                self.transcript.push_notice(text, error);
                self.request_accounts();
                self.request(json!({"type": "get_available_models"}), Request::Models);
                self.request(json!({"type": "get_subscription_limits"}), Request::Limits);
            }
        }
    }

    /// Whether the engine can stop this job and nothing else. It stops single cells,
    /// but commands only all together, and then also a running turn.
    fn stops_alone(&self, job: &Job) -> bool {
        let others = self.jobs.iter().filter(|other| other.kind != Kind::Watch);
        match job.kind {
            Kind::Cell => true,
            Kind::Command => !self.busy && others.count() == 1,
            Kind::Watch => false,
        }
    }

    fn stop_job(&mut self, job: &Job, cx: &mut Context<Self>) {
        if !self.stops_alone(job) {
            return self.send(job.stop_message(), Vec::new(), cx);
        }
        let command = match job.kind {
            Kind::Cell => json!({"type": "eval_cells.stop", "cellId": job.id}),
            _ => json!({"type": "interrupt", "background": "stop"}),
        };
        self.request(command, Request::StopJob);
        cx.notify();
    }

    /// The skills and commands that fit what you type.
    fn suggestions(&self, cx: &App) -> Vec<Entry> {
        let input = self.input.read(cx);
        let typed = input.value();
        if input.cursor() != typed.len() || self.unpicked.as_deref() == Some(&*typed) {
            return Vec::new();
        }
        picker::matches(&self.commands, &typed)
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

    fn load_subagents(&mut self, cx: &mut Context<Self>) {
        self.subagents.clear();
        let Some(EngineConfig {
            source: Source::Session { id, .. },
            ..
        }) = self.config.clone()
        else {
            return;
        };
        let reading = cx.background_spawn(async move { subagents::stored(&id) });
        cx.spawn(async move |this, cx| {
            let stored = reading.await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                match stored {
                    Ok(stored) => {
                        // What the engine reported meanwhile is newer.
                        let known = |task: &&Value| {
                            this.subagents
                                .iter()
                                .any(|agent| task["task_id"] == *agent.id)
                        };
                        let new: Vec<_> = stored.iter().filter(|task| !known(task)).collect();
                        subagents::update(&mut this.subagents, new);
                    }
                    Err(error) => this.change(cx, |this| {
                        let text = format!("Could not list the subagents: {error:#}");
                        this.transcript.push_notice(text, true);
                        Vec::new()
                    }),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn read_goal(&mut self) {
        let (Some(file), Some(id)) = (&self.file, &self.session_id) else {
            return;
        };
        match goal::read(file, id) {
            Ok(goal) => self.goal = goal,
            Err(error) => self
                .transcript
                .push_notice(format!("Could not read the goal: {error:#}"), true),
        }
    }

    fn run_command(&mut self, command: &str, cx: &mut Context<Self>) {
        self.request(
            json!({"type": "prompt", "message": command}),
            Request::Command,
        );
        cx.notify();
    }

    /// The answer if the engine asks which subagent to stop, and then whether to.
    /// Only the exact questions of `/task-kill` count, once each. You get to see any
    /// other dialog, also one that names the same subagent.
    fn confirm_stop(&mut self, record: &Value) -> Option<Value> {
        let (id, step) = self.stopping.as_mut()?;
        match (record["method"].as_str()?, *step) {
            ("select", StopStep::Select) if record["title"] == "Cancel which task?" => {
                // An option is the id or a title with the id, and then the status.
                let named = format!("({id})");
                let mut options = record["options"].as_array()?.iter();
                let option = options.find(|option| {
                    let task = option.as_str().and_then(|option| option.rsplit_once(' '));
                    task.is_some_and(|(task, _)| task == *id || task.ends_with(&named))
                })?;
                *step = StopStep::Confirm;
                Some(json!({"value": option}))
            }
            ("confirm", StopStep::Confirm)
                if record["title"] == "Cancel task"
                    && record["message"] == format!("Cancel {id}?") =>
            {
                *step = StopStep::Answered;
                Some(json!({"confirmed": true}))
            }
            _ => None,
        }
    }

    fn stop_subagent(&mut self, id: String, cx: &mut Context<Self>) {
        self.stopping = Some((id, StopStep::Select));
        self.run_command("/task-kill", cx);
    }

    fn request_thinking_levels(&mut self) {
        let command = json!({"type": "get_available_thinking_levels"});
        self.request(command, Request::ThinkingLevels);
    }

    fn request_stats(&mut self) {
        self.request(json!({"type": "get_session_stats"}), Request::Stats);
    }

    fn fail(&mut self, reason: String, cx: &mut Context<Self>) {
        self.phase = Phase::Stopped;
        self.session = "Not running".into();
        self.change(cx, |this| {
            this.transcript.push_notice(reason, true);
            Vec::new()
        });
    }

    /// Leaves the thread. A running turn, background work, and questions stay with
    /// the engine, and the connection stays to tell when they end. If there is none
    /// of that, the engine closes the thread, so OmO can open it.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        self.releasing = true;
        if self.phase != Phase::Ready || self.engine.is_none() {
            self.disconnect();
        } else if self.status().is_some() {
            // Closing the thread now would cancel an approval that waits for an answer.
            self.release_later(cx);
        } else if !self.engine.as_ref().is_some_and(Engine::is_own) {
            // OmO decides when its engine closes the thread.
            self.disconnect();
        } else {
            self.request(json!({"type": "unload_session"}), Request::Unload);
        }
        cx.notify();
    }

    /// The engine doesn't tell when the last background work of a thread ends.
    fn release_later(&mut self, cx: &mut Context<Self>) {
        self._releasing = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RELEASE_INTERVAL).await;
            // Fails only if the window closed meanwhile.
            let _ = this.update(cx, |this, cx| {
                if this.releasing && this.engine.is_some() {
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
        self.config = Some(config);
        self.opened(engine, false, cx);
        self.insert_prompt(draft, window, cx);
        sent
    }

    pub fn session_id(&self) -> Option<&String> {
        self.session_id.as_ref()
    }

    pub fn status(&self) -> Option<&'static str> {
        if !self.dialogs.is_empty() {
            Some("Needs an answer")
        } else if self.busy {
            Some("Working")
        } else if self.signing_in.is_some() {
            Some("Signing in")
        } else if !self.jobs.is_empty() {
            Some("Waiting")
        } else {
            None
        }
    }

    fn disconnect(&mut self) {
        self.engine = None;
        self._events = Task::ready(());
        self.busy = false;
        self.compacting = false;
        let requests = self.requests.drain();
        self.uncertain
            .extend(requests.filter_map(|(_, request)| match request {
                Request::Prompt(sent) => Some(sent),
                _ => None,
            }));
        self.uncertain.sort_by_key(|sent| sent.at);
        self.stopping = None;
        self.approval = None;
        self.dialogs.clear();
        self.jobs.clear();
        self.signing_in = None;
        self.late_entries.clear();
        self.preview.clear();
    }

    fn lose(&mut self, reason: &str) {
        self.disconnect();
        self.phase = Phase::Stopped;
        self.session = "Not running".into();
        let text = format!("Lost the engine ({reason}). Select Reconnect to try again.");
        self.transcript.push_notice(text, true);
    }

    /// The engine closed the thread: it was idle for long, or omo was updated.
    fn reopen(&mut self, cx: &mut Context<Self>) {
        self.disconnect();
        if let Some(config) = self.resume_config().filter(|_| !self.releasing) {
            self.start(config, cx);
        }
    }

    /// How to open the thread again. A new thread without messages has no file yet,
    /// but a copy does, and it must not be copied again.
    pub fn resume_config(&self) -> Option<EngineConfig> {
        let mut config = self.config.clone()?;
        if let (Some(file), Some(id)) = (self.file.clone(), self.session_id.clone())
            && (!self.unlisted || matches!(config.source, Source::Fork(_)) && file.exists())
        {
            config.source = Source::Session { file, id };
        }
        Some(config)
    }

    /// Whether something here would be lost with this view.
    pub fn has_draft(&self, cx: &App) -> bool {
        !self.input.read(cx).value().trim().is_empty()
            || !self.attachments.is_empty()
            || self.reading_file.is_some()
            || !self.uncertain.is_empty()
            || self
                .requests
                .values()
                .any(|request| matches!(request, Request::Prompt(_)))
    }

    /// Whether the thread can be read again from its file, and nothing else is lost.
    pub fn is_idle(&self, cx: &App) -> bool {
        self.engine.is_none() && self.status().is_none() && !self.has_draft(cx)
    }

    /// The first line of the draft, and the name of its folder.
    pub fn draft_label(&self, cx: &App) -> (String, String) {
        let typed = self.input.read(cx).value();
        let mut lines = typed
            .lines()
            .chain(self.transcript.last_sent())
            .map(str::trim);
        let title = lines.find(|line| !line.is_empty()).unwrap_or("Attachments");
        let folder = self
            .config
            .as_ref()
            .and_then(|config| config.cwd.file_name());
        let folder = folder.unwrap_or_default().to_string_lossy();
        (title.into(), folder.into())
    }

    /// Shows messages again that the engine may not have, so you can decide.
    fn restore_uncertain(&mut self, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            for sent in &this.uncertain {
                this.transcript.push_sent(sent);
            }
            Vec::new()
        });
        self.warn_uncertain(cx);
    }

    fn warn_uncertain(&mut self, cx: &mut Context<Self>) {
        let warned = matches!(self.transcript.items().last(),
            Some(Item::Notice { text, .. }) if text == UNCERTAIN);
        if !self.uncertain.is_empty() && !warned {
            self.notice(UNCERTAIN, true, cx);
        }
    }

    /// Replaces the thread. If everything is shown already, nothing moves.
    fn show(&mut self, transcript: Transcript, cx: &mut Context<Self>) {
        transcript.retain_missing(&mut self.uncertain);
        if !self.transcript.contains(&transcript) {
            self.transcript = transcript;
            self.markdown.clear();
            self.reveals.clear();
            self.expanded.clear();
            self.diffs.clear();
            self.open_groups.clear();
            self.rows = activity::rows(self.transcript.items(), &self.open_groups);
            let count = self.rows.len();
            self.scroller.update(cx, |scroller, cx| {
                scroller.reset(count, cx);
                scroller.scroll_to_end(cx);
            });
            self.restore_uncertain(cx);
            self.refresh_find(cx);
        } else {
            self.transcript.update_todos(transcript);
        }
        cx.notify();
    }

    /// Reads the messages before the first one shown.
    fn load_older(&mut self, cx: &mut Context<Self>) {
        let (Some(Item::Older(leaf)), Some(file)) = (self.transcript.items().first(), &self.file)
        else {
            return;
        };
        if self.loading_older || self.phase != Phase::Ready {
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
        self.loading_older = false;
        // The thread may have been replaced while the file was being read.
        if !matches!(self.transcript.items().first(), Some(Item::Older(id)) if id == leaf) {
            return;
        }
        let mut older = older.map(Into::into).unwrap_or_else(|error| {
            let text = format!("Could not read older messages: {error:#}");
            vec![Item::Notice { text, error: true }].into()
        });
        if older.items.is_empty() {
            older.items.push(missing());
        }

        let count = older.items.len();
        self.transcript.prepend(older);
        let moved = |ix: usize| ix + count - 1;
        self.markdown = self
            .markdown
            .drain()
            .map(|(ix, state)| (moved(ix), state))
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
        self.sync_rows(Some(count), cx);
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

        let mut entries = std::mem::take(&mut self.preview);
        entries.retain(is_new);
        let mut late = std::mem::take(&mut self.late_entries);
        late.retain(is_new);
        if let Some(last) = late.last() {
            leaf = last["id"].as_str().map(str::to_string);
        }
        entries.extend(newest);
        entries.extend(late);
        self.phase = Phase::Ready;
        self.show(Transcript::from_entries(&entries, leaf.as_deref()), cx);
        self.report_other_model(cx);
    }

    /// An engine that doesn't know a thread's model silently picks another one.
    fn report_other_model(&mut self, cx: &mut Context<Self>) {
        let (Some(before), Some(now)) = (self.last_model.take(), &self.model_id) else {
            return;
        };
        if before == *now {
            return;
        }
        let text = format!(
            "This thread last used {before}, but the engine opened it with {now}. To change the model, select its name below."
        );
        let shown =
            |item: &Item| matches!(item, Item::Notice { text: notice, .. } if *notice == text);
        if !self.transcript.items().iter().any(shown) {
            self.change(cx, |this| {
                this.transcript.push_notice(text, true);
                Vec::new()
            });
        }
    }

    fn request(&mut self, command: Value, request: Request) {
        if let Some(engine) = &mut self.engine {
            let id = engine.send(command);
            self.requests.insert(id, request);
        }
    }

    fn can_send(&self, cx: &App) -> bool {
        self.phase == Phase::Ready
            && self.reading_file.is_none()
            && (!self.attachments.is_empty() || !self.input.read(cx).value().trim().is_empty())
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let text = self.input.read(cx).value().trim().to_string();
        if self.busy && text.split_whitespace().next() == Some("/compact") {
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
        self.send(text, images, cx);
    }

    /// Runs a command that the engine leaves to its clients. False if it's none.
    fn run_own_command(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (command, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        match command {
            "/compact" => self.compact(rest.trim(), cx),
            "/model" => self.open_models(window, cx),
            "/thinking" => self.open_thinking(window, cx),
            _ => return false,
        }
        true
    }

    fn notice(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            this.transcript.push_notice(text, error);
            Vec::new()
        });
    }

    /// Continues after a failed reply, without another message.
    fn retry(&mut self, cx: &mut Context<Self>) {
        self.request(json!({"type": "continue_from_leaf"}), Request::Retry);
        cx.notify();
    }

    /// What Escape does if no menu or list is open.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.peeking {
            self.peeking = false;
            cx.notify();
        } else if self.busy {
            self.stop(cx);
        }
    }

    /// Puts your last message in the empty message box.
    fn recall(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).value().is_empty()
            && let Some(text) = self.transcript.last_sent().map(str::to_string)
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
        let mut command = json!({"type": "prompt", "message": text});
        if self.busy {
            command["streamingBehavior"] = json!("steer");
        }
        if !images.is_empty() {
            command["images"] = images
                .iter()
                .map(|image| attachments::encode(image))
                .collect();
        }
        let sent = Sent {
            text,
            images,
            at: chrono::Utc::now().timestamp_millis(),
        };
        self.change(cx, |this| {
            this.transcript.push_sent(&sent);
            Vec::new()
        });
        self.request(command, Request::Prompt(sent));
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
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
                        this.transcript.push_notice(text, true);
                    }
                    Err(error) => this.transcript.push_notice(format!("{error:#}"), true),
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

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.request(json!({"type": "abort"}), Request::Abort);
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
                && matches!(self.requests.get(id), Some(Request::History))
            {
                self.requests.remove(id);
                self.receive_events(std::mem::take(&mut events), cx);
                self.show_history(&record["data"], cx);
            } else {
                events.push(event);
            }
        }
        self.receive_events(events, cx);
        for event in self.events.drain(..) {
            cx.emit(event);
        }
        if let Some(page) = self.page.take() {
            cx.open_url(&page);
        }
        if self.closed {
            self.closed = false;
            self.reopen(cx);
        }
        if std::mem::take(&mut self.kept) {
            self.release_later(cx);
        }
        if self.engine.is_none() {
            self.warn_uncertain(cx);
        }
    }

    fn receive_events(&mut self, batch: Vec<EngineEvent>, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            let changes = batch.into_iter().filter_map(|event| match event {
                EngineEvent::Record(record) => this.receive_record(&record),
                EngineEvent::Disconnected(reason) => {
                    this.lose(&reason);
                    None
                }
            });
            changes.collect()
        });
    }

    fn receive_record(&mut self, record: &Value) -> Option<Changed> {
        if record["type"] == "message_end" && record["message"]["role"] == "assistant" {
            self.failure = accounts::failure(&record["message"]);
        }
        match record["type"].as_str()? {
            "response" => self.receive_response(record),
            "agent_start" => {
                self.busy = true;
                self.events.push(ThreadEvent::Changed);
            }
            "session_info_changed" => self.events.push(ThreadEvent::Changed),
            "agent_settled" => {
                self.events.push(ThreadEvent::Changed);
                if self.busy {
                    let reply = self.transcript.last_reply().unwrap_or_default();
                    let text = match self.jobs.first() {
                        Some(job) => format!("Waiting for “{}”. {reply}", job.title),
                        None => reply.into(),
                    };
                    self.events.push(ThreadEvent::Finished(text));
                    self.request_accounts();
                }
                self.busy = false;
                // Another app may have answered these.
                self.dialogs
                    .retain(|dialog| !dialog.questions.is_empty() || dialog.sign_in);
            }
            "turn_end" => self.request_stats(),
            "question_resolved" => {
                let request = &record["requestId"];
                self.dialogs.retain(|dialog| *request != *dialog.request);
            }
            "session_lifecycle" => {
                self.jobs = background::jobs(&record["lifecycle"]);
                self.events.push(ThreadEvent::Changed);
            }
            "commands_changed" => self.commands = picker::entries(&record["commands"]),
            "auth_accounts_changed" => self.request_accounts(),
            "auth_login_url" | "device_code" | "auth_login_progress" | "auth_login_end" => {
                self.follow_sign_in(record);
            }
            "subscription_limits" => self.usage.update_account(record),
            "extension_event" if record["name"] == "omo.task.updated" => {
                let tasks = record["data"]["tasks"].as_array().into_iter().flatten();
                subagents::update(&mut self.subagents, tasks);
            }
            "extension_event" if record["name"] == "permission_preset_changed" => {
                self.request_approval();
            }
            "entry_appended" if record["entry"]["customType"] == "permission_mode" => {
                self.request_approval();
            }
            "compaction_start" => self.compacting = true,
            "compaction_end" => self.finish_compaction(record),
            "session_parked" => self.closed = true,
            "session_closed" => match record["reason"].as_str() {
                Some("handoff_parked" | "idle_evicted" | "host_shutdown") => self.closed = true,
                reason => {
                    self.disconnect();
                    self.phase = Phase::Stopped;
                    self.session = "Not running".into();
                    let text = format!(
                        "The engine closed the thread ({}).",
                        reason.unwrap_or("no reason given")
                    );
                    self.transcript.push_notice(text, true);
                }
            },
            "model_changed" => {
                self.show_model(&record["model"]);
                self.show_thinking(&record["thinkingLevel"]);
                self.request_thinking_levels();
                self.request_stats();
            }
            "extension_ui_request" => {
                let known = self.dialogs.len();
                self.receive_ui_request(record);
                if let Some(dialog) = self.dialogs.get(known) {
                    let question = dialog.questions.first().map(|question| &question.text);
                    let text = question.unwrap_or(&dialog.title).to_string();
                    self.events.push(ThreadEvent::Asks(text));
                }
            }
            "entry_appended" if record["entry"]["type"] == "thinking_level_change" => {
                self.show_thinking(&record["entry"]["thinkingLevel"]);
            }
            "entry_appended" if self.phase == Phase::Opening => {
                self.late_entries.push(record["entry"].clone());
            }
            _ if self.phase == Phase::Opening => {}
            _ => return self.transcript.apply(record),
        }
        None
    }

    fn receive_response(&mut self, record: &Value) {
        let Some(request) = record["id"]
            .as_str()
            .and_then(|id| self.requests.remove(id))
        else {
            return;
        };
        if record["success"] != true {
            let action = match request {
                Request::Prompt(Sent { text, .. }) => {
                    self.transcript.refuse_sent(&text);
                    let error = record["error"].as_str().unwrap_or_default();
                    if error.contains("is an interactive command") {
                        let command = text.split_whitespace().next().unwrap_or_default();
                        let text = format!("{command} works only in the terminal version of omo.");
                        self.transcript.push_notice(text, false);
                        return;
                    }
                    "Message not sent"
                }
                Request::Abort => "Could not stop",
                Request::State => "Could not read the session state",
                Request::Approval => {
                    self.approval = None;
                    "Could not read the approval mode"
                }
                Request::Models => "Could not list the models",
                Request::SetModel => "Could not switch the model",
                Request::ThinkingLevels => "Could not list the thinking levels",
                Request::SetThinking(_) => "Could not change the thinking level",
                Request::Stats => "Could not read the statistics",
                Request::Limits => "Could not read the subscription limits",
                Request::Compact => {
                    self.compacting = false;
                    "Could not compact"
                }
                Request::Retry => "Could not retry",
                Request::Command => {
                    self.stopping = None;
                    "The engine refused the command"
                }
                Request::Accounts(_) => "Could not list the accounts",
                Request::Unblock(_) => "Could not unblock the account",
                Request::SignIn => {
                    self.signing_in = None;
                    "Could not sign in"
                }
                Request::CancelSignIn => "Could not cancel the sign-in",
                Request::StopJob => "Could not stop the background job",
                Request::Commands => "Could not list the skills and commands",
                Request::AutoCompaction(_) => "Could not change automatic compaction",
                Request::Unload => {
                    self.kept = true;
                    return;
                }
                Request::History => {
                    self.phase = Phase::Ready;
                    "Could not load the history"
                }
            };
            let reason = record["error"].as_str().unwrap_or("unknown error");
            self.transcript
                .push_notice(format!("{action}: {reason}"), true);
            return;
        }
        let data = &record["data"];
        match request {
            Request::State => {
                self.busy = data["isStreaming"] == true;
                self.compacting = data["isCompacting"] == true;
                self.auto_compaction = data["autoCompactionEnabled"] != false;
                self.show_model(&data["model"]);
                self.show_thinking(&data["thinkingLevel"]);
                self.show_approval(data);
                self.file = data["sessionFile"]
                    .as_str()
                    .map(PathBuf::from)
                    .or(self.file.take());
                self.session_id = data["sessionId"].as_str().map(str::to_string);
                for list in ["pendingDialogs", "pendingQuestions"] {
                    for record in data[list].as_array().into_iter().flatten() {
                        self.receive_ui_request(record);
                    }
                }
                self.jobs = background::jobs(&data["lifecycle"]);
                self.apply_auto_compaction();
                self.read_goal();
            }
            Request::Approval => self.show_approval(data),
            Request::Prompt(_) => {
                self.unlisted = false;
                self.uncertain.clear();
                self.events
                    .extend(self.session_id.clone().map(ThreadEvent::Used));
            }
            Request::Command => self.stopping = None,
            Request::Accounts(provider) => {
                self.problems.retain(|known| known.provider != provider);
                self.problems
                    .extend(accounts::problems(&provider, &data["accounts"]));
                if accounts::signed_in(&data["accounts"]) {
                    self.signed_in.insert(provider);
                } else {
                    self.signed_in.remove(&provider);
                }
            }
            Request::Unblock(problem) => {
                self.failure.retain(|known| *known != problem);
                let name = usage::provider_name(&problem.provider);
                let text = format!("Unblocked {name}. Send a message to try again.");
                self.transcript.push_notice(text, false);
                self.request_accounts();
            }
            Request::StopJob => {
                let failed = data["background"]["failed"].as_array();
                for job in failed.into_iter().flatten() {
                    let reason = job["reason"].as_str().unwrap_or("unknown reason");
                    let text = format!("Could not stop the background job: {reason}");
                    self.transcript.push_notice(text, true);
                }
            }
            Request::Commands => self.commands = picker::entries(&data["commands"]),
            Request::SignIn | Request::CancelSignIn => {}
            Request::Stats => self.usage.set_stats(data),
            Request::Limits => self.usage.set_accounts(&data["accounts"]),
            Request::AutoCompaction(on) => self.auto_compaction = on,
            Request::Unload if data["outcome"] == "unloaded" => self.closed = true,
            Request::ThinkingLevels => {
                let levels = data["levels"].as_array().into_iter().flatten();
                let levels = levels.filter_map(Value::as_str).map(str::to_string);
                self.thinking_levels = levels.collect();
            }
            Request::SetThinking(level) => self.thinking = level,
            Request::Models => {
                let models = data["models"].as_array().into_iter().flatten();
                let models = models.filter_map(|model| {
                    let id = model["id"].as_str()?;
                    Some(Model {
                        provider: model["provider"].as_str()?.into(),
                        id: id.into(),
                        name: model["name"].as_str().unwrap_or(id).to_string().into(),
                    })
                });
                self.models = models.collect();
            }
            Request::History | Request::Abort | Request::SetModel => {}
            Request::Compact | Request::Retry => {}
            Request::Unload => self.kept = true,
        }
    }

    fn show_thinking(&mut self, level: &Value) {
        if let Some(level) = level.as_str() {
            self.thinking = level.into();
        }
    }

    fn request_approval(&mut self) {
        self.request(json!({"type": "get_state"}), Request::Approval);
    }

    /// Older engines only name the mode that was asked for. The one that counts is null
    /// if omo's settings are invalid.
    fn show_approval(&mut self, state: &Value) {
        let mode = state
            .get("effectivePermissionPreset")
            .unwrap_or(&state["permissionPreset"]);
        self.approval = mode.as_str().map(str::to_string);
    }

    fn show_model(&mut self, model: &Value) {
        self.provider = model["provider"].as_str().unwrap_or_default().into();
        self.model_id = model["id"].as_str().map(str::to_string);
        self.session = model["name"]
            .as_str()
            .unwrap_or("No model selected")
            .to_string()
            .into();
    }

    /// The thread's own setting wins over the engine's, which forgets it on closing.
    fn apply_auto_compaction(&mut self) {
        let Some(id) = &self.session_id else { return };
        match threads::auto_compaction(id) {
            Ok(Some(on)) if on != self.auto_compaction => self.request_auto_compaction(on),
            Ok(_) => {}
            Err(error) => self.transcript.push_notice(format!("{error:#}"), true),
        }
    }

    fn request_auto_compaction(&mut self, on: bool) {
        let command = json!({"type": "set_auto_compaction", "enabled": on});
        self.request(command, Request::AutoCompaction(on));
    }

    fn set_auto_compaction(&mut self, on: bool, cx: &mut Context<Self>) {
        self.request_auto_compaction(on);
        let saved = self
            .session_id
            .as_ref()
            .map(|id| threads::set_auto_compaction(id, on));
        if let Some(Err(error)) = saved {
            self.change(cx, |this| {
                this.transcript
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
        self.request(command, Request::Compact);
        self.compacting = true;
        cx.notify();
    }

    fn finish_compaction(&mut self, record: &Value) {
        self.compacting = false;
        self.request_stats();
        if self.phase != Phase::Ready {
            return;
        }
        // The answer to a compaction started here reports its error.
        let asked = self
            .requests
            .values()
            .any(|request| matches!(request, Request::Compact));
        if record["result"].is_object() {
            self.transcript.push_compaction(&record["result"]);
        } else if let Some(error) = record["errorMessage"].as_str().filter(|_| !asked) {
            self.transcript.push_notice(error, true);
        }
    }

    fn receive_ui_request(&mut self, record: &Value) {
        // An open request comes again with the state after connecting.
        if self.dialogs.iter().any(|dialog| record["id"] == *dialog.id) {
            return;
        }
        let text = |key: &str| record[key].as_str().unwrap_or_default().to_string();
        if let Some(answer) = self.confirm_stop(record)
            && let Some(engine) = &self.engine
        {
            engine.answer(&text("id"), answer);
            return;
        }
        let cancel = || ("Cancel".into(), json!({"cancelled": true}));
        let choices = match record["method"].as_str() {
            Some("setStatus") => {
                // The engine sends this whenever the goal changes.
                if record["statusKey"] == "goal" {
                    self.read_goal();
                }
                return;
            }
            Some("notify") => {
                let error = record["notifyType"] == "error";
                self.transcript.push_notice(text("message"), error);
                return;
            }
            Some("select") => {
                let options = record["options"].as_array().into_iter().flatten();
                let options = options.filter_map(Value::as_str);
                let mut choices: Vec<(SharedString, Value)> = options
                    .map(|option| (option.to_string().into(), json!({"value": option})))
                    .collect();
                choices.push(cancel());
                choices
            }
            Some("confirm") => vec![
                ("Yes".into(), json!({"confirmed": true})),
                ("No".into(), json!({"confirmed": false})),
            ],
            Some("input" | "editor") => vec![cancel()],
            Some("question") => vec![("Dismiss".into(), json!({"cancelled": true}))],
            _ => return,
        };
        let title = [text("title"), text("message")].join("\n");
        let typed = matches!(record["method"].as_str(), Some("input" | "editor"));
        let questions = record["questions"].as_array().into_iter().flatten();
        self.dialogs.push_back(Dialog {
            id: text("id"),
            request: text("requestId"),
            // Only prompts of a sign-in name the connection that asked for it.
            sign_in: self.signing_in.is_some() && record["raisedBy"].is_string(),
            questions: questions.map(Question::new).collect(),
            typed: typed.then(|| text("prefill")),
            title: title.trim().to_string().into(),
            choices,
        });
    }

    /// Moves the cursor to the answer box when the agent asks for text.
    fn prepare_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asks = |dialog: &&Dialog| dialog.typed.is_some() || !dialog.questions.is_empty();
        let asked = self.dialogs.front().filter(asks);
        let id = asked.map(|dialog| dialog.id.clone());
        if id == self.answering {
            return;
        }
        match asked {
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
        let Some(dialog) = self.dialogs.front_mut() else {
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
        let Some(dialog) = self.dialogs.front() else {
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
        if let (Some(engine), Some(dialog)) = (&self.engine, self.dialogs.pop_front()) {
            engine.answer(&dialog.id, answer);
        }
        cx.notify();
    }

    fn answer_typed(&mut self, cx: &mut Context<Self>) {
        if self
            .dialogs
            .front()
            .is_some_and(|dialog| !dialog.questions.is_empty())
        {
            return self.answer_questions(cx);
        }
        let text = self.answer_input.read(cx).value().to_string();
        if let Some(dialog) = self.dialogs.pop_front_if(|dialog| dialog.typed.is_some())
            && let Some(engine) = &self.engine
        {
            engine.answer(&dialog.id, json!({"value": text}));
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
        self.request(command, Request::SetModel);
        cx.notify();
    }

    /// Changes this thread only, like [`Self::set_model`].
    fn set_thinking(&mut self, level: &str, cx: &mut Context<Self>) {
        let command = json!({"type": "set_thinking_level", "level": level, "scope": "turn"});
        self.request(command, Request::SetThinking(level.into()));
        cx.notify();
    }

    fn render_thinking(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let label = models::thinking_label(&self.thinking);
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
                } else if compact {
                    button.label(label)
                } else {
                    button.label(format!("Thinking: {label}"))
                }
            })
            .disabled(self.phase != Phase::Ready);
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
        if self.thinking_levels.len() < 2 {
            return self.notice("This model has no thinking levels.", false, cx);
        }
        let (view, levels) = (cx.entity(), self.thinking_levels.clone());
        let current = self.thinking.clone();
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

    fn render_approval(&self, cx: &App) -> impl IntoElement + use<> {
        let (label, meaning) = approval(self.approval.as_deref());
        let color = match self.approval.as_deref() {
            Some("full-access") | None => cx.theme().warning,
            _ => cx.theme().muted_foreground,
        };
        div()
            .id("approval")
            .flex_none()
            .px_1()
            .text_sm()
            .text_color(color)
            .aria_label(format!("Approval mode: {label}. {meaning}"))
            .tooltip(move |window, cx| Tooltip::new(meaning).build(window, cx))
            .child(label)
            .test_support()
    }

    /// The sign-in that runs, or the accounts that keep this thread's model from answering.
    fn render_accounts(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let ready = self.phase == Phase::Ready;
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
        if let Some((provider, progress)) = &self.signing_in {
            let name = usage::provider_name(provider);
            let cancel = button(("cancel-sign-in", 0), "Cancel")
                .on_click(cx.listener(|this, _, _, cx| this.cancel_sign_in(cx)));
            let text = format!("Signing in to {name}… {progress}");
            return Some(v_flex().child(row(text).child(cancel)));
        }
        let problems = if self.failure.is_empty() {
            &self.problems
        } else {
            &self.failure
        };
        let problems = problems.iter().enumerate();
        let mut problems = problems
            .filter(|(_, problem)| problem.provider == self.provider)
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
            .tooltip(self.session.clone())
            .when(compact, |button| button.small())
            .label(self.session.clone())
            .disabled(self.phase != Phase::Ready || self.models.is_empty());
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
        if self.models.is_empty() {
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
        if let Some(mut dialog) = self.dialogs.pop_front()
            && let Some(engine) = &self.engine
        {
            engine.answer(&dialog.id, dialog.choices.swap_remove(choice).1);
        }
        cx.notify();
    }

    /// Runs an update of the transcript and brings the list and Markdown in line with it.
    fn change(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut Self) -> Vec<Changed>) {
        let known = self.transcript.items().len();
        let changes = update(self);
        let added = self.transcript.items().len() - known;

        let mut changed: HashSet<usize> = changes.into_iter().map(|Changed(ix)| ix).collect();
        changed.extend(known..known + added);
        for ix in &changed {
            let Item::Assistant(text) = &self.transcript.items()[*ix] else {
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
                .any(|&ix| activity::pinned(&self.transcript.items()[ix]))
        {
            self.sync_rows(None, cx);
        }
        self.scroller.update(cx, |scroller, cx| {
            for ix in changed.into_iter().filter(|ix| *ix < known) {
                if let Some(row) = activity::position(&self.rows, ix) {
                    scroller.remeasure_items(row..row + 1, cx);
                }
            }
        });
        if !self.reveals.is_empty() && !self.revealing {
            self.reveal(cx);
        }
        cx.notify();
    }

    /// Shows the waiting text of live replies bit by bit until all of it is there.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        self.revealing = true;
        self._revealing = cx.spawn(async move |this, cx| {
            let mut last = Instant::now();
            loop {
                cx.background_executor().timer(REVEAL_INTERVAL).await;
                let elapsed = last.elapsed();
                last = Instant::now();
                let more = this.update(cx, |this, cx| this.reveal_more(elapsed, cx));
                if !more.unwrap_or(false) {
                    break;
                }
            }
        });
    }

    /// Returns whether text is still waiting.
    fn reveal_more(&mut self, elapsed: Duration, cx: &mut Context<Self>) -> bool {
        let (items, markdown, scroller) = (self.transcript.items(), &self.markdown, &self.scroller);
        let streaming = self.transcript.streaming();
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
                    scroller.update(cx, |scroller, cx| {
                        scroller.remeasure_items(row..row + 1, cx);
                    });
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
            self.scroller.update(cx, |scroller, cx| {
                let top = scroller.logical_scroll_top();
                if self.expanded.contains(&ix) && top.item_ix <= row {
                    scroller.scroll_to_offset(top, cx);
                }
                scroller.remeasure_items(row..row + 1, cx);
            });
        }
        cx.notify();
    }

    fn prepare_diff(&mut self, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.contains(&ix) || self.diffs.contains_key(&ix) {
            return;
        }
        let Item::Tool {
            patch: Some(patch), ..
        } = &self.transcript.items()[ix]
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
                    this.scroller.update(cx, |scroller, cx| {
                        scroller.remeasure_items(row..row + 1, cx);
                    });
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
        if matches!(self.transcript.items()[ix], Item::Older(_)) {
            self.load_older(cx);
        }
        let gallery = activity::gallery(self.transcript.items(), ix, &self.open_groups);
        let own = match &self.transcript.items()[ix] {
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
        let item = &self.transcript.items()[ix];
        // Adjacent steps share a continuous rail, even when rendered individually.
        let activity = matches!(item, Item::Thinking(_) | Item::Tool { .. });
        let row = if activity {
            div()
                .w_full()
                .border_l_2()
                .border_color(theme.border)
                .px_3()
                .text_color(theme.muted_foreground)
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
                    .transcript
                    .details(ix)
                    .is_some_and(|info| info.progress);
                let shown = self.reveals.get(&ix).map_or(text.as_str(), Reveal::shown);
                let state = self
                    .markdown
                    .entry(ix)
                    .or_insert_with(|| cx.new(|cx| TextViewState::markdown(shown, cx)));
                let copy_control = move |button: Clipboard| {
                    let hover = |style: StyleRefinement| style.visible();
                    div()
                        .when(!keyboard, |row| row.invisible().group_hover("reply", hover))
                        .child(button)
                };
                let done =
                    !self.reveals.contains_key(&ix) && !self.transcript.streaming().contains(&ix);
                let copy = Clipboard::new(("copy", ix))
                    .tooltip("Copy the reply")
                    .value(text.clone());
                row.group("reply")
                    .when(progress, |row| {
                        row.py_1().text_sm().text_color(cx.theme().muted_foreground)
                    })
                    .when(!progress, |row| row.py_3().text_size(rems(1.)))
                    .relative()
                    // Leaves room for the button, so it never covers text.
                    .pr(rems(3.))
                    .child(
                        TextView::new(state)
                            .selectable(true)
                            .stream_fade(!cx.reduce_motion())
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
                let line = if self.transcript.streaming().contains(&ix) {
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
                    .children(expanded.then(|| {
                        div()
                            .mt_1()
                            .pl_3()
                            .border_l_2()
                            .border_color(theme.border)
                            .child(text.trim().to_string())
                    }))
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
                let info = self.transcript.details(ix);
                let (mark, color) = match status {
                    ToolStatus::Running => ("Running", theme.link),
                    ToolStatus::Done => ("✓", theme.muted_foreground),
                    ToolStatus::Failed => ("Failed", theme.danger),
                };
                let (icon, name) = tools::look(name);
                let expanded = self.expanded.contains(&ix);
                let preview = self.diffs.get(&ix).filter(|_| expanded);
                let command = info.and_then(|info| info.command.as_deref());
                let full = info.and_then(|info| info.full_output.clone());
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
                                div()
                                    .flex_none()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(if ms < 1000 {
                                        format!("{ms}ms")
                                    } else {
                                        format!("{:.1}s", ms as f64 / 1000.)
                                    })
                            }))
                            .child(div().flex_none().text_color(color).child(mark))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)))
                            .test_support(),
                    )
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
                .when(self.transcript.failed() == Some(ix) && !self.busy, |row| {
                    let retry = Button::new("retry")
                        .small()
                        .outline()
                        .label("Retry")
                        .disabled(self.phase != Phase::Ready)
                        .on_click(cx.listener(|this, _, _, cx| this.retry(cx)));
                    row.child(div().absolute().top_1().right_5().child(retry))
                })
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

    fn render_dialog(&self, dialog: &Dialog, cx: &mut Context<Self>) -> impl IntoElement {
        let typed = dialog.typed.is_some() || !dialog.questions.is_empty();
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
                    .children(
                        dialog
                            .questions
                            .iter()
                            .enumerate()
                            .map(|(ix, question)| self.render_question(ix, question, cx)),
                    ),
            )
            .when(typed, |pane| pane.child(Textarea::new(&self.answer_input)))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .when(typed, |row| {
                        row.child(
                            Button::new("answer")
                                .primary()
                                .label("Answer")
                                .on_click(cx.listener(|this, _, _, cx| this.answer_typed(cx))),
                        )
                    })
                    .children(
                        dialog
                            .choices
                            .iter()
                            .enumerate()
                            .map(|(choice, (label, _))| {
                                Button::new(("choice", choice))
                                    .outline()
                                    .label(label.clone())
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| this.answer(choice, cx)),
                                    )
                            }),
                    ),
            )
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
            "Runs commands and edits files without asking. Asks before it leaves the folder.",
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
        Some("auto") => ("Auto", "The auto mode of omo."),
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

impl Question {
    fn new(record: &Value) -> Self {
        let text =
            |value: &Value| SharedString::from(value.as_str().unwrap_or_default().to_string());
        let options = record["options"].as_array().into_iter().flatten();
        Self {
            id: record["id"].as_str().unwrap_or_default().into(),
            text: text(&record["question"]),
            options: options
                .map(|option| (text(&option["label"]), text(&option["description"])))
                .collect(),
            multiple: record["multiSelect"] == true,
            selected: BTreeSet::new(),
        }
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
        self.prepare_pictures(self.attachments.clone(), cx);
        let view = cx.entity();
        let can_send = self.can_send(cx);
        let send_label = if self.busy { "Steer" } else { "Send" };
        let status = match (self.compacting, self.busy) {
            (true, _) => "Compacting…",
            (_, true) => "Working…",
            _ => "",
        };

        let paste = view.clone();
        let open = self.panel_open(window, cx);
        let layout = crate::layout::Layout::get(cx);
        let width = layout.width(window);
        let chat_width = width
            - layout.left(width)
            - if open && !self.peeking {
                layout.panel
            } else {
                0.
            };
        let compact = chat_width < 40.;
        let suggestions = self.suggestions(cx);
        let height = f32::from(window.viewport_size().height) / f32::from(layout.size);
        let fit = ComposerLayout::fit(chat_width, height, !suggestions.is_empty());
        if self.composer_layout != Some(fit) {
            self.composer_layout = Some(fit);
            self.input.update(cx, |input, cx| {
                input.set_auto_grow(1, fit.rows, cx);
                input.set_placeholder(
                    if fit.tight {
                        "Message…"
                    } else {
                        "Message · $ skills · / commands"
                    },
                    window,
                    cx,
                );
            });
        }
        let mac_inset = cfg!(target_os = "macos") && !layout.list_open(width);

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
                layout.focus,
                cx,
            ))
            .children(self.find_bar(cx))
            .children(
                (self.rows.is_empty() && self.phase == Phase::Ready).then(|| {
                    v_flex()
                        .px_5()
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
                div().flex_1().min_h_0().child(
                    MessageScroller::new("thread", self.scroller.clone(), move |ix, window, cx| {
                        let item = view.update(cx, |this, cx| {
                            let keyboard = window.last_input_was_keyboard()
                                && !this.input.focus_handle(cx).is_focused(window);
                            let body = this.render_turn_row(ix, keyboard, cx);
                            this.highlight_match(ix, body, cx)
                        });
                        div().w_full().max_w(READING_WIDTH).mx_auto().child(item)
                    })
                    // Each item has the space that suits it.
                    .with_row_style(StyleRefinement::default().p_0())
                    .with_jump_button_renderer(|button| button.small().label("Jump to latest"))
                    .with_jump_button_transition(Duration::from_millis(140))
                    .size_full(),
                ),
            )
            .child(
                v_flex()
                    .w_full()
                    .max_w(READING_WIDTH)
                    .mx_auto()
                    .px_5()
                    .pt_1()
                    .pb_3()
                    .gap_2()
                    .when(fit.tight, |row| row.px_2().pb_1().gap_1())
                    .children(
                        (self.phase == Phase::Stopped && self.config.is_some()).then(|| {
                            h_flex().justify_between().child("Disconnected").child(
                                Button::new("reconnect")
                                    .small()
                                    .outline()
                                    .label("Reconnect")
                                    .on_click(cx.listener(|this, _, _, cx| this.reopen(cx))),
                            )
                        }),
                    )
                    .children(self.render_accounts(cx))
                    .children(
                        self.dialogs
                            .front()
                            .map(|dialog| self.render_dialog(dialog, cx)),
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
                                            if this.pick(window, cx) {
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
                                        } else if this.peeking {
                                            cx.stop_propagation();
                                            this.peeking = false;
                                            cx.notify();
                                        } else if this.busy {
                                            cx.stop_propagation();
                                            this.stop(cx);
                                        }
                                    }))
                                    .child(
                                        Textarea::new(&self.input)
                                            .appearance(false)
                                            .bordered(false)
                                            .disabled(self.phase == Phase::Stopped)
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
                                                (self.thinking_levels.len() > 1)
                                                    .then(|| self.render_thinking(compact, cx)),
                                            )
                                            .when(self.phase == Phase::Ready, |row| {
                                                row.child(self.render_approval(cx))
                                            })
                                            // The open panel shows it.
                                            .children(
                                                (!open && !fit.tight)
                                                    .then(|| self.render_context(compact, cx)),
                                            )
                                            .when(!compact || self.compacting, |row| {
                                                row.child(status)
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
                                            .when(self.busy, |row| {
                                                row.child(
                                                    Button::new("stop")
                                                        .danger()
                                                        .when(compact, |button| button.small())
                                                        .label("Stop")
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.stop(cx)
                                                        })),
                                                )
                                            })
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
                                            .children((!self.busy || can_send).then(|| {
                                                Button::new("send")
                                                    .primary()
                                                    .when(compact, |button| button.small())
                                                    .icon(IconName::ArrowUp)
                                                    .tooltip(if self.busy {
                                                        "Steer the running agent (Enter)"
                                                    } else {
                                                        "Send (Enter)"
                                                    })
                                                    .accessibility_label(send_label)
                                                    .when(self.busy && !compact, |button| {
                                                        button.label("Steer")
                                                    })
                                                    .disabled(!can_send)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.submit(window, cx)
                                                    }))
                                            })),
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
                view.phase = Phase::Ready;
                view.input
                    .update(cx, |input, cx| input.set_value("draft", window, cx));
                for path in &paths {
                    view.queue_files([Ok(Attachment::File(path.clone()))], window, cx);
                }
                view.submit(window, cx);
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
            view.phase = Phase::Ready;
            view.engine = Some(engine);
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
            assert_eq!(view.approval.as_deref(), Some("ask"));
            view.show_approval(
                &json!({"permissionPreset": "x", "effectivePermissionPreset": null}),
            );
            assert_eq!(view.approval, None);
            view.show_approval(&json!({"permissionPreset": "full-access"}));
            assert_eq!(view.approval.as_deref(), Some("full-access"));
        });
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("approval").is_some());
        })
        .unwrap();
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
            view.phase = Phase::Ready;
            view.engine = Some(engine);
            view.busy = true;
            view.release(cx);
            assert!(view.engine.is_some());
            let settled = json!({"type": "agent_settled"});
            view.receive(vec![EngineEvent::Record(settled)], cx);
        });
        cx.run_until_parked();
        assert!(finished.get());
        cx.executor().advance_clock(RELEASE_INTERVAL);
        cx.run_until_parked();
        view.update(cx, |view, _| assert!(view.engine.is_none()));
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
        view.update(cx, |view, _| assert!(view.phase == Phase::Opening));
        cx.executor().advance_clock(HISTORY_TIMEOUT);
        cx.run_until_parked();
        view.update(cx, |view, _| {
            assert!(view.phase == Phase::Stopped && view.engine.is_none());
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
            text: UNCERTAIN.into(),
            error: true,
        };
        view.unwrap().update(cx, |view, cx| {
            view.phase = Phase::Ready;
            view.engine = Some(engine);
            view.send("accepted".into(), Vec::new(), cx);
            let request: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
            let accepted = json!({"type": "response", "id": request["id"], "success": true});
            view.receive(vec![EngineEvent::Record(accepted)], cx);
            view.send("important".into(), Vec::new(), cx);
            view.receive(vec![EngineEvent::Disconnected("gone".into())], cx);
            assert_eq!(view.transcript.items().last(), Some(&warning));

            // The engine never got it.
            let first = user("a", "accepted", 1);
            view.show_history(&json!({"entries": [first]}), cx);
            let expected = [Item::user("accepted"), Item::user("important"), warning];
            assert_eq!(view.transcript.items(), expected);
            assert_eq!(view.rows.len(), 3);

            // The engine got it after all.
            let mut second = user("b", "important", i64::MAX);
            second["parentId"] = json!("a");
            view.show_history(&json!({"entries": [first, second]}), cx);
            assert_eq!(view.transcript.items(), &expected[..2]);
            assert!(view.uncertain.is_empty());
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
            "get_provider_accounts",
            "get_provider_accounts",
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
        act(&|window, cx| window.press("enter", cx));
        let prompt = next();
        assert_eq!(prompt["type"], "prompt");
        assert_eq!(prompt["message"], "hello");
        assert_eq!(prompt.get("streamingBehavior"), None);
        act(&|window, cx| {
            assert_eq!(view.read(cx).input.read(cx).value(), "");
            assert_eq!(view.read(cx).transcript.items(), [Item::user("hello")]);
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
        act(&|window, cx| window.click("stop", cx));
        assert_eq!(next()["type"], "abort");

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
            assert_eq!(view.read(cx).thinking, "high");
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
        act(&|_, cx| assert_eq!(view.read(cx).dialogs.len(), 1));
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
            assert!(view.read(cx).dialogs.is_empty());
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
        assert_eq!(next()["message"], "/task-kill");
        act(&|_, cx| {
            // These name the subagent, but don't ask whether to stop it.
            for (id, method) in [("x", "select"), ("y", "confirm")] {
                receive(
                    json!({"type": "extension_ui_request", "id": id, "method": method,
                        "title": "Run rm st_1?", "message": "Cancel st_1?",
                        "options": ["Allow (st_1) once"]}),
                    cx,
                );
            }
            assert!(sent.try_recv().is_err());
            view.update(cx, |view, _| {
                assert_eq!(view.dialogs.len(), 2);
                view.dialogs.clear();
            });
            receive(
                json!({"type": "extension_ui_request", "id": "k", "method": "select",
                "title": "Cancel which task?", "options": ["Other (st_2)", "Look (st_1) running"]}),
                cx,
            );
            assert!(view.read(cx).dialogs.is_empty());
        });
        assert_eq!(next()["value"], "Look (st_1) running");
        act(&|_, cx| {
            receive(
                json!({"type": "extension_ui_request", "id": "l", "method": "confirm",
                "title": "Cancel task", "message": "Cancel st_1?"}),
                cx,
            );
        });
        assert_eq!(next()["confirmed"], true);
        act(&|_, cx| {
            // The same question again is not the one you answered.
            receive(
                json!({"type": "extension_ui_request", "id": "m", "method": "confirm",
                    "title": "Cancel task", "message": "Cancel st_1?"}),
                cx,
            );
            assert!(sent.try_recv().is_err());
            view.update(cx, |view, _| {
                assert_eq!(view.dialogs.len(), 1);
                view.dialogs.clear();
            });
        });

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
                view.busy = false;
                assert_eq!(view.status(), Some("Waiting"));
            });
        });
        act(&|window, cx| window.click(("stop-job", 0_usize), cx));
        assert_eq!(next()["cellId"], "cell");
        act(&|window, cx| window.click(("stop-job", 1_usize), cx));
        let asked = next();
        assert_eq!(asked["type"], "prompt");
        assert!(asked["message"].as_str().unwrap().contains("bash_1"));
        act(&|_, cx| receive(json!({"type": "session_lifecycle", "lifecycle": {}}), cx));

        act(&|_, cx| {
            view.update(cx, |view, _| {
                let accounts = json!([{"name": "a", "blocked": true}]);
                view.problems = accounts::problems(accounts::PROVIDERS[0], &accounts);
                view.provider = accounts::PROVIDERS[0].into();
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
            assert_eq!(view.read(cx).dialogs.len(), 1);
            receive(
                json!({"type": "auth_login_end", "provider": accounts::PROVIDERS[0], "success": true}),
                cx,
            );
            assert!(view.read(cx).dialogs.is_empty());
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
            assert!(view.read(cx).compacting);
            let refused = json!({"type": "response", "id": compact["id"], "success": false,
                "error": "Nothing to compact"});
            receive(refused, cx);
            assert!(!view.read(cx).compacting);
        });

        act(&|_, cx| {
            view.update(cx, |view, _| {
                view.models = ["a", "b"]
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

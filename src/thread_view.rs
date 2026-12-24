//! The window content: one thread, its input box, and its approval prompts.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use gpui_kit::{
    Anchor, AnyElement, AppContext as _, Context, Entity, EventEmitter, ExternalPaths, Image,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, PathPromptOptions, Pixels,
    Render, SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Theme,
        button::{Button, ButtonVariants as _},
        diff::{Diff, DiffFile, DiffState},
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
        menu::{DropdownMenu as _, PopupMenuItem},
        message_scroller::{MessageScroller, MessageScrollerState},
        text::{TextView, TextViewState},
        v_flex,
    },
    div, img,
    prelude::FluentBuilder as _,
    px,
};
use serde_json::{Value, json};

use crate::{
    attachments,
    engine::{Engine, EngineConfig, EngineEvent, Source},
    reveal::Reveal,
    threads::{self, ThreadInfo},
    transcript::{Changed, Item, Patch, ToolStatus, Transcript},
};

/// Often enough to look continuous, because each bit also fades in.
const REVEAL_INTERVAL: Duration = Duration::from_millis(30);

/// What a pending command asked for, so its response can be handled.
enum Request {
    State,
    History,
    Models,
    SetModel,
    Prompt(String),
    Abort,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// The engine or its history is not here yet. Typing works, sending does not.
    Opening,
    Ready,
    Stopped,
}

#[derive(Clone)]
struct Model {
    provider: String,
    id: String,
    name: SharedString,
}

struct Dialog {
    id: String,
    title: SharedString,
    /// The text to start from, when the agent asks for a typed answer.
    typed: Option<String>,
    /// Each button's label and the answer it sends.
    choices: Vec<(SharedString, Value)>,
}

/// A new thread has its first message.
pub struct Started(pub ThreadInfo);

impl EventEmitter<Started> for ThreadView {}

pub struct ThreadView {
    /// None until the engine opens, and after it stops or is released.
    engine: Option<Engine>,
    /// The previous engine, while it is still shutting down.
    closing: Option<async_channel::Receiver<()>>,
    requests: HashMap<String, Request>,
    transcript: Transcript,
    scroller: Entity<MessageScrollerState>,
    /// Parsed Markdown, created when a reply first scrolls into view.
    markdown: HashMap<usize, Entity<TextViewState>>,
    /// Live replies that are not fully shown yet.
    reveals: HashMap<usize, Reveal>,
    revealing: bool,
    _revealing: Task<()>,
    expanded_tools: HashSet<usize>,
    /// Parsed patches of expanded edits. None if a patch could not be parsed.
    diffs: HashMap<usize, Option<Entity<DiffState>>>,
    attachments: Vec<Arc<Image>>,
    cwd: PathBuf,
    /// Where the engine stores the thread, once known.
    file: Option<PathBuf>,
    session_id: Option<String>,
    /// The thread is new, so its first message must be announced.
    unlisted: bool,
    started: Option<Started>,
    loading_older: bool,
    dialogs: VecDeque<Dialog>,
    input: Entity<TextareaState>,
    /// Holds the typed answer to the dialog named in `answering`.
    answer_input: Entity<TextareaState>,
    answering: Option<String>,
    models: Vec<Model>,
    session: SharedString,
    phase: Phase,
    busy: bool,
    /// The thread is out of view, so its engine goes away once it is idle.
    releasing: bool,
    /// Entries read from the file, which can reach further back than the engine's answer.
    preview: Vec<Value>,
    /// Entries that arrive while the history is being read.
    late_entries: Vec<Value>,
    _events: Task<()>,
    _input_events: [Subscription; 2],
    _appearance: Subscription,
}

impl ThreadView {
    /// Creates an empty thread. Call [`Self::start`] to run its engine.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Theme::sync_system_appearance(Some(window), cx);
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder("Message omo (Shift+Enter for a new line)")
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        let answer_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
        });
        let answer_events = cx.subscribe_in(&answer_input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.answer_typed(cx);
            }
        });
        let input_events = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.submit(window, cx);
            }
        });

        Self {
            engine: None,
            closing: None,
            requests: HashMap::new(),
            transcript: Transcript::default(),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            markdown: HashMap::new(),
            reveals: HashMap::new(),
            revealing: false,
            _revealing: Task::ready(()),
            expanded_tools: HashSet::new(),
            diffs: HashMap::new(),
            attachments: Vec::new(),
            cwd: PathBuf::new(),
            file: None,
            session_id: None,
            unlisted: false,
            started: None,
            loading_older: false,
            dialogs: VecDeque::new(),
            input,
            answer_input,
            answering: None,
            models: Vec::new(),
            session: "Starting…".into(),
            phase: Phase::Opening,
            busy: false,
            releasing: false,
            preview: Vec::new(),
            late_entries: Vec::new(),
            _events: Task::ready(()),
            _input_events: [input_events, answer_events],
            _appearance: cx.observe_window_appearance(window, |_, window, cx| {
                Theme::sync_system_appearance(Some(window), cx);
            }),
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
        self.cwd = config.cwd.clone();
        self.unlisted = !matches!(config.source, Source::Session { .. });
        if let Source::Session { file, .. } = &config.source {
            self.file = Some(file.clone());
            match threads::preview(file) {
                Ok(entries) => {
                    self.show(Transcript::from_entries(&entries, None), cx);
                    self.preview = entries;
                }
                Err(error) => self.fail(format!("Could not read the thread: {error:#}"), cx),
            }
        }
        let stored = !matches!(config.source, Source::New);
        let closing = self.closing.take();
        let opening = cx.background_spawn(async move {
            if let Some(closing) = closing {
                // Nothing is ever sent: this ends when the old engine has exited.
                let _ = closing.recv().await;
            }
            Engine::open(&config)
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
        self.request(json!({"type": "get_state"}), Request::State);
        self.request(json!({"type": "get_available_models"}), Request::Models);
        if stored {
            self.request(
                json!({"type": "get_entries", "tail": 1000}),
                Request::History,
            );
        } else {
            self.phase = Phase::Ready;
        }
        cx.notify();
    }

    fn fail(&mut self, reason: String, cx: &mut Context<Self>) {
        self.phase = Phase::Stopped;
        self.session = "Not running".into();
        self.change(cx, |this| {
            this.transcript.push_notice(reason, true);
            Vec::new()
        });
    }

    /// Lets go of the engine, so OmO can open the thread. A running turn finishes first.
    pub fn release(&mut self, cx: &mut Context<Self>) {
        self.releasing = true;
        self.release_if_idle();
        cx.notify();
    }

    fn release_if_idle(&mut self) {
        if self.releasing && !self.busy {
            if let Some(engine) = self.engine.take() {
                self.closing = engine.close();
            }
            self._events = Task::ready(());
            self.requests.clear();
            self.dialogs.clear();
            self.late_entries.clear();
            self.preview.clear();
        }
    }

    /// Replaces the thread. If everything is shown already, nothing moves.
    fn show(&mut self, transcript: Transcript, cx: &mut Context<Self>) {
        if !self.transcript.contains(&transcript) {
            self.transcript = transcript;
            self.markdown.clear();
            self.reveals.clear();
            self.expanded_tools.clear();
            self.diffs.clear();
            let count = self.transcript.items().len();
            self.scroller.update(cx, |scroller, cx| {
                scroller.reset(count, cx);
                scroller.scroll_to_end(cx);
            });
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
            let entries = threads::entries(&file)?;
            anyhow::Ok(Transcript::from_entries(&entries, Some(&last)).into_items())
        });
        cx.spawn(async move |this, cx| {
            let older = reading.await;
            // Fails only if the thread closed meanwhile.
            let _ = this.update(cx, |this, cx| this.show_older(&leaf, older, cx));
        })
        .detach();
    }

    fn show_older(&mut self, leaf: &str, older: Result<Vec<Item>>, cx: &mut Context<Self>) {
        self.loading_older = false;
        // The thread may have been replaced while the file was being read.
        if !matches!(self.transcript.items().first(), Some(Item::Older(id)) if id == leaf) {
            return;
        }
        let problem = |text: String| Item::Notice { text, error: true };
        let missing = || problem("Older messages are missing from the thread's file.".into());
        let mut older = older.unwrap_or_else(|error| {
            vec![problem(format!("Could not read older messages: {error:#}"))]
        });
        match older.first_mut() {
            Some(first @ Item::Older(_)) => *first = missing(),
            Some(_) => {}
            None => older.push(missing()),
        }

        let count = older.len();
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
        self.expanded_tools = self.expanded_tools.drain().map(moved).collect();
        self.scroller.update(cx, |scroller, cx| {
            // In two steps, so the message being read stays where it is.
            scroller.prepend(count, cx);
            scroller.splice(count..count + 1, 0, cx);
        });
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
    }

    fn request(&mut self, command: Value, request: Request) {
        if let Some(engine) = &mut self.engine {
            let id = engine.send(command);
            self.requests.insert(id, request);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        let empty = text.is_empty() && self.attachments.is_empty();
        if empty || self.phase != Phase::Ready {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));

        let mut command = json!({"type": "prompt", "message": text});
        if self.busy {
            command["streamingBehavior"] = json!("steer");
        }
        let images = std::mem::take(&mut self.attachments);
        if !images.is_empty() {
            command["images"] = images
                .iter()
                .map(|image| attachments::encode(image))
                .collect();
        }
        self.request(command, Request::Prompt(text.clone()));
        self.change(cx, |this| {
            this.transcript.push_sent(text, images);
            Vec::new()
        });
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
    }

    fn attach(&mut self, images: Vec<Result<Arc<Image>>>, cx: &mut Context<Self>) {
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

    fn choose_images(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let images = match chosen.await {
                Ok(Ok(Some(paths))) => paths.iter().map(|path| attachments::read(path)).collect(),
                Ok(Err(error)) => vec![Err(error)],
                Ok(Ok(None)) | Err(_) => return,
            };
            // Fails only if the thread closed meanwhile.
            let _ = this.update(cx, |this, cx| this.attach(images, cx));
        })
        .detach();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.request(json!({"type": "abort"}), Request::Abort);
        cx.notify();
    }

    fn receive(&mut self, batch: Vec<EngineEvent>, cx: &mut Context<Self>) {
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
        if let Some(started) = self.started.take() {
            cx.emit(started);
        }
        self.release_if_idle();
    }

    fn receive_events(&mut self, batch: Vec<EngineEvent>, cx: &mut Context<Self>) {
        self.change(cx, |this| {
            let changes = batch.into_iter().filter_map(|event| match event {
                EngineEvent::Record(record) => this.receive_record(&record),
                EngineEvent::Exited { status, stderr } => {
                    this.engine = None;
                    this.phase = Phase::Stopped;
                    this.busy = false;
                    this.dialogs.clear();
                    this.session = "Not running".into();
                    let text = format!("The engine stopped ({status}).\n{}", stderr.trim());
                    this.transcript.push_notice(text.trim(), true);
                    None
                }
            });
            changes.collect()
        });
    }

    fn receive_record(&mut self, record: &Value) -> Option<Changed> {
        match record["type"].as_str()? {
            "response" => self.receive_response(record),
            "agent_start" => self.busy = true,
            "agent_settled" => {
                self.busy = false;
                // Another app may have answered these.
                self.dialogs.clear();
            }
            "model_changed" => self.show_model(&record["model"]),
            "extension_ui_request" => self.receive_ui_request(record),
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
                Request::Prompt(text) => {
                    self.transcript.refuse_sent(&text);
                    "Message not sent"
                }
                Request::Abort => "Could not stop",
                Request::State => "Could not read the session state",
                Request::Models => "Could not list the models",
                Request::SetModel => "Could not switch the model",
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
                self.show_model(&data["model"]);
                self.file = data["sessionFile"]
                    .as_str()
                    .map(PathBuf::from)
                    .or(self.file.take());
                self.session_id = data["sessionId"].as_str().map(str::to_string);
            }
            Request::Prompt(text) => self.announce(&text),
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
        }
    }

    /// Puts a new thread in the thread list, named after its first message.
    fn announce(&mut self, text: &str) {
        let (true, Some(file), Some(session_id)) = (self.unlisted, &self.file, &self.session_id)
        else {
            return;
        };
        let title: String = text
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(80)
            .collect();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        self.started = Some(Started(ThreadInfo {
            title: if title.is_empty() {
                "Image".into()
            } else {
                title
            },
            project: self
                .cwd
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into(),
            cwd: self.cwd.clone(),
            file: file.clone(),
            session_id: session_id.clone(),
            permission: None,
            active: now.as_secs() as i64,
        }));
        self.unlisted = false;
    }

    fn show_model(&mut self, model: &Value) {
        self.session = model["name"]
            .as_str()
            .unwrap_or("No model selected")
            .to_string()
            .into();
    }

    fn receive_ui_request(&mut self, record: &Value) {
        let text = |key: &str| record[key].as_str().unwrap_or_default().to_string();
        let cancel = || ("Cancel".into(), json!({"cancelled": true}));
        let choices = match record["method"].as_str() {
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
            _ => return,
        };
        let title = [text("title"), text("message")].join("\n");
        let typed = matches!(record["method"].as_str(), Some("input" | "editor"));
        self.dialogs.push_back(Dialog {
            id: text("id"),
            typed: typed.then(|| text("prefill")),
            title: title.trim().to_string().into(),
            choices,
        });
    }

    /// Moves the cursor to the answer box when the agent asks for text.
    fn prepare_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = self
            .dialogs
            .front()
            .and_then(|dialog| Some((&dialog.id, dialog.typed.as_ref()?)));
        let id = asked.map(|(id, _)| id.clone());
        if id == self.answering {
            return;
        }
        match asked {
            Some((_, text)) => self.answer_input.update(cx, |input, cx| {
                input.set_value(text.clone(), window, cx);
                input.focus(window, cx);
            }),
            None => self.focus(window, cx),
        }
        self.answering = id;
    }

    fn answer_typed(&mut self, cx: &mut Context<Self>) {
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

    fn render_model(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (view, models, current) = (cx.entity(), self.models.clone(), self.session.clone());
        Button::new("model")
            .ghost()
            .label(self.session.clone())
            .disabled(self.phase != Phase::Ready || self.models.is_empty())
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(400.));
                models.iter().fold(menu, |menu, model| {
                    let (view, model) = (view.clone(), model.clone());
                    let item = PopupMenuItem::new(format!("{} ({})", model.name, model.provider))
                        .checked(model.name == current)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| view.set_model(&model, cx));
                        });
                    menu.item(item)
                })
            })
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
        self.scroller.update(cx, |scroller, cx| {
            for ix in changed.into_iter().filter(|ix| *ix < known) {
                scroller.remeasure_items(ix..ix + 1, cx);
            }
            if added > 0 {
                scroller.append(added, cx);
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
                scroller.update(cx, |scroller, cx| {
                    scroller.remeasure_items(*ix..*ix + 1, cx);
                });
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

    fn render_item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        if matches!(self.transcript.items()[ix], Item::Older(_)) {
            self.load_older(cx);
        }
        if self.expanded_tools.contains(&ix)
            && let Item::Tool {
                patch: Some(patch), ..
            } = &self.transcript.items()[ix]
        {
            self.diffs.entry(ix).or_insert_with(|| {
                let files = DiffFile::parse(&patch.text)
                    .ok()
                    .filter(|files| !files.is_empty())?;
                Some(cx.new(|cx| DiffState::new(files, cx)))
            });
        }
        let theme = cx.theme();
        let row = div().w_full().px_5().py_2();
        match &self.transcript.items()[ix] {
            Item::Older(_) => row
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Loading older messages…")
                .into_any_element(),
            Item::User { text, images } => row
                .flex()
                .flex_col()
                .items_end()
                .gap_2()
                .children((!images.is_empty()).then(|| {
                    // A fixed size, so nothing jumps when an image finishes decoding.
                    h_flex()
                        .flex_wrap()
                        .justify_end()
                        .gap_2()
                        .children(images.iter().map(|image| {
                            img(image.clone())
                                .w(px(240.))
                                .h(px(160.))
                                .object_fit(ObjectFit::Contain)
                        }))
                }))
                .children((!text.is_empty()).then(|| {
                    div()
                        .max_w(px(620.))
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(theme.secondary)
                        .child(text.clone())
                }))
                .into_any_element(),
            Item::Assistant(text) => {
                let shown = self.reveals.get(&ix).map_or(text.as_str(), Reveal::shown);
                let state = self
                    .markdown
                    .entry(ix)
                    .or_insert_with(|| cx.new(|cx| TextViewState::markdown(shown, cx)));
                row.child(TextView::new(state).selectable(true).stream_fade(true))
                    .into_any_element()
            }
            Item::Tool {
                name,
                summary,
                output,
                patch,
                status,
            } => {
                let mark = match status {
                    ToolStatus::Running => "…",
                    ToolStatus::Done => "✓",
                    ToolStatus::Failed => "✗",
                };
                let expanded = self.expanded_tools.contains(&ix);
                let diff = self.diffs.get(&ix).cloned().flatten();
                let show_output = expanded && diff.is_none() && !output.is_empty();
                row.text_sm()
                    .text_color(theme.muted_foreground)
                    .child(
                        h_flex()
                            .id(("tool", ix))
                            .gap_2()
                            .cursor_pointer()
                            .child(mark)
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(theme.foreground)
                                    .child(name.clone()),
                            )
                            .child(div().min_w_0().truncate().child(summary.clone()))
                            .children(patch.as_ref().map(|patch| {
                                div()
                                    .flex_none()
                                    .child(format!("+{} −{}", patch.added, patch.removed))
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.expanded_tools.remove(&ix) {
                                    this.expanded_tools.insert(ix);
                                }
                                this.scroller.update(cx, |scroller, cx| {
                                    scroller.remeasure_items(ix..ix + 1, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .children(
                        diff.filter(|_| expanded)
                            .zip(patch.as_ref())
                            .map(|(diff, patch)| {
                                div()
                                    .mt_1()
                                    .h(diff_height(patch))
                                    .rounded_md()
                                    .overflow_hidden()
                                    .border_1()
                                    .border_color(theme.border)
                                    .child(
                                        Diff::new(&diff)
                                            .header_visible(false)
                                            .size_full()
                                            .text_xs(),
                                    )
                            }),
                    )
                    .when(show_output, |row| {
                        row.child(
                            div()
                                .mt_1()
                                .p_2()
                                .rounded_md()
                                .bg(theme.muted)
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .child(output.clone()),
                        )
                    })
                    .into_any_element()
            }
            Item::Notice { text, error } => row
                .text_sm()
                .text_color(if *error {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(text.clone())
                .into_any_element(),
        }
    }

    fn render_dialog(&self, dialog: &Dialog, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child(dialog.title.clone()),
            )
            .when(dialog.typed.is_some(), |pane| {
                pane.child(Textarea::new(&self.answer_input))
            })
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .when(dialog.typed.is_some(), |row| {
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

/// Fits a short diff. A long one scrolls inside its box.
fn diff_height(patch: &Patch) -> Pixels {
    let rows = patch
        .text
        .lines()
        .skip_while(|line| !line.starts_with("@@"))
        .count();
    px(rows.min(24) as f32 * 20. + 12.)
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_answer(window, cx);
        let view = cx.entity();
        let ready = self.phase == Phase::Ready;
        let status = if self.busy { "Working…" } else { "" };

        let paste = view.clone();

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let images = paths
                    .paths()
                    .iter()
                    .map(|path| attachments::read(path))
                    .collect();
                this.attach(images, cx);
            }))
            .child(
                div().flex_1().min_h_0().child(
                    MessageScroller::new("thread", self.scroller.clone(), move |ix, _, cx| {
                        view.update(cx, |this, cx| this.render_item(ix, cx))
                    })
                    .size_full(),
                ),
            )
            .child(
                v_flex()
                    .p_4()
                    .gap_2()
                    .children(
                        self.dialogs
                            .front()
                            .map(|dialog| self.render_dialog(dialog, cx)),
                    )
                    .children((!self.attachments.is_empty()).then(|| {
                        h_flex().flex_wrap().gap_2().children(
                            self.attachments.iter().enumerate().map(|(ix, image)| {
                                h_flex()
                                    .gap_1()
                                    .child(
                                        img(image.clone())
                                            .size(px(56.))
                                            .object_fit(ObjectFit::Contain),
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
                            }),
                        )
                    }))
                    .child(
                        Textarea::new(&self.input)
                            .disabled(self.phase == Phase::Stopped)
                            .on_paste(move |item, _, cx| {
                                let Some(images) = attachments::from_clipboard(item) else {
                                    return false;
                                };
                                paste.update(cx, |this, cx| this.attach(images, cx));
                                true
                            }),
                    )
                    .child(
                        h_flex()
                            .justify_between()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(h_flex().gap_3().child(self.render_model(cx)).child(status))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .when(self.busy, |row| {
                                        row.child(
                                            Button::new("stop").danger().label("Stop").on_click(
                                                cx.listener(|this, _, _, cx| this.stop(cx)),
                                            ),
                                        )
                                    })
                                    .child(Button::new("attach").ghost().label("Attach").on_click(
                                        cx.listener(|this, _, _, cx| this.choose_images(cx)),
                                    ))
                                    .child(
                                        Button::new("send")
                                            .primary()
                                            .label("Send")
                                            .disabled(!ready)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit(window, cx)
                                            })),
                                    ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{App, TestAppContext, base::Root, test::TestWindowExt as _};

    use super::*;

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
        assert_eq!(next()["type"], "get_available_models");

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

        act(&|window, cx| window.input("hello", cx));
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

        act(&|window, cx| window.input("wait", cx));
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
        act(&|window, cx| window.press("cmd-down", cx));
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

        act(&|_, cx| {
            view.update(cx, |view, cx| {
                let png = Image::from_bytes(gpui_kit::ImageFormat::Png, b"\x89PNG".to_vec());
                view.attach(
                    vec![Ok(Arc::new(png)), Err(anyhow::anyhow!("not an image"))],
                    cx,
                );
            })
        });
        act(&|window, cx| window.click("send", cx));
        let prompt = next();
        assert_eq!(prompt["message"], "");
        let image = json!({"type": "image", "data": "iVBORw==", "mimeType": "image/png"});
        assert_eq!(prompt["images"], json!([image]));
        act(&|_, cx| assert!(view.read(cx).attachments.is_empty()));
    }
}

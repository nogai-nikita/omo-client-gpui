//! The window content: one thread, its input box, and its approval prompts.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui_kit::{
    Anchor, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Theme,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
        menu::{DropdownMenu as _, PopupMenuItem},
        message_scroller::{MessageScroller, MessageScrollerState},
        text::{TextView, TextViewState},
        v_flex,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};
use serde_json::{Value, json};

use crate::{
    engine::{Engine, EngineConfig, EngineEvent, Source},
    threads,
    transcript::{Change, Item, ToolStatus, Transcript},
};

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

pub struct ThreadView {
    /// None until the engine opens, and after it stops or is released.
    engine: Option<Engine>,
    requests: HashMap<String, Request>,
    transcript: Transcript,
    scroller: Entity<MessageScrollerState>,
    /// Parsed Markdown, created when a reply first scrolls into view.
    markdown: HashMap<usize, Entity<TextViewState>>,
    expanded_tools: HashSet<usize>,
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
            requests: HashMap::new(),
            transcript: Transcript::default(),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            markdown: HashMap::new(),
            expanded_tools: HashSet::new(),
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
        if let Source::Session { file, .. } = &config.source {
            match threads::preview(file) {
                Ok(entries) => {
                    self.show(Transcript::from_entries(&entries, None), cx);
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
            self.engine = None;
            self._events = Task::ready(());
            self.requests.clear();
            self.dialogs.clear();
            self.late_entries.clear();
            self.preview.clear();
        }
    }

    /// Replaces the thread, keeping the scroll position when nothing changed.
    fn show(&mut self, transcript: Transcript, cx: &mut Context<Self>) {
        let same = transcript.items() == self.transcript.items();
        self.transcript = transcript;
        if !same {
            self.markdown.clear();
            self.expanded_tools.clear();
            let count = self.transcript.items().len();
            self.scroller.update(cx, |scroller, cx| {
                scroller.reset(count, cx);
                scroller.scroll_to_end(cx);
            });
        }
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
        if text.is_empty() || self.phase != Phase::Ready {
            return;
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));

        let mut command = json!({"type": "prompt", "message": text});
        if self.busy {
            command["streamingBehavior"] = json!("steer");
        }
        self.request(command, Request::Prompt(text.clone()));
        self.change(cx, |this| {
            this.transcript.push_sent(text);
            Vec::new()
        });
        self.scroller
            .update(cx, |scroller, cx| scroller.scroll_to_end(cx));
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

    fn receive_record(&mut self, record: &Value) -> Option<Change> {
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
            }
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
            Request::History | Request::Prompt(_) | Request::Abort | Request::SetModel => {}
        }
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
    fn change(&mut self, cx: &mut Context<Self>, update: impl FnOnce(&mut Self) -> Vec<Change>) {
        let known = self.transcript.items().len();
        let changes = update(self);
        let added = self.transcript.items().len() - known;

        // A burst of deltas for one reply becomes one Markdown update.
        let mut appended: HashMap<usize, String> = HashMap::new();
        let mut replaced = HashSet::new();
        for change in changes {
            match change {
                Change::Appended { ix, text } => appended.entry(ix).or_default().push_str(&text),
                Change::Updated(ix) => {
                    replaced.insert(ix);
                }
            }
        }
        for ix in &replaced {
            appended.remove(ix);
            if let (Some(state), Item::Assistant(text)) =
                (self.markdown.get(ix), &self.transcript.items()[*ix])
            {
                state.update(cx, |state, cx| state.set_text(text, cx));
            }
        }
        for (ix, text) in &appended {
            if let Some(state) = self.markdown.get(ix) {
                state.update(cx, |state, cx| state.push_str(text, cx));
            }
        }
        self.scroller.update(cx, |scroller, cx| {
            for ix in replaced
                .into_iter()
                .chain(appended.into_keys())
                .filter(|ix| *ix < known)
            {
                scroller.remeasure_items(ix..ix + 1, cx);
            }
            if added > 0 {
                scroller.append(added, cx);
            }
        });
        cx.notify();
    }

    fn render_item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let row = div().w_full().px_5().py_2();
        match &self.transcript.items()[ix] {
            Item::User(text) => row
                .flex()
                .justify_end()
                .child(
                    div()
                        .max_w(px(620.))
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(theme.secondary)
                        .child(text.clone()),
                )
                .into_any_element(),
            Item::Assistant(text) => {
                let state = self
                    .markdown
                    .entry(ix)
                    .or_insert_with(|| cx.new(|cx| TextViewState::markdown(text, cx)));
                row.child(TextView::new(state).selectable(true))
                    .into_any_element()
            }
            Item::Tool {
                name,
                summary,
                output,
                status,
            } => {
                let mark = match status {
                    ToolStatus::Running => "…",
                    ToolStatus::Done => "✓",
                    ToolStatus::Failed => "✗",
                };
                let expanded = self.expanded_tools.contains(&ix);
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
                    .when(expanded && !output.is_empty(), |row| {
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

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_answer(window, cx);
        let view = cx.entity();
        let ready = self.phase == Phase::Ready;
        let status = if self.busy { "Working…" } else { "" };

        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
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
                    .child(Textarea::new(&self.input).disabled(self.phase == Phase::Stopped))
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
            assert_eq!(
                view.read(cx).transcript.items(),
                [Item::User("hello".into())]
            );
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

        view.update(cx, |view, cx| {
            let model = Model {
                provider: "p".into(),
                id: "m".into(),
                name: "M".into(),
            };
            view.set_model(&model, cx);
        });
        assert_eq!(next()["scope"], "session");
    }
}

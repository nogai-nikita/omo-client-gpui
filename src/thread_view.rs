//! The window content: one thread, its input box, and its approval prompts.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Window,
    component::{
        ActiveTheme as _, Disableable as _, Theme,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{InputEvent, Textarea, TextareaState},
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
    engine::{Engine, EngineConfig, EngineEvent},
    transcript::{Change, Item, ToolStatus, Transcript},
};

/// What a pending command asked for, so its response can be handled.
enum Request {
    State,
    Messages,
    Prompt(String),
    Abort,
}

struct Dialog {
    id: String,
    title: SharedString,
    /// Each button's label and the answer it sends.
    choices: Vec<(SharedString, Value)>,
}

pub struct ThreadView {
    /// None after the engine stops.
    engine: Option<Engine>,
    requests: HashMap<String, Request>,
    transcript: Transcript,
    scroller: Entity<MessageScrollerState>,
    /// Parsed Markdown, created when a reply first scrolls into view.
    markdown: HashMap<usize, Entity<TextViewState>>,
    expanded_tools: HashSet<usize>,
    dialogs: VecDeque<Dialog>,
    input: Entity<TextareaState>,
    session: SharedString,
    busy: bool,
    _events: Task<()>,
    _input_events: Subscription,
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
            session: "Starting…".into(),
            busy: false,
            _events: Task::ready(()),
            _input_events: input_events,
            _appearance: cx.observe_window_appearance(window, |_, window, cx| {
                Theme::sync_system_appearance(Some(window), cx);
            }),
        }
    }

    pub fn start(&mut self, config: &EngineConfig, cx: &mut Context<Self>) {
        match Engine::spawn(config) {
            Ok((engine, events)) => {
                self.engine = Some(engine);
                self._events = cx.spawn(async move |this, cx| {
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
                self.request(json!({"type": "get_state"}), Request::State);
                if config.fork.is_some() {
                    self.request(json!({"type": "get_messages"}), Request::Messages);
                }
            }
            Err(error) => {
                self.session = "Not running".into();
                self.change(cx, |this| {
                    this.transcript.push_notice(format!("{error:#}"), true);
                    Vec::new()
                });
            }
        }
    }

    fn request(&mut self, command: Value, request: Request) {
        if let Some(engine) = &mut self.engine {
            let id = engine.send(command);
            self.requests.insert(id, request);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() || self.engine.is_none() {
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
        self.change(cx, |this| {
            let changes = batch.into_iter().filter_map(|event| match event {
                EngineEvent::Record(record) => this.receive_record(&record),
                EngineEvent::Exited { status, stderr } => {
                    this.engine = None;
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
            "agent_settled" => self.busy = false,
            "model_changed" => self.show_model(&record["model"]),
            "extension_ui_request" => self.receive_ui_request(record),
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
                Request::Messages => "Could not load the history",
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
            Request::Messages => {
                let messages = data["messages"].as_array();
                self.transcript
                    .load(messages.map(Vec::as_slice).unwrap_or_default());
            }
            Request::Prompt(_) | Request::Abort => {}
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
            // Typed answers are not supported yet. Cancelling keeps the turn from hanging.
            Some("input" | "editor") => vec![cancel()],
            _ => return,
        };
        let title = [text("title"), text("message")].join("\n");
        self.dialogs.push_back(Dialog {
            id: text("id"),
            title: title.trim().to_string().into(),
            choices,
        });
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
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let running = self.engine.is_some();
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
                    .child(Textarea::new(&self.input).disabled(!running))
                    .child(
                        h_flex()
                            .justify_between()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(h_flex().gap_3().child(self.session.clone()).child(status))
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
                                            .disabled(!running)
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
        view.update(cx, |view, _| view.engine = Some(engine));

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
    }
}

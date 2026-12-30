//! Checks that the transcript never moves against the reader's intent.
//!
//! The tests follow single lines of text by their pixel, in every frame: a jump that
//! the next frame corrects is still a jump. Each test lists all that fails, so a
//! change shows its whole effect at once.

use std::sync::mpsc;

use base64::{Engine as _, prelude::BASE64_STANDARD};
use gpui_kit::{
    AnyWindowHandle, ScrollDelta, TestAppContext, base::Root, component::text::CaretAffinity,
    point, size, test::TestWindowExt as _,
};

use super::{scroll::Below, *};

const WIDTH: f32 = 900.;
const HEIGHT: f32 = 800.;

/// Room above a reply that is at the top: its padding and the name of its author.
const HEADER: f32 = 70.;

/// The first word of a line, which no other line has, and the line's top.
type Line = (String, f32);
type Event = (&'static str, fn(&mut Rig));

struct Rig<'a> {
    cx: &'a mut TestAppContext,
    window: AnyWindowHandle,
    view: Entity<ThreadView>,
    entries: Vec<Value>,
    /// What the running reply said so far.
    said: String,
    _sent: mpsc::Receiver<String>,
}

/// Paragraphs that each start with a word of their own.
fn prose(name: &str, lines: std::ops::Range<usize>) -> String {
    lines
        .map(|n| format!("{name}-{n:03} is a line that says something about the work.\n\n"))
        .collect()
}

fn answer(name: &str, count: usize) -> Value {
    json!({"role": "assistant", "stopReason": "stop",
        "content": [{"type": "text", "text": prose(name, 0..count)}]})
}

fn asked(text: &str) -> Value {
    json!({"role": "user", "content": [{"type": "text", "text": text}]})
}

impl<'a> Rig<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        cx.update(gpui_kit::init);
        let mut view = None;
        let window = cx.add_window(|window, cx| {
            let thread = cx.new(|cx| ThreadView::new(window, cx));
            view = Some(thread.clone());
            Root::new(thread, window, cx)
        });
        let window = window.into();
        cx.simulate_window_resize(window, size(px(WIDTH), px(HEIGHT)));
        let (engine, sent) = Engine::recording();
        let mut rig = Self {
            cx,
            window,
            view: view.unwrap(),
            entries: Vec::new(),
            said: String::new(),
            _sent: sent,
        };
        rig.update(|view, _| {
            view.session.phase = Phase::Ready;
            view.session.engine = Some(engine);
        });
        rig
    }

    fn update<R>(&mut self, f: impl FnOnce(&mut ThreadView, &mut Context<ThreadView>) -> R) -> R {
        self.view.update(self.cx, f)
    }

    fn window(&mut self, f: impl FnOnce(&mut Window, &mut App)) {
        self.cx
            .update_window(self.window, |_, window, cx| f(window, cx))
            .unwrap();
    }

    /// Opens a thread with these messages, before which there are older ones.
    fn open(&mut self, messages: impl IntoIterator<Item = Value>) {
        for message in messages {
            self.add_entry(message);
        }
        self.load_history();
    }

    fn add_entry(&mut self, mut message: Value) {
        let n = self.entries.len();
        message["timestamp"] = json!(n + 1);
        let parent = n.checked_sub(1).map_or("old".into(), |n| format!("e{n}"));
        self.entries.push(
            json!({"id": format!("e{n}"), "parentId": parent, "type": "message", "message": message}),
        );
    }

    fn load_history(&mut self) {
        let history = json!({"entries": self.entries});
        self.update(|view, cx| view.show_history(&history, cx));
    }

    fn load_older(&mut self, name: &str, count: usize) {
        let older = vec![Item::user("before"), Item::Assistant(prose(name, 0..count))];
        self.update(|view, cx| view.show_older("old", Ok(older), cx));
    }

    fn receive(&mut self, record: Value) {
        self.update(|view, cx| view.receive(vec![EngineEvent::Record(record)], cx));
    }

    fn ask(&mut self) {
        self.update(|view, cx| view.send("do it".into(), Vec::new(), cx));
        self.settle();
    }

    /// The agent starts a reply, or goes on with it.
    fn say(&mut self, text: &str) {
        if self.said.is_empty() {
            self.receive(json!({"type": "agent_start"}));
            self.receive(json!({"type": "message_start", "message": {"role": "assistant"}}));
        }
        self.said.push_str(text);
        self.receive(json!({"type": "message_update", "assistantMessageEvent":
            {"type": "text_delta", "contentIndex": 0, "delta": text}}));
    }

    fn end_reply(&mut self, reason: &str) {
        let text = std::mem::take(&mut self.said);
        self.receive(
            json!({"type": "message_end", "message": {"role": "assistant",
            "stopReason": reason, "content": [{"type": "text", "text": text}]}}),
        );
    }

    fn run_tool(&mut self, id: &str) {
        self.receive(json!({"type": "tool_execution_start", "toolCallId": id,
            "toolName": "read", "args": {"path": "src/main.rs"}}));
        self.receive(json!({"type": "tool_execution_end", "toolCallId": id,
            "result": {"content": [{"type": "text", "text": "done"}]}, "isError": false}));
    }

    /// Draws a frame, and returns the lines in view from top to bottom.
    fn frame(&mut self) -> Vec<Line> {
        let view = self.view.clone();
        let mut lines = Vec::new();
        self.window(|window, cx| {
            window.render_frame(cx);
            let shown = window.find("transcript").bounds();
            let view = view.read(cx);
            for (ix, state) in &view.markdown {
                let Item::Assistant(text) = &view.session.transcript.items()[*ix] else {
                    continue;
                };
                let state = state.read(cx);
                let text_shown = state.bounds().intersect(&shown);
                let at = |y| state.source_offset_for_point(point(text_shown.left(), y));
                let (Some(first), Some(last)) =
                    (at(text_shown.top()), at(text_shown.bottom() - px(1.)))
                else {
                    continue;
                };
                let mut offset = 0;
                for line in text.split_inclusive('\n') {
                    let start = offset;
                    offset += line.len();
                    if offset < first.offset() || start > last.offset() {
                        continue;
                    }
                    let place = state.bounds_for_source_offset(start, CaretAffinity::Downstream);
                    if let (Some(word), Some(place)) = (line.split_whitespace().next(), place)
                        && place.top() >= shown.top()
                        && place.bottom() <= shown.bottom()
                    {
                        lines.push((word.to_owned(), f32::from(place.top() - shown.top())));
                    }
                }
            }
        });
        lines.sort_by(|a, b| a.1.total_cmp(&b.1));
        lines
    }

    /// Draws the state as it is, and then again after each step of waiting work.
    fn frames(&mut self, count: usize) -> Vec<Vec<Line>> {
        let mut frames = vec![self.frame()];
        for _ in 1..count {
            self.cx.run_until_parked();
            self.cx.executor().advance_clock(REVEAL_INTERVAL);
            self.cx.run_until_parked();
            frames.push(self.frame());
        }
        frames
    }

    fn settle(&mut self) -> Vec<Line> {
        self.frames(15).pop().unwrap()
    }

    /// Turns the wheel. Positive distances go up, to older messages.
    fn wheel(&mut self, distance: f32) {
        self.window(|window, cx| {
            let delta = ScrollDelta::Pixels(point(px(0.), px(distance)));
            window.scroll("transcript", delta, cx);
        });
    }

    fn scroll_to(&mut self, word: &str, distance: f32) {
        // Turns around at the end, in case a jump went past the line.
        for distance in [distance, -distance] {
            for _ in 0..60 {
                if top_of(&self.settle_wheel(distance), word).is_some() {
                    return;
                }
            }
        }
        panic!("{word} never came into view");
    }

    fn settle_wheel(&mut self, distance: f32) -> Vec<Line> {
        self.wheel(distance);
        self.frames(2).pop().unwrap()
    }

    fn resize(&mut self, width: f32, height: f32) {
        self.cx
            .simulate_window_resize(self.window, size(px(width), px(height)));
    }

    fn find(&mut self, text: &str) {
        let view = self.view.clone();
        self.window(|window, cx| {
            view.update(cx, |view, cx| view.open_find(window, cx));
            window.render_frame(cx);
            window.input(text, cx);
        });
    }

    /// Lists each frame after the event in which the first line in view is elsewhere.
    fn holds(&mut self, event: impl FnOnce(&mut Self)) -> Result<(), String> {
        let before = self.frame();
        let Some((word, from)) = before.first().cloned() else {
            return Err("no text in view".into());
        };
        event(self);
        for (n, frame) in self.frames(15).iter().enumerate() {
            match top_of(frame, &word) {
                Some(to) if (to - from).abs() <= 1. => {}
                Some(to) => return Err(format!("frame {n}: {word} moved by {}", to - from)),
                None => {
                    let now = frame.first().map(|line| &line.0);
                    return Err(format!(
                        "frame {n}: {word} left the view, which shows {now:?}"
                    ));
                }
            }
        }
        Ok(())
    }
}

fn top_of(lines: &[Line], word: &str) -> Option<f32> {
    Some(lines.iter().find(|(other, _)| other == word)?.1)
}

/// How far the lines that both frames show moved down. None if they share no line.
fn moved(before: &[Line], after: &[Line]) -> Option<f32> {
    before
        .iter()
        .find_map(|(word, from)| Some(top_of(after, word)? - from))
}

fn report(failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

const PLACES: [Event; 5] = [
    ("in a long reply", |rig| {
        rig.open([answer("a", 10), answer("mid", 120), answer("z", 40)]);
        rig.settle();
        rig.scroll_to("mid-060", 300.);
    }),
    ("at the very top", |rig| {
        rig.open([answer("a", 60)]);
        rig.settle();
        rig.scroll_to("a-000", 300.);
        rig.settle_wheel(500.);
    }),
    ("just above the end", |rig| {
        rig.open([answer("a", 60)]);
        rig.settle();
        rig.scroll_to("a-059", -300.);
        rig.settle_wheel(-5000.);
        rig.settle_wheel(40.);
    }),
    ("at a match", |rig| {
        rig.open([answer("a", 10), answer("mid", 120), answer("z", 40)]);
        rig.settle();
        rig.find("mid-070");
        rig.settle();
    }),
    ("at a reply that stopped the view", |rig| {
        rig.open([answer("a", 10)]);
        rig.settle();
        rig.say(&prose("long", 0..60));
        rig.settle();
    }),
];

const EVENTS: [Event; 16] = [
    ("a tool shows an image", |rig| {
        rig.receive(json!({"type": "tool_execution_start", "toolCallId": "i",
            "toolName": "read", "args": {"path": "logo.png"}}));
        let data = BASE64_STANDARD.encode(include_bytes!("../../assets/logo.png"));
        rig.receive(
            json!({"type": "tool_execution_end", "toolCallId": "i", "isError": false,
            "result": {"content": [{"type": "image", "data": data, "mimeType": "image/png"}]}}),
        );
    }),
    ("short older messages load", |rig| rig.load_older("old", 3)),
    ("long older messages load", |rig| rig.load_older("old", 120)),
    ("a reply streams", |rig| rig.say(&prose("live", 0..30))),
    ("a reply ends", |rig| {
        rig.say(&prose("live", 0..3));
        rig.end_reply("stop");
        rig.receive(json!({"type": "agent_settled"}));
    }),
    ("a note ends", |rig| {
        rig.say(&prose("live", 0..3));
        rig.end_reply("toolUse");
    }),
    ("a tool runs", |rig| rig.run_tool("t")),
    ("a request fails", |rig| {
        rig.say("live ");
        rig.end_reply("error");
    }),
    ("a question comes", |rig| {
        rig.receive(
            json!({"type": "extension_ui_request", "id": "d", "method": "select",
            "title": "Allow it?", "options": ["Yes", "No"]}),
        );
    }),
    ("you steer the agent", |rig| {
        rig.receive(json!({"type": "agent_start"}));
        rig.update(|view, cx| view.send("use tabs".into(), Vec::new(), cx));
    }),
    ("the window gets narrow", |rig| rig.resize(420., HEIGHT)),
    ("the window gets wide", |rig| rig.resize(1300., HEIGHT)),
    ("the window gets low", |rig| rig.resize(WIDTH, 600.)),
    ("the window gets high", |rig| rig.resize(WIDTH, 830.)),
    ("the text gets bigger", |rig| {
        let view = rig.view.clone();
        rig.window(|window, cx| {
            let mut layout = Layout::get(cx);
            layout.size = 22;
            cx.set_global(layout);
            window.set_rem_size(px(layout.rem()));
            view.update(cx, |view, cx| view.layout_changed(cx));
        });
    }),
    ("the history comes again with a new reply", |rig| {
        if !rig.said.is_empty() {
            let said = json!({"role": "assistant", "stopReason": "stop",
                "content": [{"type": "text", "text": rig.said}]});
            rig.add_entry(said);
        }
        rig.add_entry(answer("later", 5));
        rig.load_history();
    }),
];

fn check_place(cx: &mut TestAppContext, (place, go): Event) {
    let mut failures = Vec::new();
    for (what, event) in EVENTS {
        let mut rig = Rig::new(cx);
        go(&mut rig);
        if let Err(error) = rig.holds(event) {
            failures.push(format!("{place}, {what}: {error}"));
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn nothing_moves_the_line_you_read_in_a_long_reply(cx: &mut TestAppContext) {
    check_place(cx, PLACES[0]);
}

#[gpui_kit::test]
fn nothing_moves_the_line_you_read_at_the_top(cx: &mut TestAppContext) {
    check_place(cx, PLACES[1]);
}

#[gpui_kit::test]
fn nothing_moves_the_line_you_read_near_the_end(cx: &mut TestAppContext) {
    check_place(cx, PLACES[2]);
}

#[gpui_kit::test]
fn nothing_moves_the_line_you_read_at_a_match(cx: &mut TestAppContext) {
    check_place(cx, PLACES[3]);
}

#[gpui_kit::test]
fn nothing_moves_the_line_you_read_at_a_stopped_reply(cx: &mut TestAppContext) {
    check_place(cx, PLACES[4]);
}

#[gpui_kit::test]
fn a_table_with_code_stays_when_older_messages_load(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    let table = "| `eval` | code |\n|---|---|\n| `read` | files |\n\n";
    let mut message = answer("a", 60);
    message["content"][0]["text"] = json!(format!("{table}{}", prose("a", 0..60)));
    rig.open([message]);
    rig.settle();
    rig.scroll_to("a-000", 300.);
    rig.settle_wheel(500.);
    rig.holds(|rig| rig.load_older("old", 3)).unwrap();
}

#[gpui_kit::test]
fn a_header_that_goes_above_the_line_moves_nothing(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    for down in (20..160).step_by(20) {
        let mut rig = Rig::new(cx);
        let mut message = answer("a", 60);
        let note = json!({"type": "thinking", "thinking": "note"});
        message["content"].as_array_mut().unwrap().insert(0, note);
        rig.open([message]);
        rig.settle();
        rig.scroll_to("a-000", 300.);
        rig.settle_wheel(500.);
        rig.settle_wheel(-(down as f32));
        if let Err(error) = rig.holds(|rig| rig.load_older("old", 3)) {
            failures.push(format!("{down} below the top: {error}"));
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn an_image_that_loads_above_moves_nothing(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    let logo = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/logo.png");
    for at in [0, 15, 30] {
        let mut rig = Rig::new(cx);
        let mut message = answer("pic", 0);
        let (before, after) = (prose("pic", 0..at), prose("pic", at..60));
        message["content"][0]["text"] = json!(format!("{before}![logo]({logo})\n\n{after}"));
        rig.open([message, asked("next"), answer("z", 40)]);
        let mut last = rig.settle();
        for turn in 0..40 {
            rig.wheel(150.);
            for (n, next) in rig.frames(3).into_iter().enumerate() {
                let most = if n == 0 { 150. } else { 0. };
                let by = moved(&last, &next);
                if !last.is_empty()
                    && !next.is_empty()
                    && by.is_none_or(|by| by < -1. || by > most + 1.)
                {
                    failures.push(format!(
                        "image at {at}, turn {turn}, frame {n}: moved {by:?}, {:?} to {:?}",
                        last.first(),
                        next.first()
                    ));
                }
                last = next;
            }
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn the_wheel_moves_text_by_its_distance(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    for (name, older) in [("short", 8), ("long", 120)] {
        for distance in [40., 150., 390.] {
            let mut rig = Rig::new(cx);
            rig.open([answer("new", 60)]);
            rig.settle();
            rig.scroll_to("new-000", 300.);
            rig.settle_wheel(500.);
            rig.load_older(name, older);
            let mut last = rig.frame();
            for turn in 0..40 {
                rig.wheel(distance);
                for (n, next) in rig.frames(3).into_iter().enumerate() {
                    let most = if n == 0 { distance } else { 0. };
                    match moved(&last, &next) {
                        Some(by) if by >= -1. && by <= most + 1. => {}
                        by => failures.push(format!(
                            "{name}, wheel {distance}, turn {turn}, frame {n}: moved {by:?}, from {:?} to {:?}",
                            last.first(),
                            next.first()
                        )),
                    }
                    last = next;
                }
            }
            let first = format!("{name}-000");
            if top_of(&last, &first).is_none() && older * 40 < distance as usize * 40 {
                failures.push(format!("{name}, wheel {distance}: never reached {first}"));
            }
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn live_work_stays_in_view_at_the_end(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.open([answer("a", 30), answer("b", 2)]);
    let mut failures = Vec::new();
    if top_of(&rig.settle(), "b-001").is_none() {
        failures.push("the thread did not open at its end".into());
    }
    for n in 0..12 {
        rig.run_tool(&format!("t{n}"));
        let name = format!("n{n}");
        rig.say(&prose(&name, 0..2));
        for (at, frame) in rig.frames(12).iter().enumerate().skip(10) {
            if top_of(frame, &format!("{name}-001")).is_none() {
                failures.push(format!("note {n}, frame {at}: out of view"));
            }
        }
        rig.end_reply("toolUse");
    }
    report(failures);
}

/// Bursts of a reply that gets longer than the view.
const BURSTS: [(&str, usize); 3] = [("lines", 1), ("bursts", 10), ("one piece", 80)];

#[gpui_kit::test]
fn a_long_reply_stops_with_its_first_line_at_the_top(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    for (how, burst) in BURSTS {
        let mut rig = Rig::new(cx);
        rig.open([answer("a", 30)]);
        rig.ask();
        let mut seen = false;
        for start in (0..80).step_by(burst) {
            rig.say(&prose("long", start..start + burst));
            for (n, frame) in rig.frames(6).iter().enumerate() {
                let top = top_of(frame, "long-000");
                seen |= top.is_some();
                if seen && top.is_none() {
                    failures.push(format!(
                        "{how}, line {start}, frame {n}: the first line is gone"
                    ));
                }
            }
        }
        rig.end_reply("stop");
        let frame = rig.settle();
        match top_of(&frame, "long-000") {
            Some(top) if top <= HEADER => {}
            top => failures.push(format!("{how}: the first line ended at {top:?}")),
        }
        failures.truncate(12);
    }
    report(failures);
}

#[gpui_kit::test]
fn the_view_stays_stopped_until_you_return(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.open([answer("a", 10)]);
    rig.settle();
    rig.say(&prose("long", 0..60));
    rig.settle();
    let mut failures = Vec::new();
    if top_of(&rig.frame(), "long-000").is_none() {
        failures.push("the reply did not stop the view".into());
    }
    let later: [Event; 4] = [
        ("the note ends", |rig| rig.end_reply("toolUse")),
        ("tools run", |rig| {
            (0..20).for_each(|n| rig.run_tool(&format!("t{n}")))
        }),
        ("another reply comes", |rig| rig.say(&prose("next", 0..60))),
        ("the turn ends", |rig| {
            rig.end_reply("stop");
            rig.receive(json!({"type": "agent_settled"}));
        }),
    ];
    for (what, event) in later {
        if let Err(error) = rig.holds(event) {
            failures.push(format!("{what}: {error}"));
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn your_actions_stop_the_view(cx: &mut TestAppContext) {
    let actions: [Event; 4] = [
        ("scroll up", |rig| rig.wheel(60.)),
        ("select text", |rig| {
            let lines = rig.frame();
            let top = lines[2].1;
            rig.window(|window, cx| {
                let origin = window.find("transcript").bounds().origin;
                let from = origin + point(px(40.), px(top + 8.));
                window.drag(from, from + point(px(150.), px(0.)), cx);
            });
        }),
        ("search", |rig| rig.find("a-020")),
        ("open a step", |rig| {
            rig.window(|window, cx| window.click(("activity", 3_usize), cx));
        }),
    ];
    let mut failures = Vec::new();
    for (what, action) in actions {
        let mut rig = Rig::new(cx);
        rig.open([answer("a", 40)]);
        rig.ask();
        rig.run_tool("t");
        rig.say(&prose("live", 0..2));
        rig.settle();
        action(&mut rig);
        rig.settle();
        if let Err(error) = rig.holds(|rig| rig.say(&prose("live", 2..12))) {
            failures.push(format!("{what}: {error}"));
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn a_new_task_returns_to_live_work(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.open([answer("a", 120)]);
    rig.settle();
    rig.scroll_to("a-030", 300.);
    rig.update(|view, cx| view.send("next task".into(), Vec::new(), cx));
    rig.say(&prose("live", 0..2));
    assert!(top_of(&rig.settle(), "live-001").is_some());
}

#[gpui_kit::test]
fn a_reply_you_went_past_does_not_come_back(cx: &mut TestAppContext) {
    let returns: [Event; 2] = [
        ("scroll down", |rig| rig.wheel(-9000.)),
        ("button", |rig| {
            rig.window(|window, cx| window.click("jump", cx))
        }),
    ];
    let before: [Event; 2] = [
        ("reply", |rig| rig.end_reply("stop")),
        ("reply and a step", |rig| {
            rig.end_reply("toolUse");
            rig.run_tool("t");
        }),
    ];
    let after: [Event; 3] = [
        ("nothing", |_| {}),
        ("a step", |rig| rig.run_tool("u")),
        ("your next message", |rig| {
            rig.receive(json!({"type": "agent_settled"}));
            rig.update(|view, cx| view.send("next".into(), Vec::new(), cx));
        }),
    ];
    let mut failures = Vec::new();
    for (first, start) in before {
        for (how, go) in returns {
            for (what, event) in after {
                let mut rig = Rig::new(cx);
                rig.open([answer("a", 10)]);
                rig.ask();
                for n in 0..12 {
                    rig.say(&prose("long", n * 5..n * 5 + 5));
                    rig.frames(4);
                }
                start(&mut rig);
                rig.settle();
                go(&mut rig);
                let mut frames = rig.frames(5);
                event(&mut rig);
                frames.extend(rig.frames(10));
                let lost = |frame: &Vec<Line>| top_of(frame, "long-059").is_none();
                if let Some(n) = frames.iter().position(lost) {
                    failures.push(format!(
                        "{first}, {how}, {what}: frame {n} starts with {:?}",
                        frames[n].first()
                    ));
                }
            }
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn a_thread_opens_where_reading_starts(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    let mut check = |what: &str, busy: bool, messages: Vec<Value>, word: &str, most: f32| {
        let mut rig = Rig::new(cx);
        rig.update(|view, _| view.session.busy = busy);
        rig.open(messages);
        for (n, frame) in rig.frames(8).iter().enumerate() {
            // Long Markdown shows nothing until it is parsed.
            if n == 0 && frame.is_empty() {
                continue;
            }
            match top_of(frame, word) {
                Some(top) if top <= most => {}
                top => failures.push(format!(
                    "{what}, frame {n}: {word} is at {top:?}, and the view starts with {:?}",
                    frame.first()
                )),
            }
        }
    };
    let ask = || asked("do it");
    check(
        "long answer",
        false,
        vec![answer("a", 40), ask(), answer("long", 40)],
        "long-000",
        HEADER,
    );
    check(
        "very long answer",
        false,
        vec![answer("a", 40), ask(), answer("long", 150)],
        "long-000",
        HEADER,
    );
    check(
        "short answer",
        false,
        vec![answer("a", 40), ask(), answer("b", 3)],
        "b-002",
        HEIGHT,
    );
    check(
        "still at work",
        true,
        vec![answer("a", 40), ask(), answer("long", 40)],
        "long-039",
        HEIGHT,
    );
    let failed =
        json!({"role": "assistant", "content": [], "stopReason": "error", "errorMessage": "no"});
    check(
        "failed turn",
        false,
        vec![answer("long", 40), ask(), failed],
        "long-039",
        HEIGHT,
    );
    report(failures);
}

#[gpui_kit::test]
fn a_match_in_a_long_reply_is_in_view(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    for word in ["mid-003", "mid-070", "mid-118"] {
        let mut rig = Rig::new(cx);
        rig.open([answer("a", 10), answer("mid", 120), answer("z", 40)]);
        rig.settle();
        rig.find(word);
        let frame = rig.settle();
        if top_of(&frame, word).is_none() {
            failures.push(format!("{word}: the view starts with {:?}", frame.first()));
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn a_step_stays_under_the_pointer(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    for (place, after) in [("at the end", 1), ("further up", 40)] {
        let mut rig = Rig::new(cx);
        rig.open([answer("a", 40)]);
        rig.ask();
        for n in 0..12 {
            rig.run_tool(&format!("t{n}"));
        }
        rig.say(&prose("z", 0..after));
        rig.end_reply("stop");
        rig.settle();
        let id = ("activity", 3_usize);
        for _ in 0..100 {
            let mut shown = false;
            rig.window(|window, _| {
                let view = window.find("transcript").bounds();
                shown = window.try_find(id).is_some_and(|row| {
                    row.bounds().top() > view.top() + px(150.)
                        && row.bounds().bottom() < view.bottom()
                });
            });
            if shown {
                break;
            }
            rig.settle_wheel(100.);
        }
        for what in ["open", "close", "open again"] {
            let top = |rig: &mut Rig| {
                let mut top = 0.;
                rig.window(|window, _| top = f32::from(window.find(id).bounds().top()));
                top
            };
            let before = top(&mut rig);
            rig.window(|window, cx| window.click(id, cx));
            for n in 0..6 {
                rig.frames(2);
                let by = top(&mut rig) - before;
                if by.abs() > 1. {
                    failures.push(format!("{place}, {what}, frame {n}: moved by {by}"));
                    break;
                }
            }
        }
    }
    report(failures);
}

#[gpui_kit::test]
fn only_your_return_resumes_following(cx: &mut TestAppContext) {
    let mut failures = Vec::new();

    let mut rig = Rig::new(cx);
    rig.open([answer("a", 10)]);
    rig.settle();
    rig.say(&prose("long", 0..60));
    rig.settle();
    rig.settle_wheel(-9000.);
    rig.settle_wheel(-9000.);
    for n in 6..9 {
        rig.say(&prose("long", n * 10..n * 10 + 10));
        let last = format!("long-{:03}", n * 10 + 9);
        let frame = rig.settle();
        if top_of(&frame, &last).is_none() {
            failures.push(format!(
                "after your return, {last} is out of view, which shows {:?} to {:?}",
                frame.first(),
                frame.last()
            ));
        }
    }

    let mut rig = Rig::new(cx);
    rig.open([answer("a", 60)]);
    rig.settle();
    rig.settle_wheel(-9000.);
    rig.settle_wheel(30.);
    rig.resize(WIDTH, 850.);
    rig.settle();
    if let Err(error) = rig.holds(|rig| rig.say(&prose("live", 0..10))) {
        failures.push(format!("a higher window made it follow: {error}"));
    }
    report(failures);
}

#[gpui_kit::test]
fn the_button_tells_what_is_below_and_goes_there(cx: &mut TestAppContext) {
    let mut failures = Vec::new();
    let mut check = |what: &str, event: fn(&mut Rig), below: Below, word: &str, most: f32| {
        let mut rig = Rig::new(cx);
        rig.open([answer("a", 120)]);
        rig.settle();
        rig.scroll_to("a-030", -300.);
        if let Err(error) = rig.holds(event) {
            failures.push(format!("{what}: {error}"));
        }
        let shown = rig.update(|view, _| view.scroll.below);
        if shown != below {
            failures.push(format!("{what}: the button says {shown:?}"));
        }
        rig.window(|window, cx| window.click("jump", cx));
        let frame = rig.settle();
        if top_of(&frame, word).is_none_or(|top| top > most) {
            failures.push(format!("{what}: the button led to {:?}", frame.first()));
        }
    };
    check("nothing new", |_| {}, Below::More, "a-119", HEIGHT);
    let tools: fn(&mut Rig) = |rig| {
        rig.say(&prose("note", 0..2));
        rig.end_reply("toolUse");
        rig.run_tool("t");
    };
    check("steps", tools, Below::More, "note-001", HEIGHT);
    let long: fn(&mut Rig) = |rig| {
        rig.say(&prose("new", 0..60));
        rig.end_reply("stop");
    };
    check("a long reply", long, Below::Reply, "new-000", HEADER);
    let short: fn(&mut Rig) = |rig| {
        rig.say(&prose("new", 0..3));
        rig.end_reply("stop");
    };
    check("a short reply", short, Below::Reply, "new-002", HEIGHT);
    let failed: fn(&mut Rig) = |rig| {
        rig.say(&prose("new", 0..3));
        rig.end_reply("error");
    };
    check("a failure", failed, Below::Problem, "new-002", HEIGHT);
    report(failures);
}

#[gpui_kit::test]
fn the_button_resumes_following(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.open([answer("a", 10)]);
    rig.ask();
    rig.say(&prose("long", 0..60));
    rig.settle();
    rig.window(|window, cx| window.click("jump", cx));
    rig.say(&prose("long", 60..90));
    assert!(top_of(&rig.settle(), "long-089").is_some());
    assert_eq!(rig.update(|view, _| view.scroll.below), Below::Nothing);
}

#[gpui_kit::test]
fn a_thread_that_was_unloaded_opens_where_you_left_it(cx: &mut TestAppContext) {
    let thread = || [answer("a", 10), answer("mid", 120), answer("z", 40)];
    let mut rig = Rig::new(cx);
    rig.open(thread());
    rig.settle();
    rig.scroll_to("mid-060", 300.);
    let (word, from) = rig.frame()[0].clone();
    let place = rig.update(|view, _| view.place()).unwrap();

    let mut rig = Rig::new(cx);
    rig.update(|view, _| view.resume(place));
    rig.open(thread());
    for (n, frame) in rig.frames(8).iter().enumerate() {
        // Long Markdown shows nothing until it is parsed.
        if n == 0 && frame.iter().all(|(word, _)| !word.starts_with("mid")) {
            continue;
        }
        let to = top_of(frame, &word);
        assert!(
            to.is_some_and(|to| (to - from).abs() <= 1.),
            "frame {n}: {word} went from {from} to {to:?}"
        );
    }
}

#[gpui_kit::test]
fn a_late_match_moves_only_who_waits_for_it(cx: &mut TestAppContext) {
    let mut rig = Rig::new(cx);
    rig.open([answer("a", 120)]);
    rig.settle();
    rig.find("old-050");
    rig.settle();
    rig.load_older("old", 100);
    assert!(top_of(&rig.settle(), "old-050").is_some());

    let mut rig = Rig::new(cx);
    rig.open([answer("a", 120)]);
    rig.settle();
    rig.find("old-050");
    rig.settle_wheel(-200.);
    rig.settle();
    rig.holds(|rig| rig.load_older("old", 100)).unwrap();
}

/// Small and good enough to pick test steps ; the seed makes a failure repeat.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % sides
    }
}

fn play(cx: &mut TestAppContext, seed: u64) -> Result<(), String> {
    let mut dice = Dice(seed);
    let mut rig = Rig::new(cx);
    rig.open([answer("a", 50), answer("b", 120), answer("c", 30)]);
    rig.settle();
    rig.scroll_to("b-090", 300.);
    let mut steps = Vec::new();
    for turn in 0..25 {
        let fail =
            |steps: &[String], error| Err(format!("seed {seed}: {}: {error}", steps.join(" > ")));
        if dice.roll(2) == 0 {
            let distance = [-120., -60., 60., 150., 350.][dice.roll(5)];
            steps.push(format!("wheel {distance}"));
            let mut last = rig.frame();
            rig.wheel(distance);
            for (n, next) in rig.frames(3).into_iter().enumerate() {
                let (least, most) = match n {
                    0 => (f32::min(distance, 0.), f32::max(distance, 0.)),
                    _ => (0., 0.),
                };
                match moved(&last, &next) {
                    Some(by) if by >= least - 1. && by <= most + 1. => {}
                    by => return fail(&steps, format!("frame {n} moved {by:?}")),
                }
                last = next;
            }
            continue;
        }
        let (what, held) = match dice.roll(6) {
            0 => {
                let name = format!("old{turn}");
                let count = [2, 30, 120][dice.roll(3)];
                (
                    "older messages load",
                    rig.holds(|rig| rig.load_older(&name, count)),
                )
            }
            1 => (
                "a reply streams",
                rig.holds(|rig| rig.say(&prose(&format!("s{turn}"), 0..15))),
            ),
            2 if !rig.said.is_empty() => {
                ("the reply ends", rig.holds(|rig| rig.end_reply("toolUse")))
            }
            3 => (
                "a tool runs",
                rig.holds(|rig| rig.run_tool(&format!("t{turn}"))),
            ),
            4 => {
                let width = [500., 900., 1200.][dice.roll(3)];
                (
                    "the width changes",
                    rig.holds(|rig| rig.resize(width, HEIGHT)),
                )
            }
            _ => {
                let height = [650., 800., 900.][dice.roll(3)];
                (
                    "the height changes",
                    rig.holds(|rig| rig.resize(WIDTH, height)),
                )
            }
        };
        steps.push(what.into());
        if let Err(error) = held {
            return fail(&steps, error);
        }
    }
    Ok(())
}

#[gpui_kit::test]
fn random_sequences_keep_the_line_you_read(cx: &mut TestAppContext) {
    report((0..12).filter_map(|seed| play(cx, seed).err()).collect());
}

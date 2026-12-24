//! Turns engine records into the list of items a thread shows.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use gpui_kit::Image;
use serde_json::Value;

use crate::attachments;

/// Tool output beyond this many characters keeps only its end.
const MAX_OUTPUT_CHARS: usize = 4000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToolStatus {
    Running,
    Done,
    Failed,
}

/// What an edit changed, as a unified diff.
#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub text: String,
    pub added: usize,
    pub removed: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// Earlier messages exist. They end at the entry with this id.
    Older(String),
    User {
        text: String,
        images: Vec<Arc<Image>>,
    },
    Assistant(String),
    Tool {
        name: String,
        summary: String,
        output: String,
        patch: Option<Patch>,
        status: ToolStatus,
    },
    Notice {
        text: String,
        error: bool,
    },
}

impl Patch {
    fn new(text: &str) -> Self {
        // The lines before the first hunk name the files.
        let lines = || text.lines().skip_while(|line| !line.starts_with("@@"));
        Self {
            text: text.into(),
            added: lines().filter(|line| line.starts_with('+')).count(),
            removed: lines().filter(|line| line.starts_with('-')).count(),
        }
    }
}

#[cfg(test)]
impl Item {
    pub fn user(text: &str) -> Self {
        Self::User {
            text: text.into(),
            images: Vec::new(),
        }
    }
}

/// A change to an existing item. New items show up as a longer list.
#[derive(Debug, PartialEq)]
pub enum Change {
    Appended { ix: usize, text: String },
    Updated(usize),
}

#[derive(Default)]
pub struct Transcript {
    items: Vec<Item>,
    /// Items of the message being streamed, by content index.
    streaming: HashMap<u64, usize>,
    /// Tool items by call id.
    tools: HashMap<String, usize>,
    /// Sent messages that are shown already but not yet echoed by the engine.
    unconfirmed: VecDeque<String>,
}

impl Transcript {
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// Shows a sent message right away instead of waiting for the engine.
    pub fn push_sent(&mut self, text: String, images: Vec<Arc<Image>>) {
        self.unconfirmed.push_back(text.clone());
        self.items.push(Item::User { text, images });
    }

    /// Forgets a sent message the engine refused, so a later echo is not matched to it.
    pub fn refuse_sent(&mut self, text: &str) {
        self.take_unconfirmed(text);
    }

    pub fn push_notice(&mut self, text: impl Into<String>, error: bool) {
        self.items.push(Item::Notice {
            text: text.into(),
            error,
        });
    }

    /// Builds the thread that ends at `leaf`. Stored entries form a tree, because
    /// an edited message starts a new branch.
    pub fn from_entries(entries: &[Value], leaf: Option<&str>) -> Self {
        let id = |entry: &Value, key: &str| entry[key].as_str().map(str::to_string);
        let by_id: HashMap<_, _> = entries
            .iter()
            .filter_map(|entry| Some((id(entry, "id")?, entry)))
            .collect();
        let mut next = leaf
            .map(str::to_string)
            .or_else(|| id(entries.last()?, "id"));
        let mut branch = Vec::new();
        while let Some(entry) = next.and_then(|id| by_id.get(&id)) {
            branch.push(*entry);
            next = id(entry, "parentId");
        }
        let mut thread = Self::default();
        if branch
            .last()
            .is_some_and(|oldest| oldest["parentId"].is_string())
        {
            // Start at a message, so a tool call is never apart from its result.
            let starts = |entry: &Value| {
                matches!(
                    entry["message"]["role"].as_str(),
                    Some("user" | "assistant")
                )
            };
            while branch.len() > 1 && branch.last().is_some_and(|entry| !starts(entry)) {
                branch.pop();
            }
            let older = branch.last().and_then(|oldest| id(oldest, "parentId"));
            thread.items.extend(older.map(Item::Older));
        }
        for entry in branch.into_iter().rev() {
            match entry["type"].as_str() {
                Some("message") => thread.load(std::slice::from_ref(&entry["message"])),
                Some("custom_message") if entry["display"] == true => {
                    thread.push_notice(text_of(entry), false);
                }
                Some("compaction") => thread.push_notice("The agent compacted its context.", false),
                _ => {}
            }
        }
        thread
    }

    /// Whether `other` shows nothing that is missing here.
    pub fn contains(&self, other: &Self) -> bool {
        let shown = match other.items.as_slice() {
            [Item::Older(_), shown @ ..] => shown,
            shown => shown,
        };
        self.items.ends_with(shown)
    }

    pub fn into_items(self) -> Vec<Item> {
        self.items
    }

    /// Puts earlier items in place of the [`Item::Older`] at the start.
    pub fn prepend(&mut self, older: Vec<Item>) {
        let indexes = self.streaming.values_mut().chain(self.tools.values_mut());
        for ix in indexes {
            *ix = *ix + older.len() - 1;
        }
        self.items.splice(..1, older);
    }

    /// Adds the messages of a stored session.
    fn load(&mut self, messages: &[Value]) {
        for message in messages {
            match message["role"].as_str() {
                Some("assistant") => {
                    self.finish_assistant(message);
                    for block in blocks(message, "toolCall") {
                        self.start_tool(&block["id"], &block["name"], &block["arguments"]);
                    }
                }
                Some("toolResult") => {
                    self.finish_tool(&message["toolCallId"], message, &message["isError"]);
                }
                _ => self.start_message(message),
            }
        }
    }

    pub fn apply(&mut self, record: &Value) -> Option<Change> {
        match record["type"].as_str()? {
            "message_start" => {
                self.start_message(&record["message"]);
                None
            }
            "message_update" => self.stream(&record["assistantMessageEvent"]),
            "message_end" if record["message"]["role"] == "assistant" => {
                self.finish_assistant(&record["message"])
            }
            "tool_execution_start" => {
                self.start_tool(&record["toolCallId"], &record["toolName"], &record["args"]);
                None
            }
            "tool_execution_update" => {
                let ix = *self.tools.get(record["toolCallId"].as_str()?)?;
                let Item::Tool { output, .. } = &mut self.items[ix] else {
                    return None;
                };
                *output = tail(&text_of(&record["partialResult"]));
                Some(Change::Updated(ix))
            }
            "tool_execution_end" => {
                self.finish_tool(&record["toolCallId"], &record["result"], &record["isError"])
            }
            _ => None,
        }
    }

    fn start_message(&mut self, message: &Value) {
        match message["role"].as_str() {
            Some("assistant") => self.streaming.clear(),
            Some("user") => {
                let text = text_of(message);
                let images: Vec<_> = blocks(message, "image")
                    .filter_map(attachments::decode)
                    .collect();
                let empty = text.is_empty() && images.is_empty();
                if !self.take_unconfirmed(&text) && !empty {
                    self.items.push(Item::User { text, images });
                }
            }
            Some("custom") if message["display"] == true => {
                let text = text_of(message);
                if !text.is_empty() {
                    self.push_notice(text, false);
                }
            }
            _ => {}
        }
    }

    fn stream(&mut self, event: &Value) -> Option<Change> {
        if event["type"] != "text_delta" {
            return None;
        }
        let delta = event["delta"].as_str().filter(|delta| !delta.is_empty())?;
        let index = event["contentIndex"].as_u64()?;
        let Some(&ix) = self.streaming.get(&index) else {
            self.streaming.insert(index, self.items.len());
            self.items.push(Item::Assistant(delta.into()));
            return None;
        };
        let Item::Assistant(text) = &mut self.items[ix] else {
            return None;
        };
        text.push_str(delta);
        Some(Change::Appended {
            ix,
            text: delta.into(),
        })
    }

    /// Reconciles streamed text with the finished message, which is authoritative.
    fn finish_assistant(&mut self, message: &Value) -> Option<Change> {
        let streamed = std::mem::take(&mut self.streaming);
        let mut change = None;
        for (index, block) in message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(text) = block["text"].as_str().filter(|_| block["type"] == "text") else {
                continue;
            };
            match streamed.get(&(index as u64)) {
                Some(&ix) if self.items[ix] != Item::Assistant(text.into()) => {
                    self.items[ix] = Item::Assistant(text.into());
                    change = Some(Change::Updated(ix));
                }
                Some(_) => {}
                None if text.trim().is_empty() => {}
                None => self.items.push(Item::Assistant(text.into())),
            }
        }
        match message["stopReason"].as_str() {
            Some("error") => {
                let reason = message["errorMessage"]
                    .as_str()
                    .unwrap_or("The model request failed.");
                self.push_notice(reason, true);
            }
            Some("aborted") => self.push_notice("Stopped", false),
            _ => {}
        }
        change
    }

    fn start_tool(&mut self, id: &Value, name: &Value, args: &Value) {
        let Some(id) = id.as_str() else { return };
        if self.tools.contains_key(id) {
            return;
        }
        self.tools.insert(id.into(), self.items.len());
        self.items.push(Item::Tool {
            name: name.as_str().unwrap_or("tool").into(),
            summary: summarize(args),
            output: String::new(),
            patch: None,
            status: ToolStatus::Running,
        });
    }

    fn finish_tool(&mut self, id: &Value, result: &Value, is_error: &Value) -> Option<Change> {
        let ix = *self.tools.get(id.as_str()?)?;
        let Item::Tool {
            output,
            patch,
            status,
            ..
        } = &mut self.items[ix]
        else {
            return None;
        };
        *output = tail(&text_of(result));
        *patch = result["details"]["patch"].as_str().map(Patch::new);
        *status = if *is_error == true {
            ToolStatus::Failed
        } else {
            ToolStatus::Done
        };
        Some(Change::Updated(ix))
    }

    fn take_unconfirmed(&mut self, text: &str) -> bool {
        let found = self.unconfirmed.iter().position(|sent| sent == text);
        found.and_then(|ix| self.unconfirmed.remove(ix)).is_some()
    }
}

fn blocks<'a>(message: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    let content = message["content"].as_array().into_iter().flatten();
    content.filter(move |block| block["type"] == kind)
}

/// Content is either a plain string or a list of blocks.
fn text_of(message: &Value) -> String {
    if let Some(text) = message["content"].as_str() {
        return text.into();
    }
    let texts: Vec<_> = blocks(message, "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    texts.join("\n")
}

/// The argument that best says what a call does, on one line.
fn summarize(args: &Value) -> String {
    let known = [
        "summary",
        "description",
        "command",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
    ];
    let text = known.iter().find_map(|key| args[key].as_str());
    text.unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect()
}

fn tail(text: &str) -> String {
    match text.char_indices().rev().nth(MAX_OUTPUT_CHARS - 1) {
        Some((start, _)) if start > 0 => format!("…{}", &text[start..]),
        _ => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn delta(index: u64, text: &str) -> Value {
        json!({"type": "message_update", "assistantMessageEvent":
            {"type": "text_delta", "contentIndex": index, "delta": text}})
    }

    fn end(content: Value) -> Value {
        json!({"type": "message_end", "message": {"role": "assistant", "content": content}})
    }

    #[test]
    fn streams_text_and_accepts_the_final_message() {
        let mut thread = Transcript::default();
        thread.apply(&json!({"type": "message_start", "message": {"role": "assistant"}}));
        assert_eq!(thread.apply(&delta(1, "Hel")), None);
        let appended = Change::Appended {
            ix: 0,
            text: "lo".into(),
        };
        assert_eq!(thread.apply(&delta(1, "lo")), Some(appended));

        let same = end(json!([{"type": "thinking"}, {"type": "text", "text": "Hello"}]));
        assert_eq!(thread.apply(&same), None);
        assert_eq!(thread.items(), [Item::Assistant("Hello".into())]);
    }

    #[test]
    fn final_message_replaces_text_that_streamed_differently() {
        let mut thread = Transcript::default();
        thread.apply(&delta(0, "Helo"));
        let fixed = end(json!([{"type": "text", "text": "Hello"}]));
        assert_eq!(thread.apply(&fixed), Some(Change::Updated(0)));
        assert_eq!(thread.items(), [Item::Assistant("Hello".into())]);
    }

    #[test]
    fn shows_a_sent_message_once() {
        let mut thread = Transcript::default();
        thread.push_sent("hi".into(), Vec::new());
        let echo = json!({"type": "message_start", "message":
            {"role": "user", "content": [{"type": "text", "text": "hi"}]}});
        thread.apply(&echo);
        assert_eq!(thread.items(), [Item::user("hi")]);
        thread.apply(&echo);
        assert_eq!(thread.items().len(), 2);
    }

    #[test]
    fn hides_internal_messages() {
        let mut thread = Transcript::default();
        thread.apply(&json!({"type": "message_start", "message":
            {"role": "custom", "content": "internal", "display": false}}));
        assert!(thread.items().is_empty());
    }

    #[test]
    fn loads_stored_messages_with_tool_results() {
        let mut thread = Transcript::default();
        thread.load(&[
            json!({"role": "user", "content": "list"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "Sure"},
                {"type": "toolCall", "id": "t", "name": "bash", "arguments": {"command": "ls\n-a"}}]}),
            json!({"role": "toolResult", "toolCallId": "t", "isError": true,
                "content": [{"type": "text", "text": "denied"}]}),
        ]);
        let tool = Item::Tool {
            name: "bash".into(),
            summary: "ls".into(),
            output: "denied".into(),
            patch: None,
            status: ToolStatus::Failed,
        };
        let expected = [Item::user("list"), Item::Assistant("Sure".into()), tool];
        assert_eq!(thread.items(), expected);
    }

    #[test]
    fn keeps_the_end_of_long_output() {
        assert_eq!(
            tail(&"é".repeat(MAX_OUTPUT_CHARS)).chars().count(),
            MAX_OUTPUT_CHARS
        );
        let long = tail(&format!("{}end", "é".repeat(MAX_OUTPUT_CHARS)));
        assert!(long.starts_with('…') && long.ends_with("end"));
    }

    #[test]
    fn follows_the_current_branch_of_stored_entries() {
        let message = |id: &str, parent: Value, text: &str| {
            json!({"type": "message", "id": id, "parentId": parent,
                "message": {"role": "user", "content": text}})
        };
        let entries = [
            message("a", json!(null), "first"),
            message("b", json!("a"), "abandoned"),
            message("c", json!("a"), "edited"),
        ];
        let thread = Transcript::from_entries(&entries, Some("c"));
        assert_eq!(thread.items(), [Item::user("first"), Item::user("edited")]);
        let thread = Transcript::from_entries(&entries[..2], None);
        assert_eq!(thread.items()[1], Item::user("abandoned"));
    }

    #[test]
    fn older_messages_join_without_splitting_a_tool_call() {
        let entry = |id: &str, parent: Value, message: Value| json!({"type": "message", "id": id, "parentId": parent, "message": message});
        let all = [
            entry(
                "a",
                json!(null),
                json!({"role": "user", "content": "first"}),
            ),
            entry(
                "b",
                json!("a"),
                json!({"role": "assistant", "content": [
                {"type": "toolCall", "id": "t", "name": "edit", "arguments": {}}]}),
            ),
            entry(
                "c",
                json!("b"),
                json!({"role": "toolResult", "toolCallId": "t", "content": [],
                "details": {"patch": "--- a\n+++ a\n@@ -1 +1,2 @@\n-x\n+y\n+z\n"}}),
            ),
            entry(
                "d",
                json!("c"),
                json!({"role": "user", "content": "second"}),
            ),
        ];
        let mut thread = Transcript::from_entries(&all[2..], None);
        assert_eq!(
            thread.items(),
            [Item::Older("c".into()), Item::user("second")]
        );

        let recent = Transcript::from_entries(&all[2..], None);
        let whole = Transcript::from_entries(&all, None);
        thread.prepend(Transcript::from_entries(&all, Some("c")).into_items());
        assert_eq!(thread.items(), whole.items());
        assert!(thread.contains(&recent) && !recent.contains(&whole));
        let Item::Tool {
            patch: Some(patch),
            status: ToolStatus::Done,
            ..
        } = &thread.items()[1]
        else {
            panic!("no finished edit: {:?}", thread.items());
        };
        assert_eq!((patch.added, patch.removed), (2, 1));
    }
}

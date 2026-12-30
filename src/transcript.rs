//! Turns engine records into the list of items a thread shows.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
};

use chrono::{DateTime, Local, Utc};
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
    pub text: Arc<str>,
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
    /// What the model thought before it went on.
    Thinking(String),
    Tool {
        name: String,
        summary: String,
        output: String,
        patch: Option<Patch>,
        images: Vec<Arc<Image>>,
        status: ToolStatus,
    },
    Notice {
        text: String,
        error: bool,
    },
    Compaction(Compaction),
    /// Ends a turn.
    Stats(Stats),
}

/// Older messages were replaced with a summary.
#[derive(Clone, Debug)]
pub struct Compaction {
    pub before: u64,
    pub after: Option<u64>,
    /// The engine's first number leaves out its instructions and tools.
    pub estimated: bool,
    /// No summary was written, so what the older messages said is gone.
    pub lost: bool,
}

/// The size afterward is an estimate at first, and doesn't make it another compaction.
impl PartialEq for Compaction {
    fn eq(&self, other: &Self) -> bool {
        (self.before, self.lost) == (other.before, other.lost)
    }
}

impl Compaction {
    fn new(result: &Value) -> Self {
        let schema = result["details"]["schema"].as_str().unwrap_or_default();
        Self {
            before: result["tokensBefore"].as_u64().unwrap_or_default(),
            after: result["estimatedTokensAfter"].as_u64(),
            estimated: true,
            lost: ["deterministic-fallback", "resume-slice"]
                .iter()
                .any(|kind| schema.contains(kind)),
        }
    }
}

/// What a turn used, over all of its model requests.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    /// From the message to the end of the reply.
    pub duration_ms: i64,
    /// The part of it that the model was replying.
    pub replying_ms: i64,
}

/// Times differ a little between the live turn and the stored one.
impl PartialEq for Stats {
    fn eq(&self, other: &Self) -> bool {
        (self.input, self.cached, self.output) == (other.input, other.cached, other.output)
    }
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
pub struct Changed(pub usize);

/// A group of tasks on the agent's to-do list.
#[derive(Clone, Debug, PartialEq)]
pub struct Phase {
    pub name: String,
    pub tasks: Vec<Task>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub text: String,
    pub status: TaskStatus,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TaskStatus {
    Pending,
    Current,
    Done,
    Dropped,
}

impl Phase {
    fn new(phase: &Value) -> Self {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let tasks = phase["tasks"].as_array().into_iter().flatten();
        Self {
            name: text(&phase["name"]),
            tasks: tasks
                .map(|task| Task {
                    text: text(&task["content"]),
                    status: match task["status"].as_str() {
                        Some("in_progress") => TaskStatus::Current,
                        Some("completed") => TaskStatus::Done,
                        Some("abandoned") => TaskStatus::Dropped,
                        _ => TaskStatus::Pending,
                    },
                })
                .collect(),
        }
    }
}

#[derive(Default)]
pub struct Details {
    pub at: Option<i64>,
    pub model: Option<String>,
    pub command: Option<String>,
    pub full_output: Option<Arc<str>>,
    pub elapsed: Option<u64>,
    pub exit: Option<i64>,
    pub progress: bool,
    /// The id that the app which sent this message gave it.
    pub sent_id: Option<String>,
    /// The id of the stored message.
    pub entry: Option<String>,
    /// The file of an HTML page that the agent made for you.
    pub page: Option<PathBuf>,
    /// What a call that hasn't ended is about to write, for you to approve.
    change: Option<Arc<str>>,
}

#[derive(Default)]
pub struct History {
    pub items: Vec<Item>,
    details: HashMap<usize, Details>,
}

impl From<Vec<Item>> for History {
    fn from(items: Vec<Item>) -> Self {
        Self {
            items,
            ..Self::default()
        }
    }
}

/// A message as you sent it.
pub struct Sent {
    /// The engine takes a message with the same id only once per thread.
    pub id: String,
    /// The session id of the thread it was sent to, once known.
    pub thread: Option<String>,
    pub text: String,
    pub images: Vec<Arc<Image>>,
    /// In milliseconds since 1970.
    pub at: i64,
    /// The agent gets it only when it is done with everything else.
    pub later: bool,
}

#[derive(Default)]
pub struct Transcript {
    /// Where it says that the latest reply failed.
    failed: Option<usize>,
    /// The failed request that the running one repeats.
    retried: Option<usize>,
    items: Vec<Item>,
    details: HashMap<usize, Details>,
    todos: Vec<Phase>,
    /// Items of the message being streamed, by content index.
    streaming: HashMap<u64, usize>,
    /// Tool items by call id.
    tools: HashMap<String, usize>,
    /// The ids and texts of sent messages that are shown already but not yet echoed
    /// by the engine.
    unconfirmed: VecDeque<(String, String)>,
    /// The turn so far, and when it started.
    turn: Stats,
    turn_started: Option<i64>,
    /// The latest compaction still needs its real size.
    unsized_compaction: bool,
}

impl Transcript {
    /// The items that the engine is still writing.
    pub fn streaming(&self) -> HashSet<usize> {
        self.streaming.values().copied().collect()
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn details(&self, ix: usize) -> Option<&Details> {
        self.details.get(&ix)
    }

    /// What the tool call with this id is about to write. None if it writes nothing, or
    /// if the call isn't in the thread, because code made it.
    pub fn proposed_change(&self, call: &str) -> Option<&Arc<str>> {
        self.details.get(self.tools.get(call)?)?.change.as_ref()
    }

    /// Shows a sent message, if it isn't shown yet, instead of waiting for the engine.
    pub fn push_sent(&mut self, sent: &Sent) {
        let mut shown = self
            .details
            .values()
            .filter_map(|info| info.sent_id.as_ref());
        if shown.any(|id| *id == sent.id) {
            return;
        }
        self.failed = None;
        let sent_as = (sent.id.clone(), sent.text.clone());
        self.unconfirmed.push_back(sent_as);
        let info = self.details.entry(self.items.len()).or_default();
        info.at = Some(sent.at);
        info.sent_id = Some(sent.id.clone());
        self.items.push(Item::User {
            text: sent.text.clone(),
            images: sent.images.clone(),
        });
    }

    /// Keeps only the messages that this thread doesn't have. Older engines store no
    /// ids. There, each stored message stands for one sent message with the same text.
    pub fn retain_missing(&self, sent: &mut Vec<Sent>) {
        let stored = self.items.iter().enumerate();
        let mut stored: Vec<_> = stored
            .filter_map(|(ix, item)| match item {
                Item::User { text, .. } => Some((text, self.details.get(&ix)?)),
                _ => None,
            })
            .collect();
        sent.retain(|sent| {
            let found = stored.iter().position(|(text, info)| match &info.sent_id {
                Some(id) => *id == sent.id,
                None => **text == sent.text && info.at.is_some_and(|at| at >= sent.at),
            });
            found.map(|ix| stored.remove(ix)).is_none()
        });
    }

    /// Forgets a sent message the engine refused, so a later echo is not matched to it.
    pub fn refuse_sent(&mut self, id: &str) {
        self.unconfirmed.retain(|(sent, _)| sent != id);
    }

    pub fn push_notice(&mut self, text: impl Into<String>, error: bool) {
        self.items.push(Item::Notice {
            text: text.into(),
            error,
        });
    }

    /// Adds a notice unless the thread already shows it.
    pub fn push_once(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        let shown =
            |item: &Item| matches!(item, Item::Notice { text: notice, .. } if *notice == text);
        if !self.items.iter().any(shown) {
            self.push_notice(text, error);
        }
    }

    fn push_fallback(&mut self, switch: &Value) {
        let (from, to) = (model_name(&switch["from"]), model_name(&switch["to"]));
        self.push_notice(format!("{from} failed, so {to} answers for now."), false);
    }

    /// Builds the thread that ends at `leaf`. Stored entries form a tree, because
    /// an edited message starts a new branch.
    pub fn from_entries(entries: &[Value], leaf: Option<&str>) -> Self {
        let id = |entry: &Value, key: &str| entry[key].as_str().map(str::to_string);
        let mut by_id: HashMap<_, _> = entries
            .iter()
            .filter_map(|entry| Some((id(entry, "id")?, entry)))
            .collect();
        let mut next = leaf
            .map(str::to_string)
            .or_else(|| id(entries.last()?, "id"));
        let mut branch = Vec::new();
        // Taking each entry out ends the walk if a damaged file has a loop.
        while let Some(entry) = next.and_then(|id| by_id.remove(&id)) {
            branch.push(entry);
            next = id(entry, "parentId");
        }
        let mut thread = Self::default();
        if let Some(leaf) = leaf.filter(|_| branch.is_empty()) {
            // The branch ends before all of these entries.
            thread.items.push(Item::Older(leaf.into()));
        }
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
                Some("message") => {
                    thread.load(&entry["message"], stored_at(entry));
                    thread.identify(entry);
                }
                Some("custom_message")
                    if entry["customType"] == "model_switch"
                        && entry["details"]["reason"] == "fallback" =>
                {
                    thread.push_fallback(&entry["details"]);
                }
                Some("custom_message") if entry["display"] == true => {
                    thread.push_notice(text_of(entry), false);
                }
                Some("compaction") => thread.push_compaction(entry),
                Some("custom") if entry["customType"] == "senpi.todo-state" => {
                    thread.set_todos(&entry["data"]);
                }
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

    /// Puts what `old`, an earlier state of the same thread, shows of the time before
    /// this in front. Returns how many of the first items are where they were.
    pub fn continue_from(&mut self, old: Self) -> usize {
        let partial = matches!(self.items.first(), Some(Item::Older(_)));
        let shown = &self.items[usize::from(partial)..];
        let same = |from: usize| {
            let pairs = old.items[from..].iter().zip(shown);
            pairs.take_while(|(old, new)| old == new).count()
        };
        let Some((from, same)) = (0..old.items.len())
            .map(|from| (from, same(from)))
            .max_by_key(|(_, same)| *same)
            .filter(|(from, same)| *same > 0 && (*from > 0) == partial)
        else {
            return 0;
        };
        if partial {
            let mut items = old.items;
            items.truncate(from);
            let mut details = old.details;
            details.retain(|ix, _| *ix < from);
            self.prepend(History { items, details });
        }
        from + same
    }

    pub fn todos(&self) -> &[Phase] {
        &self.todos
    }

    /// Takes over the to-do list of the same thread, read later.
    pub fn update_todos(&mut self, other: Self) {
        if !other.todos.is_empty() {
            self.todos = other.todos;
        }
    }

    fn set_todos(&mut self, list: &Value) {
        if let Some(phases) = list["phases"].as_array() {
            self.todos = phases.iter().map(Phase::new).collect();
        }
    }

    /// Where the thread says that its latest reply failed.
    pub fn failed(&self) -> Option<usize> {
        self.failed
    }

    /// Why the latest reply failed.
    pub fn failure(&self) -> Option<&str> {
        match &self.items[self.failed?] {
            Item::Notice { text, .. } => Some(text),
            _ => None,
        }
    }

    /// The last message you sent.
    pub fn last_sent(&self) -> Option<&str> {
        self.items.iter().rev().find_map(|item| match item {
            Item::User { text, .. } if !text.is_empty() => Some(text.as_str()),
            _ => None,
        })
    }

    /// How many messages you sent.
    pub fn sent_count(&self) -> usize {
        let sent = |item: &&Item| matches!(item, Item::User { .. });
        self.items.iter().filter(sent).count()
    }

    /// The latest messages and replies as text. Long ones only have their end, which
    /// is where a reply asks something.
    pub fn conversation(&self) -> String {
        const MESSAGE: usize = 1500;
        const TOTAL: usize = 6000;
        let mut parts = Vec::new();
        let mut size = 0;
        for item in self.items.iter().rev() {
            let (who, text) = match item {
                Item::User { text, .. } => ("User", text),
                Item::Assistant(text) => ("Agent", text),
                _ => continue,
            };
            let skipped = text.chars().count().saturating_sub(MESSAGE);
            let end: String = text.chars().skip(skipped).collect();
            size += end.chars().count();
            if size > TOTAL {
                break;
            }
            parts.push(format!("{who}: {}", end.trim()));
        }
        parts.reverse();
        parts.join("\n\n")
    }

    /// The first line of the last reply.
    pub fn last_reply(&self) -> Option<&str> {
        let reply = self.items.iter().rev().find_map(|item| match item {
            Item::Assistant(text) => Some(text),
            _ => None,
        })?;
        reply.lines().find(|line| !line.trim().is_empty())
    }

    pub fn into_items(self) -> History {
        History {
            items: self.items,
            details: self.details,
        }
    }

    /// Puts earlier items in place of the [`Item::Older`] at the start.
    pub fn prepend(&mut self, older: impl Into<History>) {
        let History {
            items: older,
            mut details,
        } = older.into();
        details.extend(
            self.details
                .drain()
                .map(|(ix, data)| (ix + older.len() - 1, data)),
        );
        self.details = details;
        let indexes = self
            .streaming
            .values_mut()
            .chain(self.tools.values_mut())
            .chain(&mut self.failed)
            .chain(&mut self.retried);
        for ix in indexes {
            *ix = *ix + older.len() - 1;
        }
        self.items.splice(..1, older);
    }

    /// Adds a stored message.
    fn load(&mut self, message: &Value, stored_at: i64) {
        match message["role"].as_str() {
            Some("assistant") => {
                self.finish_assistant(message, stored_at);
                for block in blocks(message, "toolCall") {
                    self.start_tool(&block["id"], &block["name"], &block["arguments"], stored_at);
                }
            }
            Some("toolResult") => {
                self.finish_tool(
                    &message["toolCallId"],
                    message,
                    &message["isError"],
                    stored_at,
                );
            }
            _ => {
                self.start_message(message, stored_at);
            }
        }
    }

    /// Notes which items show a message that was just stored.
    fn identify(&mut self, entry: &Value) {
        let Some(id) = entry["id"].as_str() else {
            return;
        };
        let message = &entry["message"];
        let mut shown = Vec::new();
        match message["role"].as_str() {
            Some("user") => {
                let (sent, text) = (message["clientMessageId"].as_str(), text_of(message));
                let matches = |ix: &usize| {
                    let info = self.details.get(ix);
                    let sent_as = info.and_then(|info| info.sent_id.as_deref());
                    matches!(&self.items[*ix], Item::User { text: shown, .. }
                        if info.is_none_or(|info| info.entry.is_none())
                            && if sent.is_some() { sent_as == sent } else { *shown == text })
                };
                shown.extend((0..self.items.len()).rev().find(matches));
            }
            Some("assistant") => {
                for (ix, item) in self.items.iter().enumerate().rev() {
                    let info = self.details.get(&ix);
                    if matches!(item, Item::User { .. })
                        || info.is_some_and(|info| info.entry.is_some())
                    {
                        break;
                    }
                    if matches!(item, Item::Assistant(_)) {
                        shown.push(ix);
                    }
                }
            }
            _ => {}
        }
        for ix in shown {
            self.details.entry(ix).or_default().entry = Some(id.into());
        }
    }

    /// The text of the stored reply that this item belongs to.
    pub fn reply_text(&self, entry: &str) -> String {
        let parts = self.items.iter().enumerate().filter_map(|(ix, item)| {
            let shown = self.details.get(&ix)?.entry.as_deref() == Some(entry);
            match item {
                Item::Assistant(text) if shown => Some(text.as_str()),
                _ => None,
            }
        });
        parts.collect::<Vec<_>>().join("\n\n")
    }

    pub fn push_compaction(&mut self, result: &Value) {
        let compaction = Compaction::new(result);
        self.unsized_compaction = true;
        self.items.push(Item::Compaction(compaction));
    }

    /// Counts a finished reply, and ends the turn if the agent is done.
    fn count(&mut self, message: &Value, finished_at: i64) {
        let usage = &message["usage"];
        let tokens = |key: &str| usage[key].as_u64().unwrap_or_default();
        let context = usage["contextUsage"]["input"]
            .as_u64()
            .filter(|size| *size > 0);
        if self.unsized_compaction && context.is_some() {
            self.unsized_compaction = false;
            let latest = self.items.iter_mut().rev().find_map(|item| match item {
                Item::Compaction(compaction) => Some(compaction),
                _ => None,
            });
            if let Some(compaction) = latest {
                compaction.after = context;
                compaction.estimated = false;
            }
        }
        let asked_at = message["timestamp"].as_i64().unwrap_or(finished_at);
        let started = *self.turn_started.get_or_insert(asked_at);
        self.turn.input += tokens("input") + tokens("cacheRead") + tokens("cacheWrite");
        self.turn.cached += tokens("cacheRead");
        self.turn.output += tokens("output");
        self.turn.replying_ms += (finished_at - asked_at).max(0);
        if message["stopReason"] != "toolUse" {
            let mut stats = std::mem::take(&mut self.turn);
            self.turn_started = None;
            stats.duration_ms = (finished_at - started).max(0);
            if stats.input > 0 {
                self.items.push(Item::Stats(stats));
            }
        }
    }

    pub fn apply(&mut self, record: &Value) -> Option<Changed> {
        match record["type"].as_str()? {
            "message_start" => {
                self.start_message(&record["message"], Utc::now().timestamp_millis())
            }
            "retry_fallback_applied" => {
                self.push_fallback(record);
                None
            }
            "retry_fallback_exhausted" => {
                let failures = record["failures"].as_array().into_iter().flatten();
                let mut models: Vec<_> = failures.map(|f| model_name(&f["model"])).collect();
                models.dedup();
                let text = if models.is_empty() {
                    "The fallback models failed too.".into()
                } else {
                    format!("No model could answer. Tried {}.", models.join(", "))
                };
                self.push_notice(text, true);
                None
            }
            "retry_fallback_unavailable" => {
                let reset = record["resetAt"].as_i64();
                let reset = reset.and_then(DateTime::from_timestamp_millis)?;
                let reset = reset.with_timezone(&Local).format("%a %H:%M");
                let model = model_name(&record["model"]);
                self.push_notice(format!("The limit of {model} resets {reset}."), true);
                None
            }
            "entry_appended" if record["entry"]["type"] == "message" => {
                self.identify(&record["entry"]);
                None
            }
            "message_update" => self.stream(&record["assistantMessageEvent"]),
            "message_end" if record["message"]["role"] == "assistant" => {
                self.finish_assistant(&record["message"], Utc::now().timestamp_millis())
            }
            "tool_execution_start" => {
                self.start_tool(
                    &record["toolCallId"],
                    &record["toolName"],
                    &record["args"],
                    Utc::now().timestamp_millis(),
                );
                None
            }
            "tool_execution_update" => {
                let ix = *self.tools.get(record["toolCallId"].as_str()?)?;
                let Item::Tool { output, .. } = &mut self.items[ix] else {
                    return None;
                };
                *output = tail(&text_of(&record["partialResult"]));
                Some(Changed(ix))
            }
            "tool_execution_end" => self.finish_tool(
                &record["toolCallId"],
                &record["result"],
                &record["isError"],
                Utc::now().timestamp_millis(),
            ),
            _ => None,
        }
    }

    /// Another request follows the failed one, so that is no problem anymore.
    fn retry_failed(&mut self) -> Option<Changed> {
        let ix = self.failed.take()?;
        let Item::Notice { text, error } = &mut self.items[ix] else {
            return None;
        };
        *text = format!("Tried again after: {text}");
        *error = false;
        self.retried = Some(ix);
        Some(Changed(ix))
    }

    fn start_message(&mut self, message: &Value, at: i64) -> Option<Changed> {
        match message["role"].as_str() {
            Some("assistant") => {
                self.streaming.clear();
                return self.retry_failed();
            }
            Some("user") => {
                self.failed = None;
                self.retried = None;
                // A message that steers a running turn doesn't start a new one.
                if self.turn.input == 0 {
                    self.turn_started = message["timestamp"].as_i64();
                }
                let text = text_of(message);
                let images: Vec<_> = blocks(message, "image")
                    .filter_map(attachments::decode)
                    .collect();
                let empty = text.is_empty() && images.is_empty();
                let id = message["clientMessageId"].as_str();
                if !self.take_unconfirmed(id, &text) && !empty {
                    let info = self.details.entry(self.items.len()).or_default();
                    info.at = message["timestamp"].as_i64().or((at > 0).then_some(at));
                    info.sent_id = id.map(str::to_string);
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
        None
    }

    fn stream(&mut self, event: &Value) -> Option<Changed> {
        let item = match event["type"].as_str()? {
            "text_delta" => Item::Assistant,
            "thinking_delta" => Item::Thinking,
            _ => return None,
        };
        let delta = event["delta"].as_str().filter(|delta| !delta.is_empty())?;
        let index = event["contentIndex"].as_u64()?;
        let Some(&ix) = self.streaming.get(&index) else {
            self.streaming.insert(index, self.items.len());
            self.items.push(item(delta.into()));
            return None;
        };
        let (Item::Assistant(text) | Item::Thinking(text)) = &mut self.items[ix] else {
            return None;
        };
        text.push_str(delta);
        Some(Changed(ix))
    }

    /// Reconciles streamed text with the finished message, which is authoritative.
    fn finish_assistant(&mut self, message: &Value, finished_at: i64) -> Option<Changed> {
        let streamed = std::mem::take(&mut self.streaming);
        // Stored replies have no start.
        let mut change = self.retry_failed();
        let retried = self.retried.take();
        for (index, block) in message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let (text, item) = match block["type"].as_str() {
                Some("text") => (&block["text"], Item::Assistant as fn(String) -> Item),
                // Some models keep their reasoning to themselves, and then this is empty.
                Some("thinking") => (&block["thinking"], Item::Thinking as fn(String) -> Item),
                _ => continue,
            };
            let text = text.as_str().unwrap_or_default();
            if !text.trim().is_empty() {
                let ix = streamed
                    .get(&(index as u64))
                    .copied()
                    .unwrap_or(self.items.len());
                let info = self.details.entry(ix).or_default();
                info.at = message["timestamp"]
                    .as_i64()
                    .or((finished_at > 0).then_some(finished_at));
                info.model = message["model"].as_str().map(str::to_owned);
                info.progress = block["type"] == "text" && message["stopReason"] == "toolUse";
                if info.progress && streamed.contains_key(&(index as u64)) {
                    change = Some(Changed(ix));
                }
            }
            match streamed.get(&(index as u64)) {
                Some(&ix) if self.items[ix] != item(text.into()) => {
                    self.items[ix] = item(text.into());
                    change = Some(Changed(ix));
                }
                Some(_) => {}
                None if text.trim().is_empty() => {}
                None => self.items.push(item(text.into())),
            }
        }
        match message["stopReason"].as_str() {
            Some("error") => {
                let reason = message["errorMessage"]
                    .as_str()
                    .unwrap_or("The model request failed.");
                let text = readable(reason);
                // Failures in a row share one notice.
                let quiet = |ix: &usize| {
                    let after = &self.items[ix + 1..];
                    after.iter().all(|item| matches!(item, Item::Stats(_)))
                };
                if let Some(ix) = retried.filter(quiet) {
                    self.items[ix] = Item::Notice { text, error: true };
                    self.failed = Some(ix);
                    change = Some(Changed(ix));
                } else {
                    self.failed = Some(self.items.len());
                    self.push_notice(text, true);
                }
            }
            Some("aborted") => self.push_notice("Stopped", false),
            _ => {}
        }
        self.count(message, finished_at);
        change
    }

    fn start_tool(&mut self, id: &Value, name: &Value, args: &Value, at: i64) {
        let Some(id) = id.as_str() else { return };
        if self.tools.contains_key(id) {
            return;
        }
        self.tools.insert(id.into(), self.items.len());
        let info = self.details.entry(self.items.len()).or_default();
        info.at = (at > 0).then_some(at);
        info.command = args["command"]
            .as_str()
            .filter(|_| name == "bash")
            .map(str::to_owned);
        info.change = proposed_change(name.as_str().unwrap_or_default(), args).map(Arc::from);
        self.items.push(Item::Tool {
            name: name.as_str().unwrap_or("tool").into(),
            summary: summarize(args),
            output: String::new(),
            patch: None,
            images: Vec::new(),
            status: ToolStatus::Running,
        });
    }

    fn finish_tool(
        &mut self,
        id: &Value,
        result: &Value,
        is_error: &Value,
        at: i64,
    ) -> Option<Changed> {
        let ix = *self.tools.get(id.as_str()?)?;
        if matches!(&self.items[ix], Item::Tool { name, .. } if name == "todo") {
            self.set_todos(&result["details"]);
        }
        let info = self.details.entry(ix).or_default();
        info.elapsed = result["details"]["durationMs"].as_u64().or_else(|| {
            info.at
                .filter(|&start| at >= start)
                .map(|start| (at - start) as u64)
        });
        // The patch in the result says what really changed.
        info.change = None;
        info.exit = result["details"]["exitCode"]
            .as_i64()
            .or(result["exitCode"].as_i64());
        let Item::Tool {
            name,
            output,
            patch,
            images,
            status,
            ..
        } = &mut self.items[ix]
        else {
            return None;
        };
        let page = result["details"]["path"].as_str().map(PathBuf::from);
        info.page = page.filter(|page| {
            name == "show_html_page" && page.extension().is_some_and(|kind| kind == "html")
        });
        let text = text_of(result);
        *output = tail(&text);
        info.full_output = (*output != text).then(|| text.into());
        *patch = result["details"]["patch"].as_str().map(Patch::new);
        *images = blocks(result, "image")
            .filter_map(attachments::decode)
            .collect();
        *status = if *is_error == true {
            ToolStatus::Failed
        } else {
            ToolStatus::Done
        };
        Some(Changed(ix))
    }

    /// Older engines echo no id, so only the text can tell there.
    fn take_unconfirmed(&mut self, id: Option<&str>, text: &str) -> bool {
        let mut unconfirmed = self.unconfirmed.iter();
        let found = unconfirmed.position(|(sent, sent_text)| match id {
            Some(id) => id == sent,
            None => sent_text == text,
        });
        found.and_then(|ix| self.unconfirmed.remove(ix)).is_some()
    }
}

/// A model as `provider/id`, without the provider.
fn model_name(model: &Value) -> &str {
    let model = model.as_str().unwrap_or("a model");
    model.split_once('/').map_or(model, |(_, id)| id)
}

/// An error of a provider with the message out of its JSON.
fn readable(error: &str) -> String {
    let (status, body) = error.split_at(error.find('{').unwrap_or(error.len()));
    let body: Value = serde_json::from_str(body).unwrap_or_default();
    let message = body["error"]["message"].as_str();
    message
        .or(body["message"].as_str())
        .map_or(error.into(), |message| format!("{status}{message}"))
}

/// When an entry was stored, in milliseconds since 1970.
pub fn stored_at(entry: &Value) -> i64 {
    let time = entry["timestamp"]
        .as_str()
        .and_then(|time| time.parse::<DateTime<Utc>>().ok());
    time.map_or(0, |time| time.timestamp_millis())
}

fn blocks<'a>(message: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    let content = message["content"].as_array().into_iter().flatten();
    content.filter(move |block| block["type"] == kind)
}

/// Content is either a plain string or a list of blocks.
pub fn text_of(message: &Value) -> String {
    if let Some(text) = message["content"].as_str() {
        return text.into();
    }
    let texts: Vec<_> = blocks(message, "text")
        .filter_map(|block| block["text"].as_str())
        .collect();
    texts.join("\n")
}

/// What a call would write, with `-` before old lines and `+` before new ones.
fn proposed_change(name: &str, args: &Value) -> Option<String> {
    let marked = |mark: char, text: &Value| -> Vec<String> {
        let lines = text.as_str().unwrap_or_default().lines();
        lines.map(|line| format!("{mark}{line}")).collect()
    };
    match name {
        "write" => Some(marked('+', &args["content"]).join("\n")),
        "edit" => {
            let edits = args["edits"].as_array()?.iter();
            let edits = edits.map(|edit| {
                let mut lines = marked('-', &edit["oldText"]);
                lines.extend(marked('+', &edit["newText"]));
                lines.join("\n")
            });
            Some(edits.collect::<Vec<_>>().join("\n\n"))
        }
        "apply_patch" => args["input"].as_str().map(str::to_owned),
        _ => None,
    }
}

/// The argument that best says what a call does, on one line.
fn summarize(args: &Value) -> String {
    let known = [
        "summary",
        "description",
        "reason",
        "command",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "objective",
        "task",
        "title",
    ];
    let text = known
        .iter()
        .find_map(|key| args[key].as_str())
        .or(args["task"][0].as_str())
        .or(args["questions"][0]["question"].as_str());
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
        let appended = Changed(0);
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
        assert_eq!(thread.apply(&fixed), Some(Changed(0)));
        assert_eq!(thread.items(), [Item::Assistant("Hello".into())]);
    }

    #[test]
    fn knows_what_a_call_would_write_until_it_ends() {
        let mut thread = Transcript::default();
        let edits = json!([{"oldText": "a\nb", "newText": "c"}, {"oldText": "d", "newText": ""}]);
        for (id, name, args) in [
            ("w", "write", json!({"path": "x", "content": "one\ntwo\n"})),
            ("e", "edit", json!({"path": "x", "edits": edits})),
            ("r", "read", json!({"path": "x"})),
        ] {
            thread.apply(&json!({"type": "tool_execution_start", "toolCallId": id,
                "toolName": name, "args": args}));
        }
        let change = |thread: &Transcript, id| thread.proposed_change(id).map(|c| c.to_string());
        assert_eq!(change(&thread, "w").as_deref(), Some("+one\n+two"));
        assert_eq!(change(&thread, "e").as_deref(), Some("-a\n-b\n+c\n\n-d"));
        assert_eq!(change(&thread, "r"), None);
        thread.apply(&json!({"type": "tool_execution_end", "toolCallId": "w",
            "result": {"content": "ok"}, "isError": false}));
        assert_eq!(change(&thread, "w"), None);
    }

    #[test]
    fn shows_a_sent_message_once() {
        let mut thread = Transcript::default();
        thread.push_sent(&Sent {
            id: "m".into(),
            thread: None,
            text: "hi".into(),
            images: Vec::new(),
            at: 1,
            later: false,
        });
        let echo = json!({"type": "message_start", "message":
            {"role": "user", "content": [{"type": "text", "text": "hi"}]}});
        thread.apply(&echo);
        assert_eq!(thread.items(), [Item::user("hi")]);
        thread.apply(&echo);
        assert_eq!(thread.items().len(), 2);
    }

    #[test]
    fn knows_the_stored_message_behind_each_item() {
        let mut thread = Transcript::default();
        for (id, text) in [("m1", "same"), ("m2", "same")] {
            thread.push_sent(&Sent {
                id: id.into(),
                thread: None,
                text: text.into(),
                images: Vec::new(),
                at: 1,
                later: false,
            });
        }
        let stored = |id: &str, role: &str, sent: Option<&str>| {
            json!({"type": "entry_appended", "entry": {"type": "message", "id": id,
                "message": {"role": role, "clientMessageId": sent, "content": "same"}}})
        };
        thread.apply(&stored("a", "user", Some("m1")));
        thread.apply(&stored("b", "user", Some("m2")));
        for text in ["One", "Two"] {
            thread.apply(&end(json!([{"type": "text", "text": text}])));
        }
        thread.apply(&stored("c", "assistant", None));
        let entry = |ix| thread.details(ix).and_then(|info| info.entry.as_deref());
        assert_eq!([entry(0), entry(1)], [Some("a"), Some("b")]);
        assert_eq!([entry(2), entry(3)], [Some("c"), Some("c")]);
        assert_eq!(thread.reply_text("c"), "One\n\nTwo");
    }

    #[test]
    fn finds_sent_messages_that_are_not_stored() {
        let entries = [("a", 5), ("b", 10)].map(|(id, at)| {
            json!({"id": id, "parentId": if id == "b" { Some("a") } else { None }, "type": "message",
                "message": {"role": "user", "timestamp": at,
                    "content": [{"type": "text", "text": "yes"}]}})
        });
        let thread = Transcript::from_entries(&entries, None);
        let mut sent: Vec<_> = [("yes", 9), ("yes", 9), ("no", 9)]
            .map(|(text, at)| Sent {
                id: "m".into(),
                thread: None,
                text: text.into(),
                images: Vec::new(),
                at,
                later: false,
            })
            .into();
        thread.retain_missing(&mut sent);
        // The earlier "yes" is older than both, so it stands for neither.
        let missing: Vec<_> = sent.iter().map(|sent| &*sent.text).collect();
        assert_eq!(missing, ["yes", "no"]);
    }

    #[test]
    fn a_stored_id_counts_more_than_the_text() {
        let entry = json!({"id": "a", "type": "message", "message": {"role": "user",
            "timestamp": 10, "clientMessageId": "mine",
            "content": [{"type": "text", "text": "a skill, written out"}]}});
        let thread = Transcript::from_entries(&[entry], None);
        let mut sent: Vec<_> = [("mine", "$skill"), ("other", "a skill, written out")]
            .map(|(id, text)| Sent {
                id: id.into(),
                thread: None,
                text: text.into(),
                images: Vec::new(),
                at: 9,
                later: false,
            })
            .into();
        thread.retain_missing(&mut sent);
        let missing: Vec<_> = sent.iter().map(|sent| &*sent.id).collect();
        assert_eq!(missing, ["other"]);
    }

    #[test]
    fn follows_the_todo_list() {
        let list = |status: &str| json!({"phases": [{"name": "Build", "tasks": [{"content": "Fix", "status": status}]}]});
        let stored = json!({"type": "custom", "customType": "senpi.todo-state", "id": "a",
            "data": list("pending")});
        let mut thread = Transcript::from_entries(&[stored], None);
        let status = |thread: &Transcript| thread.todos()[0].tasks[0].status;
        assert_eq!(status(&thread), TaskStatus::Pending);
        thread.apply(&json!({"type": "tool_execution_start", "toolCallId": "t",
            "toolName": "todo", "args": {}}));
        thread.apply(&json!({"type": "tool_execution_end", "toolCallId": "t",
            "result": {"content": [], "details": list("completed")}, "isError": false}));
        assert_eq!(status(&thread), TaskStatus::Done);
    }

    #[test]
    fn knows_the_file_of_a_page_that_the_agent_made() {
        let page = |name: &str, path: &str| {
            let mut thread = Transcript::default();
            thread.apply(&json!({"type": "tool_execution_start", "toolCallId": "t",
                "toolName": name, "args": {"title": "Demo"}}));
            thread.apply(&json!({"type": "tool_execution_end", "toolCallId": "t",
                "result": {"content": [], "details": {"path": path}}, "isError": false}));
            thread.details(0).unwrap().page.clone()
        };
        let file = PathBuf::from("/tmp/demo.html");
        assert_eq!(page("show_html_page", "/tmp/demo.html"), Some(file));
        assert_eq!(page("show_html_page", "/tmp/demo.command"), None);
        assert_eq!(page("write", "/tmp/demo.html"), None);
    }

    #[test]
    fn tool_metadata_and_full_text_survive_history_loading() {
        let mut history = Transcript::default();
        history.load(
            &json!({"role":"assistant","stopReason":"toolUse","model":"test","content":[
                {"type":"text","text":"Checking"},
                {"type":"toolCall","id":"call","name":"bash","arguments":{"command":"echo test"}}
            ]}),
            10,
        );
        let output = "a".repeat(MAX_OUTPUT_CHARS + 1);
        history.load(&json!({"role":"toolResult","toolCallId":"call","details":{"exitCode":0},"content":output}), 125);
        let mut thread = Transcript::default();
        thread.items.push(Item::Older("before".into()));
        thread.load(&json!({"role":"user","content":"next"}), 200);
        thread.prepend(history.into_items());
        assert!(thread.details(0).unwrap().progress);
        let details = thread.details(1).unwrap();
        assert_eq!(details.command.as_deref(), Some("echo test"));
        assert_eq!(details.exit, Some(0));
        assert_eq!(details.elapsed, Some(115));
        assert_eq!(details.full_output.as_deref(), Some(output.as_str()));
        assert_eq!(thread.details(2).unwrap().at, Some(200));
    }

    #[test]
    fn shows_reasoning_and_images_from_tools() {
        let mut thread = Transcript::default();
        let thinking = |text: &str| {
            json!({"type": "message_update", "assistantMessageEvent":
                {"type": "thinking_delta", "contentIndex": 0, "delta": text}})
        };
        thread.apply(&thinking("Let me"));
        assert_eq!(thread.apply(&thinking(" look")), Some(Changed(0)));
        thread.apply(&json!({"type": "message_end", "message": {"role": "assistant", "content": [
            {"type": "thinking", "thinking": "Let me look"}, {"type": "thinking", "thinking": ""}]}}));
        assert_eq!(thread.items(), [Item::Thinking("Let me look".into())]);

        thread.apply(&json!({"type": "tool_execution_start", "toolCallId": "t",
            "toolName": "read", "args": {}}));
        let image = json!({"type": "image", "data": "iVBORw==", "mimeType": "image/png"});
        thread.apply(&json!({"type": "tool_execution_end", "toolCallId": "t",
            "result": {"content": [image]}, "isError": false}));
        assert!(matches!(&thread.items()[1], Item::Tool { images, .. } if images.len() == 1));
    }

    #[test]
    fn knows_whether_the_latest_reply_failed() {
        let message = |id: &str, parent: Value, message: Value| json!({"type": "message", "id": id, "parentId": parent, "message": message});
        let failure = json!({"role": "assistant", "content": [], "stopReason": "error",
            "errorMessage": "No network"});
        let user = json!({"role": "user", "content": "Hi"});
        let mut entries = vec![
            message("a", Value::Null, user.clone()),
            message("b", json!("a"), failure),
        ];
        let mut thread = Transcript::from_entries(&entries, None);
        assert_eq!(thread.failed(), Some(1));
        assert_eq!(thread.last_sent(), Some("Hi"));
        thread.prepend(vec![Item::user("Before")]);
        let shown = thread.failed().map(|ix| &thread.items()[ix]);
        assert!(matches!(shown, Some(Item::Notice { error: true, .. })));

        entries.push(message("c", json!("b"), user));
        assert_eq!(Transcript::from_entries(&entries, None).failed(), None);
    }

    #[test]
    fn a_repeated_request_is_no_problem_unless_it_fails_too() {
        let user = json!({"role": "user", "content": "Hi"});
        let failure = json!({"role": "assistant", "content": [], "stopReason": "error",
            "errorMessage": "503: {\"message\":\"Overloaded\"}"});
        let reply = json!({"role": "assistant", "content": [{"type": "text", "text": "Hello"}]});
        let switch = json!({"from": "p/a", "to": "p/b", "reason": "fallback"});
        let notice = |text: &str, error| Item::Notice {
            text: text.into(),
            error,
        };
        let failed = [Item::user("Hi"), notice("503: Overloaded", true)];
        let answered = [
            Item::user("Hi"),
            notice("Tried again after: 503: Overloaded", false),
            notice("a failed, so b answers for now.", false),
            Item::Assistant("Hello".into()),
        ];

        let mut live = Transcript::default();
        let mut run = |message: &Value| {
            live.apply(&json!({"type": "message_start", "message": message}));
            live.apply(&json!({"type": "message_end", "message": message}));
            live.items().to_vec()
        };
        run(&user);
        run(&failure);
        assert_eq!(run(&failure), failed);
        assert_eq!(live.failure(), Some("503: Overloaded"));
        let mut applied = switch.clone();
        applied["type"] = json!("retry_fallback_applied");
        live.apply(&applied);
        live.apply(&json!({"type": "message_start", "message": reply}));
        live.apply(&json!({"type": "message_end", "message": reply}));
        assert_eq!((live.items(), live.failed()), (&answered[..], None));

        // The thread looks the same after it was opened again.
        let entry = |id: &str, parent: Value, message: &Value| json!({"type": "message", "id": id, "parentId": parent, "message": message});
        let entries = [
            entry("a", Value::Null, &user),
            entry("b", json!("a"), &failure),
            entry("c", json!("b"), &failure),
            json!({"type": "custom_message", "customType": "model_switch", "id": "d",
                "parentId": "c", "display": false, "details": switch}),
            entry("e", json!("d"), &reply),
        ];
        let stored = Transcript::from_entries(&entries[..3], None);
        assert_eq!((stored.items(), stored.failed()), (&failed[..], Some(1)));
        assert_eq!(Transcript::from_entries(&entries, None).items(), answered);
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
        for message in [
            json!({"role": "user", "content": "list"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "Sure"},
                {"type": "toolCall", "id": "t", "name": "bash", "arguments": {"command": "ls\n-a"}}]}),
            json!({"role": "toolResult", "toolCallId": "t", "isError": true,
                "content": [{"type": "text", "text": "denied"}]}),
        ] {
            thread.load(&message, 0);
        }
        let tool = Item::Tool {
            name: "bash".into(),
            summary: "ls".into(),
            output: "denied".into(),
            patch: None,
            images: Vec::new(),
            status: ToolStatus::Failed,
        };
        let expected = [Item::user("list"), Item::Assistant("Sure".into()), tool];
        assert_eq!(thread.items(), expected);
    }

    #[test]
    fn says_what_a_call_does() {
        let calls = [
            json!({"command": "str_replace", "reason": "Note the port"}),
            json!({"op": "done", "task": ["Fix", "Test"]}),
            json!({"questions": [{"question": "Which one?"}]}),
            json!({"op": "view"}),
        ];
        let expected = ["Note the port", "Fix", "Which one?", ""];
        assert_eq!(calls.each_ref().map(summarize), expected);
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

        let endless = [
            message("a", json!("b"), "one"),
            message("b", json!("a"), "two"),
        ];
        let thread = Transcript::from_entries(&endless, None);
        let shown = [
            Item::Older("b".into()),
            Item::user("one"),
            Item::user("two"),
        ];
        assert_eq!(thread.items(), shown);
    }

    #[test]
    fn a_later_history_keeps_the_older_messages_shown() {
        let thread = |items: &[&str], partial: bool| {
            let mut thread = Transcript::default();
            thread
                .items
                .extend(partial.then(|| Item::Older("before".into())));
            thread
                .items
                .extend(items.iter().map(|text| Item::user(text)));
            thread
        };
        let mut later = thread(&["c", "d", "e"], true);
        assert_eq!(later.continue_from(thread(&["a", "b", "c", "d"], true)), 5);
        assert_eq!(
            later.items(),
            thread(&["a", "b", "c", "d", "e"], true).items()
        );

        let mut whole = thread(&["a", "b", "c"], false);
        assert_eq!(whole.continue_from(thread(&["a", "b"], false)), 2);
        assert_eq!(whole.items().len(), 3);

        let mut other = thread(&["x"], true);
        assert_eq!(other.continue_from(thread(&["a", "b"], true)), 0);
        assert_eq!(other.items(), thread(&["x"], true).items());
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

    #[test]
    fn sums_up_a_turn_and_sizes_a_compaction() {
        let usage = |input: u64, cached: u64| {
            json!({"input": input, "cacheRead": cached, "cacheWrite": 0,
            "output": 10, "contextUsage": {"input": input + cached}})
        };
        let entry = |id: &str, parent: Value, at: &str, message: Value| {
            json!({"type": "message",
            "id": id, "parentId": parent, "timestamp": format!("1970-01-01T00:00:{at}.000Z"), "message": message})
        };
        let entries = [
            json!({"type": "compaction", "id": "a", "parentId": null, "tokensBefore": 900,
                "details": {"schema": "senpi.compaction.deterministic-fallback.v1"}}),
            entry(
                "b",
                json!("a"),
                "01",
                json!({"role": "user", "content": "go", "timestamp": 1000}),
            ),
            entry(
                "c",
                json!("b"),
                "03",
                json!({"role": "assistant", "content": [], "timestamp": 1000,
                "stopReason": "toolUse", "usage": usage(5, 45)}),
            ),
            entry(
                "d",
                json!("c"),
                "09",
                json!({"role": "assistant", "content": [], "timestamp": 6000,
                "stopReason": "stop", "usage": usage(10, 90)}),
            ),
        ];
        let thread = Transcript::from_entries(&entries, None);
        let [
            Item::Compaction(compaction),
            Item::User { .. },
            Item::Stats(stats),
        ] = thread.items()
        else {
            panic!("{:?}", thread.items());
        };
        assert_eq!(
            (compaction.before, compaction.after, compaction.lost),
            (900, Some(50), true)
        );
        assert_eq!((stats.input, stats.cached, stats.output), (150, 135, 20));
        assert_eq!((stats.duration_ms, stats.replying_ms), (8000, 5000));
    }
}

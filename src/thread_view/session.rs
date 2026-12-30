//! What the engine says about a thread, and what was asked of it. Nothing here draws
//! or needs a window.

use std::path::Path;

use chrono::{DateTime, Local, TimeDelta};

use super::{surfaces::Surfaces, *};

/// What a pending command asked for, so its response can be handled.
pub(super) enum Request {
    State,
    /// The state again, but only for the approval mode.
    Approval,
    History,
    Models,
    SetModel,
    ThinkingLevels,
    SetThinking(String),
    Prompt(Sent),
    /// Whether the engine has this message, which it didn't confirm.
    Delivery(Sent),
    /// The new text of a queued message.
    EditQueued(String),
    RemoveQueued,
    Abort,
    Resume,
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
    CancelRetry,
    CancelCompaction,
    Surfaces,
    FastMode,
    /// Told the engine that you type.
    Typing,
    Subagents,
    StopSubagent(String),
    Providers,
    /// Whoever asked gets the whole answer, also if it is a refusal.
    Reply(async_channel::Sender<Value>),
    Commands,
    /// Whether the project is trusted, and whether you asked to see it.
    Trust {
        asked: bool,
    },
    SetTrust,
    SetApproval(&'static str),
    /// Your answer to a dialog.
    Answer,
    Unload,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Phase {
    /// The engine or its history is not here yet. Typing works, sending does not.
    Opening,
    Ready,
    Stopped,
}

#[derive(Clone)]
pub(super) struct Model {
    pub(super) provider: String,
    pub(super) id: String,
    pub(super) name: SharedString,
}

pub(super) struct Question {
    pub(super) id: String,
    pub(super) text: SharedString,
    /// Each option's label and description.
    pub(super) options: Vec<(SharedString, SharedString)>,
    pub(super) multiple: bool,
    pub(super) selected: BTreeSet<usize>,
}

pub(super) struct Dialog {
    pub(super) id: String,
    /// The question tool's own id for its request.
    pub(super) request: String,
    /// Belongs to a sign-in, and ends with it.
    pub(super) sign_in: bool,
    /// What the agent wants to do. None if this isn't an approval.
    pub(super) permission: Option<String>,
    /// Questions from the agent. They stay until someone answers, also after the turn.
    pub(super) questions: Vec<Question>,
    pub(super) title: SharedString,
    /// The command, code or files that the agent asks about.
    pub(super) subject: SharedString,
    /// What else to know before you answer.
    pub(super) details: SharedString,
    /// The tool call that waits for this.
    pub(super) tool: Option<String>,
    /// What you type must not be shown or kept.
    pub(super) secret: bool,
    /// The text to start from, when the agent asks for a typed answer.
    pub(super) typed: Option<String>,
    /// Each button's label and the answer it sends.
    pub(super) choices: Vec<(SharedString, Value)>,
}

/// Why there is no connection.
pub(super) struct Outage {
    pub(super) text: SharedString,
    /// What the engine or the system said.
    pub(super) details: String,
}

/// A project with files that omo loads only if you trust it.
pub(super) struct Trust {
    pub(super) cwd: String,
    pub(super) trusted: bool,
    pub(super) files: Vec<String>,
    /// Each answer as the engine calls it, and its label.
    pub(super) choices: Vec<(String, SharedString)>,
}

pub enum ThreadEvent {
    /// Copy the thread up to this message, and continue there.
    Fork {
        /// The id of the stored message.
        before: String,
        text: String,
        images: Vec<Arc<Image>>,
    },
    /// The stored thread changed, for example its title.
    Changed,
    /// The thread with this session id got a message.
    Used(String),
    /// The agent finished a turn. Carries the start of its reply.
    Finished(String),
    /// The agent needs an answer or approval.
    Asks(String),
    /// Something went wrong that doesn't belong in the thread.
    Problem(String),
}

/// The thread as far as the engine and its files know it.
pub(super) struct Session {
    /// None until the engine opens, and after it stops or lets go of the thread.
    pub(super) engine: Option<Engine>,
    /// The model that the stored thread last used, until the engine opened it.
    pub(super) last_model: Option<String>,
    pub(super) model_id: Option<String>,
    pub(super) provider: String,
    /// How to open the thread again.
    pub(super) config: Option<EngineConfig>,
    pub(super) requests: HashMap<String, Request>,
    /// Messages that the engine hadn't accepted when the connection ended.
    pub(super) uncertain: Vec<Sent>,
    /// Where these are kept in case Vellkite quits, and the ids of the ones there.
    pub(super) outbox: Option<PathBuf>,
    pub(super) kept_messages: Vec<String>,
    /// The ids of messages from before Vellkite quit.
    pub(super) restored: HashSet<String>,
    /// Messages that the engine doesn't have, to put back in the message box.
    pub(super) returned: Vec<Sent>,
    /// The images of messages that you sent, by the message's id. The queue lacks them.
    pub(super) sent_images: HashMap<String, Vec<Arc<Image>>>,
    pub(super) transcript: Transcript,
    /// Where the engine stores the thread, once known.
    pub(super) file: Option<PathBuf>,
    pub(super) session_id: Option<String>,
    /// The thread is new, so its first message must be announced.
    pub(super) unlisted: bool,
    pub(super) events: Vec<ThreadEvent>,
    pub(super) dialogs: VecDeque<Dialog>,
    /// Messages that the agent gets later, in order.
    pub(super) queue: Vec<Queued>,
    /// New dialogs that the engine stops waiting for, and when.
    pub(super) expiring: Vec<(String, Duration)>,
    pub(super) usage: Usage,
    pub(super) compacting: bool,
    pub(super) auto_compaction: bool,
    pub(super) models: Vec<Model>,
    /// How much the model thinks, and what else it can do.
    pub(super) thinking: String,
    pub(super) thinking_levels: Vec<String>,
    /// What the agent may do without asking, in the engine's words. None if unknown.
    pub(super) approval: Option<String>,
    pub(super) subagents: Vec<Subagent>,
    /// The subagents that the engine was asked to stop.
    pub(super) stopping: HashSet<String>,
    pub(super) goal: Option<Goal>,
    /// The goal waits for you, so the agent doesn't work on it.
    pub(super) goal_waits: bool,
    pub(super) jobs: Vec<Job>,
    pub(super) problems: Vec<Problem>,
    /// The ways to sign in, once you managed the accounts.
    pub(super) providers: Vec<Provider>,
    /// The accounts of each provider, in the engine's order.
    pub(super) accounts: HashMap<String, Vec<Account>>,
    /// The providers with an account that is signed in.
    pub(super) signed_in: HashSet<String>,
    /// The accounts that made the latest reply fail.
    pub(super) failure: Vec<Problem>,
    /// The provider that you sign in to, and how far that is.
    pub(super) signing_in: Option<(String, String)>,
    /// A sign-in page to open.
    pub(super) page: Option<String>,
    pub(super) commands: Vec<Entry>,
    pub(super) surfaces: Surfaces,
    /// Asks whether you trust the project.
    pub(super) trust: Option<Trust>,
    /// The model, or what the engine is doing.
    pub(super) label: SharedString,
    pub(super) phase: Phase,
    pub(super) busy: bool,
    /// None while there is a connection, or one is being made.
    pub(super) outage: Option<Outage>,
    /// How many updates wait for the thread to continue. None if it isn't paused.
    pub(super) paused: Option<u64>,
    /// Since when the model's provider sends nothing.
    pub(super) silent: Option<DateTime<Local>>,
    /// The model answers sooner, for more of your limits.
    pub(super) fast: bool,
    /// The engine knows that you type, so it can prepare the first request.
    pub(super) typed: bool,
    /// What omo shows about the progress of jobs and subagents.
    pub(super) widgets: Vec<Widget>,
    /// When the engine repeats a failed request, while it waits for that.
    pub(super) retry: Option<String>,
    /// Your last message must be sent again in its place.
    pub(super) repeats: bool,
    /// The engine failed to store the latest message.
    pub(super) unsaved: bool,
    /// What the engine repaired in the stored thread, until the history is here.
    pub(super) recovered: Option<String>,
    /// The engine closed the thread, but it can be opened again.
    pub(super) closed: bool,
    /// The engine still works on something, and keeps the thread.
    pub(super) kept: bool,
    /// Entries read from the file, which can reach further back than the engine's answer.
    pub(super) preview: Vec<Value>,
    /// Entries that arrive while the history is being read.
    pub(super) late_entries: Vec<Value>,
}

impl Session {
    pub(super) fn new() -> Self {
        Self {
            engine: None,
            last_model: None,
            model_id: None,
            provider: String::new(),
            config: None,
            requests: HashMap::new(),
            uncertain: Vec::new(),
            outbox: None,
            kept_messages: Vec::new(),
            restored: HashSet::new(),
            returned: Vec::new(),
            sent_images: HashMap::new(),
            transcript: Transcript::default(),
            file: None,
            session_id: None,
            unlisted: false,
            events: Vec::new(),
            dialogs: VecDeque::new(),
            queue: Vec::new(),
            expiring: Vec::new(),
            usage: Usage::default(),
            compacting: false,
            auto_compaction: true,
            models: Vec::new(),
            thinking: String::new(),
            thinking_levels: Vec::new(),
            approval: None,
            subagents: Vec::new(),
            stopping: HashSet::new(),
            goal: None,
            goal_waits: false,
            jobs: Vec::new(),
            problems: Vec::new(),
            providers: Vec::new(),
            accounts: HashMap::new(),
            signed_in: HashSet::new(),
            failure: Vec::new(),
            signing_in: None,
            page: None,
            commands: Vec::new(),
            surfaces: Surfaces::default(),
            trust: None,
            label: "Starting…".into(),
            phase: Phase::Opening,
            busy: false,
            outage: None,
            paused: None,
            silent: None,
            fast: false,
            typed: false,
            widgets: Vec::new(),
            retry: None,
            repeats: false,
            unsaved: false,
            recovered: None,
            closed: false,
            kept: false,
            preview: Vec::new(),
            late_entries: Vec::new(),
        }
    }

    pub(super) fn request_accounts(&mut self) {
        for provider in accounts::PROVIDERS {
            self.request_accounts_of(provider);
        }
    }

    fn request_accounts_of(&mut self, provider: &str) {
        self.request(
            json!({"type": "get_provider_accounts", "provider": provider}),
            Request::Accounts(provider.into()),
        );
    }

    pub(super) fn request_providers(&mut self) {
        self.request(json!({"type": "get_auth_providers"}), Request::Providers);
    }

    /// Reads everything that depends on accounts and keys.
    pub(super) fn reload_accounts(&mut self) {
        self.request_accounts();
        self.request_providers();
        self.request(json!({"type": "get_available_models"}), Request::Models);
        self.request(json!({"type": "get_subscription_limits"}), Request::Limits);
    }

    /// Sends a command whose answer isn't for the thread. Without a connection, the
    /// answer never comes and the channel closes.
    pub(super) fn ask(&mut self, command: Value) -> async_channel::Receiver<Value> {
        let (asker, answer) = async_channel::bounded(1);
        self.request(command, Request::Reply(asker));
        answer
    }

    /// Follows a sign-in that started here. Other apps can start one too.
    pub(super) fn follow_sign_in(&mut self, record: &Value) {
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
    pub(super) fn stops_alone(&self, job: &Job) -> bool {
        let others = self.jobs.iter().filter(|other| other.kind != Kind::Watch);
        match job.kind {
            Kind::Cell => true,
            Kind::Command => !self.busy && others.count() == 1,
            Kind::Watch => false,
        }
    }

    /// Stops all commands and code. The engine would also stop a running turn.
    pub(super) fn stops_together(&self) -> bool {
        let stoppable = self.jobs.iter().filter(|job| job.kind != Kind::Watch);
        !self.busy && stoppable.count() > 1
    }

    fn show_activity(&mut self, lifecycle: &Value) {
        self.jobs = background::jobs(lifecycle);
        let waits = lifecycle["waitingOn"]["human"].as_array();
        self.goal_waits = waits.into_iter().flatten().any(|wait| {
            let kind = wait["kind"].as_str();
            matches!(kind, Some("goal_paused" | "goal_blocked"))
        });
    }

    pub(super) fn request_subagents(&mut self, parent: &str) {
        let command = json!({"type": "extension_request", "name": "omo.task.list",
            "data": {"parent_session_id": parent}});
        self.request(command, Request::Subagents);
    }

    pub(super) fn stop_subagent(&mut self, id: String) {
        self.stopping.insert(id.clone());
        let command = json!({"type": "extension_request", "name": "omo.task.cancel",
            "data": {"task_id": id}});
        self.request(command, Request::StopSubagent(id));
    }

    /// Reads the goal from omo's file. The engine's own words count if that fails.
    pub(super) fn read_goal(&mut self, reported: Option<&str>) {
        let (Some(file), Some(id)) = (&self.file, &self.session_id) else {
            return;
        };
        let goal = match (goal::read(file, id), reported) {
            (Err(_), Some(status)) => Ok(Some(Goal::reported(status))),
            (goal, _) => goal,
        };
        match goal {
            Ok(goal) if goal != self.goal => {
                self.goal = goal;
                self.events.push(ThreadEvent::Changed);
            }
            Ok(_) => {}
            Err(error) => self
                .transcript
                .push_notice(format!("Could not read the goal: {error:#}"), true),
        }
    }

    pub(super) fn request_thinking_levels(&mut self) {
        let command = json!({"type": "get_available_thinking_levels"});
        self.request(command, Request::ThinkingLevels);
    }

    pub(super) fn request_surfaces(&mut self) {
        self.request(json!({"type": "get_loaded_surfaces"}), Request::Surfaces);
    }

    /// Lets the engine warm the provider's cache while you write.
    pub(super) fn report_typing(&mut self) {
        if !self.typed && !self.busy && self.phase == Phase::Ready {
            self.typed = true;
            let command = json!({"type": "record_user_activity", "kind": "draft"});
            self.request(command, Request::Typing);
        }
    }

    pub(super) fn request_stats(&mut self) {
        self.request(json!({"type": "get_session_stats"}), Request::Stats);
    }

    pub(super) fn lose(&mut self, reason: &str) {
        self.disconnect();
        self.fail("The connection to omo ended.", reason.into());
    }

    pub(super) fn fail(&mut self, text: &'static str, details: String) {
        self.phase = Phase::Stopped;
        self.label = "Not running".into();
        let text = text.into();
        self.outage = Some(Outage { text, details });
    }

    pub(super) fn request(&mut self, command: Value, request: Request) {
        if let Some(engine) = &mut self.engine {
            let id = engine.send(command);
            self.requests.insert(id, request);
        }
    }

    /// Keeps the text of a change that came too late, or after someone else's.
    pub(super) fn report_unsaved(&mut self, text: &str) {
        let text = format!("Your change to the queued message wasn't saved: {text}");
        self.transcript.push_notice(text, true);
    }

    pub(super) fn edit_queued(&mut self, message: &Queued, text: String) {
        let mut command =
            json!({"type": "edit_queued_message", "queuedId": message.id, "text": text});
        if let Some(revision) = message.revision {
            command["expectedRevision"] = json!(revision);
        }
        self.request(command, Request::EditQueued(text));
    }

    pub(super) fn remove_queued(&mut self, id: &str) {
        let command = json!({"type": "dequeue_message", "queuedId": id});
        self.request(command, Request::RemoveQueued);
    }

    /// Sends a message, for the first time or again.
    pub(super) fn deliver(&mut self, sent: Sent, steer: bool) {
        let mut command =
            json!({"type": "prompt", "message": sent.text, "clientMessageId": sent.id});
        if steer {
            let behavior = if sent.later { "followUp" } else { "steer" };
            command["streamingBehavior"] = json!(behavior);
        }
        if !sent.images.is_empty() {
            let images = sent.images.iter();
            command["images"] = images.map(|image| attachments::encode(image)).collect();
            self.sent_images
                .insert(sent.id.clone(), sent.images.clone());
        }
        self.request(command, Request::Prompt(sent));
        self.keep_unconfirmed();
    }

    /// Takes over the messages that weren't confirmed when Vellkite quit.
    pub(super) fn restore_unconfirmed(&mut self, folder: PathBuf, thread: &str) {
        match outbox::load(&folder, thread) {
            Ok(messages) => {
                for sent in messages {
                    if !self.uncertain.iter().any(|known| known.id == sent.id) {
                        self.restored.insert(sent.id.clone());
                        self.uncertain.push(sent);
                    }
                }
            }
            Err(error) => {
                let text = format!("Could not read your unconfirmed messages: {error:#}");
                self.transcript.push_notice(text, true);
            }
        }
        self.kept_messages = self.uncertain.iter().map(|sent| sent.id.clone()).collect();
        self.outbox = Some(folder);
    }

    fn keep_unconfirmed(&mut self) {
        let (Some(folder), Some(thread)) = (&self.outbox, &self.session_id) else {
            return;
        };
        let pending = self.requests.values().filter_map(|request| match request {
            Request::Prompt(sent) | Request::Delivery(sent) => Some(sent),
            _ => None,
        });
        let pending = pending.chain(&self.uncertain);
        let mut pending: Vec<_> = pending
            .filter(|sent| sent.thread.as_ref() == Some(thread))
            .collect();
        pending.sort_by_key(|sent| sent.at);
        let ids: Vec<_> = pending.iter().map(|sent| sent.id.clone()).collect();
        if ids == self.kept_messages {
            return;
        }
        let saved = outbox::save(folder, thread, &pending);
        self.kept_messages = ids;
        if let Err(error) = saved {
            let text = format!(
                "If you quit now, Vellkite forgets which messages are unconfirmed: {error:#}"
            );
            self.transcript.push_once(text, true);
        }
    }

    /// Finds out which unconfirmed messages the engine has. Only the thread that they
    /// were sent to can tell.
    pub(super) fn check_uncertain(&mut self) {
        if self.engine.is_none() {
            return;
        }
        if !self.uncertain.iter().all(|sent| self.was_sent_here(sent)) {
            self.transcript.push_notice(UNCERTAIN, true);
        }
        self.check_next();
    }

    fn was_sent_here(&self, sent: &Sent) -> bool {
        let source = self.config.as_ref().map(|config| &config.source);
        matches!(source, Some(Source::Session { id, .. }) if sent.thread.as_ref() == Some(id))
    }

    /// Settles one message at a time, because the engine can swap messages that arrive
    /// together.
    fn check_next(&mut self) {
        let mut requests = self.requests.values();
        let settling =
            requests.any(|request| matches!(request, Request::Prompt(_) | Request::Delivery(_)));
        if self.engine.is_none() || self.phase != Phase::Ready || settling {
            return;
        }
        let mut uncertain = self.uncertain.iter();
        if let Some(ix) = uncertain.position(|sent| self.was_sent_here(sent)) {
            let sent = self.uncertain.remove(ix);
            let command = json!({"type": "get_effect_status", "effectId": sent.id});
            self.request(command, Request::Delivery(sent));
        }
    }

    fn receive_delivery(&mut self, mut sent: Sent, record: &Value) {
        let data = &record["data"];
        let effect = &data["effect"];
        let missing = data["found"] != true || effect["state"] == "failed";
        // You may not want an old message to be sent anymore.
        if self.restored.remove(&sent.id) && missing {
            let text = if record["success"] == true && data["found"] == false {
                "The engine didn't get your last message before Vellkite closed. The message is back in the message box."
            } else if data["found"] == true {
                "The agent didn't get your last message before Vellkite closed. The message is back in the message box."
            } else {
                "Vellkite can't tell whether the agent got the message that is back in the message box. Check before you send it again."
            };
            self.transcript.push_notice(text, true);
            self.returned.push(sent);
        } else if record["success"] == true && data["found"] == false {
            // Without a turn, the engine takes a steering message as a normal one.
            self.deliver(sent, true);
            let text = "The engine didn't have your last message, so Vellkite sent it again.";
            self.transcript.push_notice(text, false);
        } else if data["found"] != true {
            // Asking again wouldn't help.
            sent.thread = None;
            self.uncertain.push(sent);
            self.transcript.push_notice(UNCERTAIN, true);
        } else if effect["state"] == "failed" {
            self.transcript.refuse_sent(&sent.id);
            let reason = effect["outcome"]["detail"].as_str();
            let reason = reason.unwrap_or("unknown error");
            let text = format!("The agent didn't get your last message: {reason}");
            self.transcript.push_notice(text, true);
        }
    }

    pub(super) fn receive_record(&mut self, record: &Value) -> Option<Changed> {
        if record["type"] == "message_end" && record["message"]["role"] == "assistant" {
            self.failure = accounts::failure(&record["message"]);
        }
        if record["type"] == "entry_appended" && record["entry"]["type"] == "message" {
            self.unsaved = false;
        }
        let approved = record["type"] == "tool_hook_status"
            && record["phase"] == "end"
            && record["extensionPath"] == "<builtin:permission-system>";
        if approved || record["type"] == "tool_execution_end" {
            // Another app may have answered.
            let call = record["toolCallId"].as_str();
            self.dialogs
                .retain(|dialog| dialog.tool.is_none() || dialog.tool.as_deref() != call);
        }
        match record["type"].as_str()? {
            "response" => {
                self.receive_response(record);
                self.check_next();
                self.keep_unconfirmed();
            }
            "agent_start" => {
                self.busy = true;
                self.retry = None;
                self.events.push(ThreadEvent::Changed);
            }
            "session_info_changed" => self.events.push(ThreadEvent::Changed),
            "agent_settled" => {
                self.events.push(ThreadEvent::Changed);
                if self.busy {
                    let reply = self.transcript.last_reply().unwrap_or_default();
                    let text = match (self.transcript.failure(), self.jobs.first()) {
                        (Some(reason), _) => format!("The reply failed: {reason}"),
                        (None, Some(job)) => format!("Waiting for “{}”. {reply}", job.title),
                        (None, None) => reply.into(),
                    };
                    self.events.push(ThreadEvent::Finished(text));
                    self.request_accounts();
                }
                self.busy = false;
                self.retry = None;
                self.silent = None;
                // Another app may have answered these.
                self.dialogs
                    .retain(|dialog| !dialog.questions.is_empty() || dialog.sign_in);
            }
            "provider_wait" => {
                let since = record["silentSince"].as_i64();
                let since = since.and_then(DateTime::from_timestamp_millis);
                self.silent = since.map(|time| time.with_timezone(&Local));
            }
            "service_tier_changed" => self.fast = record["fastMode"] == true,
            "auto_retry_start" | "summarization_retry_scheduled" => self.show_retry(record),
            "auto_retry_end"
            | "summarization_retry_attempt_start"
            | "summarization_retry_finished" => self.retry = None,
            "transcript_write_failed" if !self.unsaved => {
                self.unsaved = true;
                let reason = record["errorMessage"].as_str().unwrap_or("unknown error");
                let text = format!(
                    "omo can't save new messages of this thread, so they will be missing when you open it again: {reason}"
                );
                self.transcript.push_notice(text, true);
            }
            // While the thread can't be saved, extensions fail for the same reason.
            "extension_error" if !self.unsaved => {
                let notice = &record["notice"];
                let parts = [&notice["title"], &notice["detail"]];
                let parts: Vec<_> = parts.iter().filter_map(|part| part.as_str()).collect();
                self.transcript
                    .push_once(parts.join(": "), notice["kind"] == "user");
            }
            "session_recovered" => {
                let text = record["notice"].as_str().unwrap_or_default().to_string();
                if self.phase == Phase::Opening {
                    self.recovered = Some(text);
                } else {
                    self.transcript.push_once(text, true);
                }
            }
            "session_paused" => self.paused = record["noticeCount"].as_u64(),
            // The engine also sends these for updates that the agent got after a pause.
            "session_notice" if self.paused.is_some() => {
                self.paused = record["noticeCount"].as_u64();
            }
            "session_resumed" => self.paused = None,
            "queue_update" => self.queue = queued(&record["ordered"]),
            "turn_end" => self.request_stats(),
            "question_resolved" => {
                let request = &record["requestId"];
                self.dialogs.retain(|dialog| *request != *dialog.request);
            }
            "secret_input_settled" => {
                self.dialogs.retain(|dialog| record["id"] != *dialog.id);
            }
            "session_lifecycle" => {
                self.show_activity(&record["lifecycle"]);
                self.events.push(ThreadEvent::Changed);
            }
            "commands_changed" => self.commands = picker::entries(&record["commands"]),
            "loaded_surfaces_changed" => self.request_surfaces(),
            "auth_accounts_changed" => self.request_accounts(),
            "auth_login_url" | "device_code" | "auth_login_progress" | "auth_login_end" => {
                self.follow_sign_in(record);
            }
            "subscription_limits" => self.usage.update_account(record),
            "extension_event" if record["name"] == "omo.task.updated" => {
                let tasks = record["data"]["tasks"].as_array().into_iter().flatten();
                subagents::update(&mut self.subagents, tasks);
            }
            "extension_event" if record["name"] == "job_widget_state" => {
                if let Some(widgets) = widgets::widgets(&record["data"]) {
                    self.widgets = widgets;
                }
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
                    let reason = reason.unwrap_or("omo gave no reason.");
                    self.fail("omo closed this thread.", reason.into());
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
                    let text = question.unwrap_or(&dialog.title);
                    let subject = dialog.subject.lines().next().unwrap_or_default();
                    let text = format!("{text} {subject}").trim().to_string();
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

    pub(super) fn receive_response(&mut self, record: &Value) {
        let Some(request) = record["id"]
            .as_str()
            .and_then(|id| self.requests.remove(id))
        else {
            return;
        };
        if let Request::Reply(asker) = &request {
            // Fails only if whoever asked is gone.
            let _ = asker.try_send(record.clone());
        }
        if record["success"] != true {
            let action = match request {
                Request::Delivery(sent) => return self.receive_delivery(sent, record),
                // The engine got the message just before Vellkite sent it again.
                Request::Prompt(_) if record["errorCode"] == "client_message_id_conflict" => {
                    return;
                }
                Request::Prompt(sent) => {
                    self.transcript.push_sent(&sent);
                    self.transcript.refuse_sent(&sent.id);
                    let text = sent.text;
                    let error = record["error"].as_str().unwrap_or_default();
                    if error.contains("is an interactive command") {
                        let command = text.split_whitespace().next().unwrap_or_default();
                        let text = format!("{command} works only in the terminal version of omo.");
                        self.transcript.push_notice(text, false);
                        return;
                    }
                    "Message not sent"
                }
                Request::EditQueued(text) => {
                    self.report_unsaved(&text);
                    "Could not change the queued message"
                }
                Request::RemoveQueued => "Could not remove the queued message",
                Request::Abort => "Could not stop",
                Request::Resume => "Could not resume",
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
                    if record["error"] == "Compaction cancelled" {
                        self.transcript.push_notice("Canceled compacting.", false);
                        return;
                    }
                    "Could not compact"
                }
                Request::Surfaces => "Could not list the extensions and MCP servers",
                Request::FastMode => "Could not change fast mode",
                // This omo can't prepare a request.
                Request::Typing if is_unknown(record) => return,
                Request::Typing => "Could not tell omo that you are typing",
                Request::CancelRetry => "Could not cancel the retry",
                Request::CancelCompaction => "Could not cancel compacting",
                Request::Retry if record["errorCode"] == "leaf_not_assistant" => {
                    self.repeats = true;
                    return;
                }
                Request::Retry => "Could not retry",
                Request::Command => "The engine refused the command",
                // This omo runs without subagents.
                Request::Subagents if is_unknown(record) => return,
                Request::Subagents => "Could not list the subagents",
                Request::StopSubagent(id) => {
                    self.stopping.remove(&id);
                    "Could not stop the subagent"
                }
                Request::Providers => "Could not list the ways to sign in",
                Request::Reply(_) => return,
                Request::Accounts(_) => "Could not list the accounts",
                Request::Unblock(_) => "Could not unblock the account",
                Request::SignIn => {
                    self.signing_in = None;
                    "Could not sign in"
                }
                Request::CancelSignIn => "Could not cancel the sign-in",
                Request::StopJob => "Could not stop the background job",
                Request::Commands => "Could not list the skills and commands",
                Request::Trust { .. } => "Could not read whether the project is trusted",
                Request::SetTrust => "Could not save whether the project is trusted",
                Request::SetApproval(_) => "Could not change the approval mode",
                Request::Answer => {
                    let error = record["error"].as_str().unwrap_or_default();
                    let late = ["unknown_extension_ui_request", "question_already_resolved"];
                    if late.contains(&error) {
                        let text = "Your answer came too late. The question had ended or was answered in another app.";
                        self.transcript.push_notice(text, true);
                        return;
                    }
                    "Could not answer"
                }
                Request::AutoCompaction(_) => "Could not change automatic compaction",
                Request::Unload => {
                    self.kept = true;
                    return;
                }
                Request::History => {
                    self.phase = Phase::Ready;
                    self.check_uncertain();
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
                self.queue = queued(&data["ordered"]);
                self.busy = data["isStreaming"] == true;
                self.paused = data["pausedNoticeCount"]
                    .as_u64()
                    .filter(|_| data["paused"] == true);
                // The engine still names the last wait after someone canceled it.
                if self.busy {
                    self.show_retry(&data["retryWait"]);
                }
                self.compacting = data["isCompacting"] == true;
                self.auto_compaction = data["autoCompactionEnabled"] != false;
                self.show_model(&data["model"]);
                self.show_thinking(&data["thinkingLevel"]);
                self.fast = data["fastMode"] == true;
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
                self.show_activity(&data["lifecycle"]);
                self.apply_auto_compaction();
                self.read_goal(None);
            }
            Request::Approval => self.show_approval(data),
            Request::Resume if data["resumed"] != true => {
                let reason = data["reason"].as_str().unwrap_or("unknown reason");
                let text = format!("Could not resume: {}", reason.replace('_', " "));
                self.transcript.push_notice(text, true);
            }
            Request::EditQueued(text) if data["status"] != "edited" => self.report_unsaved(&text),
            Request::RemoveQueued if data["status"] != "removed" => {
                let text = "The message wasn't queued anymore, so Vellkite couldn't remove it.";
                self.transcript.push_notice(text, true);
            }
            Request::EditQueued(_) | Request::RemoveQueued => {}
            Request::Prompt(sent) => {
                // The engine ran it as a command, and echoes no message.
                if data["disposition"] == "handled" {
                    self.transcript.push_sent(&sent);
                }
                self.unlisted = false;
                let mut uncertain = std::mem::take(&mut self.uncertain);
                uncertain.retain(|sent| self.was_sent_here(sent));
                self.uncertain = uncertain;
                self.events
                    .extend(self.session_id.clone().map(ThreadEvent::Used));
            }
            Request::Command => {}
            Request::Subagents => {
                let tasks = data["tasks"].as_array().into_iter().flatten();
                subagents::update(&mut self.subagents, tasks);
            }
            Request::StopSubagent(id) => {
                self.stopping.remove(&id);
                let kind = data["kind"].as_str();
                if !matches!(kind, Some("cancelled" | "noop")) {
                    let reason = data["reason"].as_str().or(data["error"].as_str());
                    let reason = reason.unwrap_or("unknown reason");
                    let text = format!("Could not stop the subagent: {reason}");
                    self.transcript.push_notice(text, true);
                }
            }
            Request::Providers => {
                self.providers = accounts::providers(data);
                let others = self.providers.iter().filter(|provider| {
                    let known = accounts::PROVIDERS.contains(&&*provider.id);
                    provider.subscription && provider.configured && !known
                });
                let others: Vec<_> = others.map(|provider| provider.id.clone()).collect();
                for provider in others {
                    self.request_accounts_of(&provider);
                }
            }
            Request::Reply(_) => {}
            Request::Accounts(provider) => {
                self.problems.retain(|known| known.provider != provider);
                self.problems
                    .extend(accounts::problems(&provider, &data["accounts"]));
                self.accounts
                    .insert(provider.clone(), accounts::accounts(data));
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
            Request::Trust { asked } => self.ask_trust(data, asked),
            Request::SetTrust => {
                self.trust = None;
                let text = if data["projectTrusted"] == true {
                    "You trust this project. omo loaded its files."
                } else {
                    "You don't trust this project. To change that, use /trust."
                };
                self.transcript.push_notice(text, false);
                self.request(json!({"type": "get_commands"}), Request::Commands);
            }
            Request::SetApproval(mode) => {
                self.approval = Some(mode.into());
                if let Some(config) = &mut self.config {
                    config.permission = Some(mode);
                }
                let saved = self.session_id.as_ref();
                let saved = saved.map(|id| threads::set_approval(id, mode));
                if let Some(Err(error)) = saved {
                    let text = format!(
                        "The approval mode counts only until the thread closes, because Vellkite could not save it: {error:#}"
                    );
                    self.transcript.push_notice(text, true);
                }
                self.events.push(ThreadEvent::Changed);
            }
            Request::SignIn | Request::CancelSignIn | Request::Answer => {}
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
            Request::Delivery(sent) => self.receive_delivery(sent, record),
            Request::History | Request::Abort | Request::Resume | Request::SetModel => {}
            Request::Compact | Request::Retry | Request::CancelCompaction => {}
            // An event tells the new mode.
            Request::FastMode | Request::Typing => {}
            Request::CancelRetry => self.retry = None,
            Request::Surfaces => self.surfaces = Surfaces::new(data),
            Request::Unload => self.kept = true,
        }
    }

    pub(super) fn request_trust(&mut self, asked: bool) {
        self.request(
            json!({"type": "get_project_trust"}),
            Request::Trust { asked },
        );
    }

    /// The engine never asks this by itself. It skips the files until someone decides.
    fn ask_trust(&mut self, data: &Value, asked: bool) {
        let undecided = data["basis"] == "untrusted" && data["saved"].is_null();
        let locked = data["locked"] == true;
        if !asked && (locked || !undecided) {
            return;
        }
        if locked || data["requiresTrust"] != true {
            let text = if locked {
                "omo was started with a fixed answer to whether it trusts projects."
            } else {
                "This project has no files that need your trust."
            };
            self.transcript.push_notice(text, false);
            return;
        }
        let cwd = data["cwd"].as_str().unwrap_or_default();
        let files = data["trustGatedPaths"].as_array().into_iter().flatten();
        let files = files.filter_map(Value::as_str).map(|file| {
            let inside = Path::new(file).strip_prefix(cwd);
            inside.map_or(file.into(), |inside| inside.display().to_string())
        });
        let choices = data["choices"].as_array().into_iter().flatten();
        let choices = choices.filter_map(|choice| {
            let label = choice["label"].as_str()?.to_string();
            Some((choice["choice"].as_str()?.to_string(), label.into()))
        });
        self.trust = Some(Trust {
            trusted: data["projectTrusted"] == true,
            files: files.collect(),
            choices: choices.collect(),
            cwd: cwd.into(),
        });
    }

    /// Keeps when the engine tries again. It switches to another model without a wait.
    fn show_retry(&mut self, wait: &Value) {
        let delay = wait["delayMs"].as_f64().filter(|delay| *delay > 0.);
        self.retry = delay.map(|delay| {
            let until = wait["until"].as_str().and_then(|time| time.parse().ok());
            let until: DateTime<Local> =
                until.unwrap_or_else(|| Local::now() + TimeDelta::milliseconds(delay as i64));
            format!(
                "The model request failed. Retry {} of {} at {}.",
                wait["attempt"],
                wait["maxAttempts"],
                until.format("%H:%M:%S")
            )
        });
    }

    pub(super) fn show_thinking(&mut self, level: &Value) {
        if let Some(level) = level.as_str() {
            self.thinking = level.into();
        }
    }

    pub(super) fn request_approval(&mut self) {
        self.request(json!({"type": "get_state"}), Request::Approval);
    }

    /// Older engines only name the mode that was asked for. The one that counts is null
    /// if omo's settings are invalid.
    pub(super) fn show_approval(&mut self, state: &Value) {
        let mode = state
            .get("effectivePermissionPreset")
            .unwrap_or(&state["permissionPreset"]);
        self.approval = mode.as_str().map(str::to_string);
    }

    pub(super) fn show_model(&mut self, model: &Value) {
        self.provider = model["provider"].as_str().unwrap_or_default().into();
        self.model_id = model["id"].as_str().map(str::to_string);
        self.label = model["name"]
            .as_str()
            .unwrap_or("No model selected")
            .to_string()
            .into();
    }

    /// The thread's own setting wins over the engine's, which forgets it on closing.
    pub(super) fn apply_auto_compaction(&mut self) {
        let Some(id) = &self.session_id else { return };
        match threads::auto_compaction(id) {
            Ok(Some(on)) if on != self.auto_compaction => self.request_auto_compaction(on),
            Ok(_) => {}
            Err(error) => self.transcript.push_notice(format!("{error:#}"), true),
        }
    }

    pub(super) fn request_auto_compaction(&mut self, on: bool) {
        let command = json!({"type": "set_auto_compaction", "enabled": on});
        self.request(command, Request::AutoCompaction(on));
    }

    pub(super) fn finish_compaction(&mut self, record: &Value) {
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

    /// Sends your answer to a dialog that is no longer shown.
    pub(super) fn answer(&mut self, dialog: &Dialog, mut answer: Value) {
        let Some(engine) = &self.engine else { return };
        let mut id = dialog.id.clone();
        if dialog.secret {
            answer["secret"] = json!(true);
            answer["uiRequestId"] = json!(id);
            id = format!("answer-{id}");
            answer["answerId"] = json!(id);
        }
        engine.answer(&id, answer);
        self.requests.insert(id, Request::Answer);
    }

    /// Takes away a dialog that the engine no longer waits for.
    pub(super) fn expire(&mut self, id: &str) {
        let found = self.dialogs.iter().position(|dialog| dialog.id == id);
        if let Some(dialog) = found.and_then(|ix| self.dialogs.remove(ix)) {
            let text = format!("Nobody answered in time: {}", dialog.title);
            self.transcript.push_notice(text, false);
        }
    }

    pub(super) fn receive_ui_request(&mut self, record: &Value) {
        // An open request comes again with the state after connecting.
        if self.dialogs.iter().any(|dialog| record["id"] == *dialog.id) {
            return;
        }
        let text = |key: &str| record[key].as_str().unwrap_or_default().to_string();
        let cancel = || ("Cancel".into(), json!({"cancelled": true}));
        let choices = match record["method"].as_str() {
            Some("setStatus") => {
                // The engine sends this whenever the goal changes.
                if record["statusKey"] == "goal" {
                    self.read_goal(record["statusText"].as_str());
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
                // An approval has Deny for that.
                if record["permissionRequest"].is_null() {
                    choices.push(cancel());
                }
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
        let mut title = [text("title"), text("message")].join("\n");
        let (mut subject, mut details) = (String::new(), Vec::new());
        if record["permissionRequest"].is_object() {
            (title, subject, details) = describe_approval(&record["permissionRequest"]);
        }
        // A question says itself when it ends.
        let timeout = record["timeout"].as_u64().map(Duration::from_millis);
        if let Some(timeout) = timeout.filter(|_| record["method"] != "question") {
            let end = (Local::now() + timeout).format("%H:%M:%S");
            details.push(format!("omo waits for an answer until {end}."));
            self.expiring.push((text("id"), timeout));
        }
        let typed = matches!(record["method"].as_str(), Some("input" | "editor"));
        let questions = record["questions"].as_array().into_iter().flatten();
        self.dialogs.push_back(Dialog {
            id: text("id"),
            request: text("requestId"),
            // A prompt of a sign-in names who asked for it, and belongs to no tool.
            sign_in: self.signing_in.is_some()
                && record["raisedBy"].is_string()
                && record["toolCallId"].is_null(),
            permission: record["permissionRequest"]["permission"]
                .as_str()
                .map(str::to_string),
            questions: questions.map(Question::new).collect(),
            typed: typed.then(|| text("prefill")),
            title: title.trim().to_string().into(),
            subject: subject.into(),
            details: details.join("\n").into(),
            tool: record["toolCallId"].as_str().map(str::to_string),
            secret: record["secret"] == true,
            choices,
        });
    }

    pub(super) fn status(&self) -> Option<&'static str> {
        self.work().or(self.paused.map(|_| "Paused"))
    }

    /// What the engine still does for the thread, or waits for.
    pub(super) fn work(&self) -> Option<&'static str> {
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

    /// How to open the thread again. Once a new thread or a copy has a file, opening
    /// another one could give the agent a message twice.
    pub(super) fn resume_config(&self) -> Option<EngineConfig> {
        let mut config = self.config.clone()?;
        if let (Some(file), Some(id)) = (self.file.clone(), self.session_id.clone())
            && (!self.unlisted || file.exists())
        {
            config.source = Source::Session { file, id };
        }
        Some(config)
    }

    pub(super) fn disconnect(&mut self) {
        self.engine = None;
        self.busy = false;
        self.paused = None;
        self.silent = None;
        self.widgets.clear();
        self.retry = None;
        self.trust = None;
        self.unsaved = false;
        self.compacting = false;
        let requests = self.requests.drain();
        self.uncertain
            .extend(requests.filter_map(|(_, request)| match request {
                Request::Prompt(sent) | Request::Delivery(sent) => Some(sent),
                _ => None,
            }));
        self.uncertain.sort_by_key(|sent| sent.at);
        self.stopping.clear();
        self.approval = None;
        self.dialogs.clear();
        self.queue.clear();
        self.jobs.clear();
        self.signing_in = None;
        self.late_entries.clear();
        self.preview.clear();
    }
}

/// A message that waits until the agent can take it.
#[derive(Clone)]
pub(super) struct Queued {
    pub(super) id: String,
    /// The id that the app which sent it gave it.
    pub(super) sent_id: Option<String>,
    pub(super) text: SharedString,
    /// Tells whether another app changed it meanwhile.
    pub(super) revision: Option<u64>,
    /// The agent gets it only when it is done with everything else.
    pub(super) later: bool,
}

fn is_unknown(refusal: &Value) -> bool {
    let error = refusal["error"].as_str().unwrap_or_default();
    error.starts_with("Unknown extension RPC request")
}

fn queued(ordered: &Value) -> Vec<Queued> {
    let messages = ordered.as_array().into_iter().flatten();
    let messages = messages.filter_map(|message| {
        Some(Queued {
            id: message["queuedId"].as_str()?.to_string(),
            sent_id: message["clientMessageId"].as_str().map(str::to_string),
            text: message["text"].as_str()?.to_string().into(),
            revision: message["revision"].as_u64(),
            later: message["mode"] == "followUp",
        })
    });
    messages.collect()
}

/// The question of an approval, what it is about, and what the answers mean.
fn describe_approval(request: &Value) -> (String, String, Vec<String>) {
    let list = |value: &Value, separator: &str| {
        let values = value.as_array().into_iter().flatten();
        let values: Vec<_> = values.filter_map(Value::as_str).collect();
        values.join(separator)
    };
    let title = match request["permission"].as_str().unwrap_or("this") {
        "edit" => "Allow the agent to change this file?".into(),
        "read" => "Allow the agent to read this?".into(),
        "bash" => "Allow the agent to run this command?".into(),
        "eval" => "Allow the agent to run this code?".into(),
        "external_directory" => "Allow the agent to use this folder outside the project?".into(),
        other => format!("Allow the agent to use {other}?"),
    };
    let subject = request["preview"]["text"].as_str().map(str::to_string);
    let subject = subject.unwrap_or_else(|| list(&request["target"]["values"], "\n"));
    let mut details = Vec::new();
    details.extend(request["description"].as_str().map(str::to_string));
    let always = list(&request["always"], ", ");
    if always == "*" {
        details.push("Allow always counts for every request of this kind in this project.".into());
    } else if !always.is_empty() {
        details.push(format!("Allow always counts for this project: {always}"));
    }
    let wider = &request["widerAlways"];
    if let Some(label) = wider["label"].as_str() {
        details.push(format!("{label}: {}", list(&wider["patterns"], ", ")));
    }
    match request["pendingRejectCount"].as_u64() {
        None | Some(0) => {}
        Some(1) => details.push("Deny also refuses 1 other request.".into()),
        Some(count) => details.push(format!("Deny also refuses {count} other requests.")),
    }
    (title, subject, details)
}

impl Question {
    pub(super) fn new(record: &Value) -> Self {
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

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn session() -> (Session, std::sync::mpsc::Receiver<String>) {
        let (engine, sent) = Engine::recording();
        let mut session = Session::new();
        session.engine = Some(engine);
        session.phase = Phase::Ready;
        (session, sent)
    }

    #[test]
    fn only_some_endings_open_the_thread_again() {
        for (reason, again) in [("idle_evicted", true), ("deleted", false)] {
            let (mut session, _sent) = session();
            session.receive_record(&json!({"type": "session_closed", "reason": reason}));
            assert_eq!(session.closed, again);
            assert_eq!(session.engine.is_none(), !again);
            assert_eq!(session.phase == Phase::Stopped, !again);
        }
    }

    #[test]
    fn follows_the_provider_fast_mode_and_jobs() {
        let (mut session, _sent) = session();
        session.receive_record(&json!({"type": "agent_start"}));
        session.receive_record(&json!({"type": "provider_wait", "silentSince": 1000}));
        let since = session.silent.map(|since| since.timestamp_millis());
        assert_eq!(since, Some(1000));
        session.receive_record(&json!({"type": "provider_wait"}));
        assert!(session.silent.is_none());

        session.receive_record(&json!({"type": "service_tier_changed", "fastMode": true}));
        assert!(session.fast);

        let report = |jobs: Value, version: u8| {
            json!({"type": "extension_event", "name": "job_widget_state",
                "data": {"v": version, "jobs": jobs}})
        };
        session.receive_record(&report(json!([{"id": "bash_1", "view": {}}]), 1));
        session.receive_record(&report(json!([]), 2));
        assert_eq!(session.widgets.len(), 1);
        session.receive_record(&report(json!([]), 1));
        assert!(session.widgets.is_empty());
    }

    #[test]
    fn reports_typing_once_and_not_during_a_turn() {
        let (mut session, sent) = session();
        session.busy = true;
        session.report_typing();
        assert!(sent.try_recv().is_err());
        session.busy = false;
        session.report_typing();
        session.report_typing();
        assert!(sent.try_recv().unwrap().contains("record_user_activity"));
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn follows_a_pause_and_what_waits_for_its_end() {
        let (mut session, _sent) = session();
        let mut state = |paused: bool| {
            session.request(json!({"type": "get_state"}), Request::State);
            let id = session.requests.keys().next().unwrap().clone();
            // The engine still names the count of a pause that is over.
            let data = json!({"paused": paused, "pausedNoticeCount": 3});
            session.receive_record(
                &json!({"type": "response", "id": id, "success": true, "data": data}),
            );
            session.paused
        };
        assert_eq!((state(true), state(false)), (Some(3), None));
        for (record, paused) in [
            (json!({"type": "session_paused", "noticeCount": 0}), Some(0)),
            (json!({"type": "session_notice", "noticeCount": 1}), Some(1)),
            (json!({"type": "session_resumed"}), None),
            (json!({"type": "session_notice", "noticeCount": 0}), None),
        ] {
            session.receive_record(&record);
            assert_eq!(session.paused, paused);
        }
    }

    #[test]
    fn tells_when_a_failed_request_is_repeated() {
        let (mut session, _sent) = session();
        let wait = json!({"type": "auto_retry_start", "attempt": 1, "maxAttempts": 5,
            "delayMs": 2000.5});
        for end in ["agent_start", "auto_retry_end", "agent_settled"] {
            session.receive_record(&wait);
            let text = session.retry.clone().unwrap();
            assert!(text.contains("Retry 1 of 5 at "), "{text}");
            session.receive_record(&json!({"type": end}));
            assert_eq!(session.retry, None);
        }
        let mut switch = wait.clone();
        switch["delayMs"] = json!(0);
        session.receive_record(&switch);
        assert_eq!(session.retry, None);
    }

    #[test]
    fn asks_about_trust_only_if_nobody_decided() {
        let ask = |asked: bool, change: Value| {
            let (mut session, _sent) = session();
            let mut data = json!({"cwd": "/p", "projectTrusted": false, "basis": "untrusted",
                "requiresTrust": true, "saved": null, "locked": false,
                "trustGatedPaths": ["/p/.agents/skills", "/.agents/skills"],
                "choices": [{"choice": "trust", "label": "Trust"}]});
            for (key, value) in change.as_object().unwrap() {
                data[key] = value.clone();
            }
            session.request_trust(asked);
            let id = session.requests.keys().next().unwrap().clone();
            session.receive_record(
                &json!({"type": "response", "id": id, "success": true, "data": data}),
            );
            (session.trust, session.transcript.items().len())
        };
        let (trust, _) = ask(false, json!({}));
        let trust = trust.unwrap();
        assert_eq!(trust.files, [".agents/skills", "/.agents/skills"]);
        assert_eq!(trust.choices, [("trust".into(), "Trust".into())]);

        let refused = json!({"saved": {"trusted": false}});
        let full_access = json!({"basis": "decided", "projectTrusted": true});
        for decided in [refused, full_access] {
            assert!(ask(false, decided.clone()).0.is_none());
            assert!(ask(true, decided).0.is_some());
        }
        let nothing = json!({"basis": "vacuous", "requiresTrust": false});
        for fixed in [nothing, json!({"locked": true})] {
            let (trust, notices) = ask(false, fixed.clone());
            assert!(trust.is_none() && notices == 0);
            let (trust, notices) = ask(true, fixed);
            assert!(trust.is_none() && notices == 1);
        }
    }

    #[test]
    fn an_approval_says_what_it_allows_until_someone_answers() {
        let prompt = json!({"type": "extension_ui_request", "id": "d", "method": "select",
            "title": "Permission required: bash", "options": ["Allow once", "Deny"],
            "toolCallId": "t", "raisedBy": "agent", "permissionRequest": {
                "permission": "bash", "always": ["git *"], "description": "Shows changes",
                "target": {"kind": "command", "values": ["git diff"]},
                "preview": {"language": "bash", "text": "git diff\ngit log"},
                "pendingRejectCount": 2}});
        let hook = |extension: &str| {
            json!({"type": "tool_hook_status", "phase": "end",
            "toolCallId": "t", "extensionPath": extension})
        };
        let (mut session, _sent) = session();
        session.receive_record(&prompt);
        session.receive_record(&hook("<builtin:hooks>"));
        let dialog = &session.dialogs[0];
        assert_eq!(&*dialog.title, "Allow the agent to run this command?");
        assert_eq!(&*dialog.subject, "git diff\ngit log");
        assert_eq!(
            &*dialog.details,
            "Shows changes\nAllow always counts for this project: git *\nDeny also refuses 2 other requests."
        );
        assert_eq!(dialog.choices.len(), 2);
        assert!(matches!(&session.events[0], ThreadEvent::Asks(text)
            if text == "Allow the agent to run this command? git diff"));
        session.receive_record(&hook("<builtin:permission-system>"));
        assert!(session.dialogs.is_empty());
    }

    #[test]
    fn a_secret_goes_only_into_its_answer() {
        let (mut session, sent) = session();
        let prompt = json!({"type": "extension_ui_request", "id": "d", "method": "input",
            "secret": true, "title": "Key", "timeout": 1000});
        session.receive_record(&prompt);
        assert_eq!(session.expiring.len(), 1);
        let dialog = session.dialogs.pop_front().unwrap();
        session.answer(&dialog, json!({"value": "x"}));
        let answer: Value = serde_json::from_str(&sent.try_recv().unwrap()).unwrap();
        let expected = json!({"type": "extension_ui_response", "id": "answer-d",
            "answerId": "answer-d", "uiRequestId": "d", "secret": true, "value": "x"});
        assert_eq!(answer, expected);
        session.receive_record(
            &json!({"type": "response", "id": "answer-d", "success": false,
            "error": "unknown_extension_ui_request"}),
        );
        let Some(Item::Notice { text, .. }) = session.transcript.items().last() else {
            panic!("no notice");
        };
        assert!(text.contains("too late"));
        session.receive_record(&prompt);
        session.receive_record(&json!({"type": "secret_input_settled", "id": "d"}));
        assert!(session.dialogs.is_empty());
    }

    #[test]
    fn warns_once_while_messages_are_not_saved() {
        let (mut session, _sent) = session();
        let failed = json!({"type": "transcript_write_failed", "errorMessage": "disk full"});
        let extension = json!({"type": "extension_error",
            "notice": {"kind": "unexpected", "title": "Went wrong", "detail": "disk full"}});
        for record in [&failed, &failed, &extension] {
            session.receive_record(record);
        }
        assert_eq!(session.transcript.items().len(), 1);
        let saved = json!({"type": "entry_appended", "entry": {"type": "message"}});
        for record in [&saved, &extension, &extension, &failed] {
            session.receive_record(record);
        }
        let errors = session.transcript.items().iter().map(|item| match item {
            Item::Notice { error, .. } => *error,
            _ => panic!("not a notice"),
        });
        assert_eq!(errors.collect::<Vec<_>>(), [true, false, true]);
    }

    #[test]
    fn a_failed_reply_is_announced_as_one() {
        let (mut session, _sent) = session();
        for record in [
            json!({"type": "agent_start"}),
            json!({"type": "message_end", "message": {"role": "assistant", "content": [],
                "stopReason": "error", "errorMessage": "No network"}}),
            json!({"type": "agent_settled"}),
        ] {
            session.receive_record(&record);
        }
        let told = session.events.iter().find_map(|event| match event {
            ThreadEvent::Finished(text) => Some(&**text),
            _ => None,
        });
        assert_eq!(told, Some("The reply failed: No network"));
    }

    #[test]
    fn a_lost_engine_leaves_nothing_pending_but_the_message() {
        let (mut session, _sent) = session();
        session.busy = true;
        session.paused = Some(1);
        session.compacting = true;
        session.stopping.insert("st_1".into());
        session.approval = Some("ask".into());
        let sent = Sent {
            id: "m".into(),
            thread: None,
            text: "hi".into(),
            images: Vec::new(),
            at: 1,
            later: false,
        };
        session.request(json!({"type": "prompt"}), Request::Prompt(sent));
        session.request(json!({"type": "compact"}), Request::Compact);
        session.lose("gone");
        assert!(session.requests.is_empty() && session.stopping.is_empty());
        assert!(!session.busy && !session.compacting && session.paused.is_none());
        assert_eq!((session.status(), session.approval), (None, None));
        let uncertain: Vec<_> = session.uncertain.iter().map(|sent| &*sent.text).collect();
        assert_eq!(uncertain, ["hi"]);
    }

    #[test]
    fn a_message_from_before_quitting_comes_back_instead_of_being_sent() {
        let folder = std::env::temp_dir().join(format!("vk-restored-{}", std::process::id()));
        let config = EngineConfig {
            program: "omo".into(),
            cwd: PathBuf::new(),
            source: Source::Session {
                file: PathBuf::new(),
                id: "t".into(),
            },
            permission: None,
        };
        let kept = || outbox::load(&folder, "t").unwrap().len();
        let (mut before, _sent) = session();
        before.session_id = Some("t".into());
        before.restore_unconfirmed(folder.clone(), "t");
        for id in ["lost", "got"] {
            let sent = Sent {
                id: id.into(),
                thread: Some("t".into()),
                text: id.into(),
                images: Vec::new(),
                at: 1,
                later: false,
            };
            before.deliver(sent, false);
        }
        assert_eq!(kept(), 2);
        drop(before);

        let (mut session, sent) = session();
        let next = || serde_json::from_str::<Value>(&sent.try_recv().unwrap()).unwrap();
        session.config = Some(config);
        session.session_id = Some("t".into());
        session.restore_unconfirmed(folder.clone(), "t");
        session.check_uncertain();
        for _ in 0..2 {
            let asked = next();
            assert_eq!(asked["type"], "get_effect_status");
            let data = if asked["effectId"] == "got" {
                json!({"found": true, "effect": {"state": "done"}})
            } else {
                json!({"found": false})
            };
            session.receive_record(
                &json!({"type": "response", "id": asked["id"], "success": true, "data": data}),
            );
        }
        assert!(sent.try_recv().is_err());
        let left = kept();
        fs::remove_dir_all(&folder).unwrap();
        let returned: Vec<_> = session.returned.iter().map(|sent| &*sent.text).collect();
        assert_eq!((returned, left), (vec!["lost"], 0));
    }

    #[test]
    fn unconfirmed_messages_are_settled_one_after_another() {
        let (mut session, sent) = session();
        let next = || serde_json::from_str::<Value>(&sent.try_recv().unwrap()).unwrap();
        session.config = Some(EngineConfig {
            program: "omo".into(),
            cwd: PathBuf::new(),
            source: Source::Session {
                file: PathBuf::new(),
                id: "t".into(),
            },
            permission: None,
        });
        session.uncertain = ["a", "b"]
            .map(|id| Sent {
                id: id.into(),
                thread: Some("t".into()),
                text: id.into(),
                images: Vec::new(),
                at: 1,
                later: false,
            })
            .into();
        session.check_uncertain();
        let asked = next();
        assert_eq!(asked["effectId"], "a");
        assert!(sent.try_recv().is_err());
        let mut answer = |to: &Value, data: Value| {
            let id = &to["id"];
            session.receive_record(
                &json!({"type": "response", "id": id, "success": true, "data": data}),
            );
        };
        answer(&asked, json!({"found": false}));
        let again = next();
        assert_eq!(
            (&again["message"], &again["streamingBehavior"]),
            (&json!("a"), &json!("steer"))
        );
        assert!(sent.try_recv().is_err());
        answer(&again, json!({"disposition": "started"}));
        let asked = next();
        assert_eq!(asked["effectId"], "b");

        // The engine can't tell. It isn't asked again.
        answer(&asked, json!({}));
        assert!(sent.try_recv().is_err());
        assert_eq!(session.uncertain.len(), 1);
    }

    #[test]
    fn an_answer_nobody_waits_for_changes_nothing() {
        let (mut session, sent) = session();
        for record in [
            json!({"type": "response", "id": "c99", "success": false, "error": "late"}),
            json!({"type": "from_a_newer_engine"}),
            json!({}),
        ] {
            assert!(session.receive_record(&record).is_none());
        }
        assert!(session.transcript.items().is_empty() && session.events.is_empty());
        assert!(sent.try_recv().is_err());
    }
}

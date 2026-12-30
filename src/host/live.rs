//! Follows what the threads in all running engines do, also those that aren't open here.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    thread,
};

use async_channel::Sender;

use super::*;
use crate::background;

/// How long it takes at most until a new engine is noticed.
const RESCAN: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq)]
pub enum Update {
    /// What a thread does now, by session id.
    Status(String, Option<&'static str>),
    /// A title, the last use, or whether a thread is done or archived changed.
    Listed,
    /// What just happened in a thread, by session id. Whoever uses omo in a terminal
    /// sees it there.
    News(String, &'static str),
}

pub fn follow() -> Result<async_channel::Receiver<Update>> {
    let (dir, own) = (agent_dir()?, own_socket()?);
    let (updates, received) = async_channel::unbounded();
    thread::spawn(move || {
        let followed = Arc::new(Mutex::new(HashSet::new()));
        while !updates.is_closed() {
            for socket in sockets(&dir, &own) {
                if !followed.lock().unwrap().insert(socket.clone()) {
                    continue;
                }
                let (dir, updates, followed) = (dir.clone(), updates.clone(), followed.clone());
                thread::spawn(move || {
                    // Engines that crashed leave sockets behind, and others can end at any
                    // time. The next scan tries again.
                    let _ = follow_host(&dir, &socket, &updates);
                    followed.lock().unwrap().remove(&socket);
                });
            }
            thread::sleep(RESCAN);
        }
    });
    Ok(received)
}

/// Where this app's engine, those of other apps, and terminals listen.
fn sockets(dir: &Path, own: &Path) -> HashSet<PathBuf> {
    let folders = ["rpc/shards", TERMINALS].into_iter();
    let mut sockets: HashSet<_> = folders
        .flat_map(|folder| sockets_in(&dir.join(folder)))
        .collect();
    // Windows has no files for its pipes.
    sockets.insert(own.into());
    sockets
}

pub(super) fn sockets_in(folder: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let paths = files.map(|file| file.path());
    paths.filter(|path| path.extension().is_some_and(|kind| kind == "sock"))
}

/// Returns when the engine ends.
fn follow_host(dir: &Path, socket: &Path, updates: &Sender<Update>) -> Result<()> {
    let mut connection = if socket.starts_with(dir.join(TERMINALS)) {
        enter_terminal(socket)?
    } else {
        authenticate(dir, Socket::connect(socket)?)?.0
    };
    let mut host = Host {
        threads: HashMap::new(),
        updates,
        news: false,
    };
    let (reader, writer) = (&mut connection.reader, &mut connection.writer);
    let subscribe = json!({"type": "subscribe_sessions", "observe": true});
    let subscribed = call(reader, writer, subscribe)?;
    for status in subscribed["snapshot"].as_array().into_iter().flatten() {
        host.receive(status);
        let mut ask = json!({"type": "get_state", "observe": true});
        ask["sessionId"] = status["sessionId"].clone();
        match call_and_see(reader, writer, ask, |record| host.receive(&record)) {
            Ok(state) => host.receive(&json!({
                "type": "session_lifecycle",
                "sessionId": status["sessionId"],
                "lifecycle": state["lifecycle"],
            })),
            // The thread isn't loaded.
            Err(error) if error.is::<Refused>() => {}
            Err(error) => return Err(error),
        }
    }
    host.news = !socket.starts_with(dir.join(TERMINALS));
    connection.writer.set_read_timeout(None)?;
    engine::read_records(connection.reader, |record| {
        host.receive(&record);
        !updates.is_closed()
    })
}

struct Host<'a> {
    /// By the engine's handle.
    threads: HashMap<String, Thread>,
    updates: &'a Sender<Update>,
    /// Whether to tell what happens. What was there before isn't news.
    news: bool,
}

#[derive(Default)]
struct Thread {
    id: String,
    busy: bool,
    asks: bool,
    waits: bool,
    paused: bool,
    /// Whether someone must answer, and whether the work ended. None until known.
    known: Option<(bool, bool)>,
    told: Option<&'static str>,
}

impl Thread {
    fn news(&mut self, lifecycle: &Value) -> Option<&'static str> {
        let state = lifecycle["state"].as_str()?;
        let waits = lifecycle["waitingOn"]["human"].as_array();
        // The engine also waits for people for a moment between two turns.
        let asks = waits.into_iter().flatten().any(|wait| {
            let kind = wait["kind"].as_str();
            matches!(kind, Some("question" | "approval" | "goal_blocked"))
        });
        let ended = ["done", "failed"].contains(&state);
        let (asked, had_ended) = self.known.replace((asks, ended))?;
        if asks && !asked {
            Some("Needs an answer")
        } else if ended && !had_ended {
            Some(if state == "failed" {
                "Failed"
            } else {
                "Finished"
            })
        } else {
            None
        }
    }
}

impl Host<'_> {
    fn receive(&mut self, record: &Value) {
        let Some(handle) = record["sessionId"].as_str() else {
            return;
        };
        match record["type"].as_str() {
            Some("session_status") => {
                let status = record["status"].as_str().unwrap_or_default();
                let id = record["durableSessionId"].as_str().unwrap_or_default();
                let known = self.threads.get(handle);
                if known.is_some_and(|known| known.id != id)
                    || ["unloaded", "closed"].contains(&status)
                {
                    self.forget(handle);
                }
                if !["unloaded", "closed"].contains(&status) {
                    let thread = self.threads.entry(handle.into()).or_default();
                    thread.id = id.into();
                    thread.busy = ["running", "compacting", "waiting_input"].contains(&status);
                    // Only paused threads have one.
                    thread.paused = record["hold"].is_object();
                }
                let changes = [
                    "rename",
                    "settle",
                    "archive",
                    "prompt",
                    "agent_end",
                    "replace",
                ];
                let cause = record["lastChange"]["cause"].as_str();
                if cause.is_some_and(|cause| changes.contains(&cause)) {
                    self.tell(Update::Listed);
                }
            }
            // The status doesn't say that an approval or background work is pending.
            Some("session_lifecycle") => {
                if let Some(thread) = self.threads.get_mut(handle) {
                    let asks = record["lifecycle"]["waitingOn"]["human"].as_array();
                    thread.asks = asks.is_some_and(|asks| !asks.is_empty());
                    thread.waits = !background::jobs(&record["lifecycle"]).is_empty();
                    let news = thread.news(&record["lifecycle"]).filter(|_| self.news);
                    if let Some(news) = news {
                        let id = thread.id.clone();
                        self.tell(Update::News(id, news));
                    }
                }
            }
            _ => return,
        }
        let Some(thread) = self.threads.get_mut(handle) else {
            return;
        };
        let status = match thread {
            Thread { asks: true, .. } => Some("Needs an answer"),
            Thread { busy: true, .. } => Some("Working"),
            Thread { waits: true, .. } => Some("Waiting"),
            Thread { paused: true, .. } => Some("Paused"),
            _ => None,
        };
        if std::mem::replace(&mut thread.told, status) != status {
            let id = thread.id.clone();
            self.tell(Update::Status(id, status));
        }
    }

    fn forget(&mut self, handle: &str) {
        if let Some(thread) = self.threads.remove(handle).filter(|t| t.told.is_some()) {
            self.tell(Update::Status(thread.id, None));
        }
    }

    fn tell(&self, update: Update) {
        // Fails only if the window closed.
        let _ = self.updates.send_blocking(update);
    }
}

impl Drop for Host<'_> {
    fn drop(&mut self) {
        let handles: Vec<_> = self.threads.keys().cloned().collect();
        for handle in handles {
            self.forget(&handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_what_threads_do_until_their_engine_ends() {
        let (updates, received) = async_channel::unbounded();
        let mut host = Host {
            threads: HashMap::new(),
            updates: &updates,
            news: true,
        };
        let status = |handle: &str, status: &str, cause: &str| {
            json!({"type": "session_status", "sessionId": handle, "status": status,
                "durableSessionId": format!("id-{handle}"), "lastChange": {"cause": cause}})
        };
        let asks = |human: Value| {
            json!({"type": "session_lifecycle", "sessionId": "a",
                "lifecycle": {"waitingOn": {"human": human, "background": []}}})
        };
        let told = || {
            let mut told = Vec::new();
            while let Ok(update) = received.try_recv() {
                told.push(update);
            }
            told
        };
        let is = |handle: &str, status| Update::Status(format!("id-{handle}"), status);

        host.receive(&status("a", "idle", "open"));
        assert_eq!(told(), []);
        host.receive(&status("a", "running", "prompt"));
        assert_eq!(told(), [Update::Listed, is("a", Some("Working"))]);
        // The status stays "running" while an approval waits.
        host.receive(&asks(json!([{"kind": "question"}])));
        assert_eq!(told(), [is("a", Some("Needs an answer"))]);
        host.receive(&asks(json!([])));
        assert_eq!(told(), [is("a", Some("Working"))]);
        host.receive(&status("a", "idle", "agent_idle"));
        assert_eq!(told(), [is("a", None)]);
        host.receive(&status("a", "idle", "rename"));
        assert_eq!(told(), [Update::Listed]);
        let mut held = status("a", "idle", "hold");
        held["hold"] = json!({"kind": "stop", "key": "session_hold", "queueDepth": 0});
        host.receive(&held);
        assert_eq!(told(), [is("a", Some("Paused"))]);
        host.receive(&status("a", "idle", "release"));
        assert_eq!(told(), [is("a", None)]);

        let state = |state: &str, kind: &str| {
            json!({"type": "session_lifecycle", "sessionId": "a",
                "lifecycle": {"state": state, "waitingOn": {"human": [{"kind": kind}]}}})
        };
        let news = |update: Update| match update {
            Update::News(_, news) => Some(news),
            _ => None,
        };
        // Between two turns of a goal, the engine waits for a moment.
        for (now, kind) in [
            ("done", ""),
            ("running", ""),
            ("waiting_human", "stalled"),
            ("running", ""),
            ("waiting_human", "approval"),
            ("running", ""),
            ("done", ""),
            ("done", ""),
        ] {
            host.receive(&state(now, kind));
        }
        let told_news: Vec<_> = told().into_iter().filter_map(news).collect();
        assert_eq!(told_news, ["Needs an answer", "Finished"]);
        host.receive(&asks(json!([])));
        told();

        host.receive(&status("a", "running", "queue"));
        host.receive(&status("b", "running", "queue"));
        host.receive(&status("b", "unloaded", "park"));
        told();
        drop(host);
        assert_eq!(told(), [is("a", None)]);
    }
}

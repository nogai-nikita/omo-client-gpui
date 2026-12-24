//! Work that goes on in a thread after the agent's turn ended.

use chrono::{DateTime, Local};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Code that runs longer than the agent waited for.
    Cell,
    Command,
    /// Tells the agent when something happens.
    Watch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    pub title: String,
    pub kind: Kind,
    started: Option<DateTime<Local>>,
}

impl Job {
    pub fn details(&self) -> String {
        let kind = match self.kind {
            Kind::Cell => "Code",
            Kind::Command => "Command",
            Kind::Watch => "Watch",
        };
        match self.started {
            Some(time) => format!("{kind} · since {}", time.format("%a %H:%M")),
            None => kind.into(),
        }
    }

    /// What to ask the agent, because the engine can't stop just this one.
    pub fn stop_message(&self) -> String {
        let kind = match self.kind {
            Kind::Watch => "watch",
            Kind::Cell | Kind::Command => "command",
        };
        format!(
            "Stop the background {kind} \"{}\" ({}). Leave everything else running.",
            self.title, self.id
        )
    }
}

/// The jobs in the engine's report about what a thread waits for.
pub fn jobs(lifecycle: &Value) -> Vec<Job> {
    let sources = lifecycle["waitingOn"]["background"].as_array();
    let mut jobs = Vec::new();
    for source in sources.into_iter().flatten() {
        let kind = match source["source"].as_str() {
            Some("senpi-codemode") => Kind::Cell,
            Some("terminal-background-sessions") => Kind::Command,
            Some("terminal-monitors") => Kind::Watch,
            _ => continue,
        };
        for item in source["items"].as_array().into_iter().flatten() {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            let started = item["startedAt"].as_str();
            jobs.push(Job {
                id: id.into(),
                title: item["label"].as_str().unwrap_or(id).into(),
                kind,
                started: started.and_then(|time| time.parse().ok()),
            });
        }
    }
    jobs.sort_by_key(|job| job.started);
    jobs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lists_jobs_by_start() {
        let source = |source: &str, id: &str, started: &str| {
            json!({"source": source, "activeCount": 1,
                "items": [{"id": id, "label": id, "startedAt": started}]})
        };
        let lifecycle = json!({"waitingOn": {"background": [
            source("terminal-monitors", "mon", "2026-12-24T11:04:12Z"),
            source("terminal-background-sessions", "bash", "2026-12-24T11:04:10Z"),
            source("something-new", "x", "2026-12-24T11:04:09Z"),
        ]}});
        let jobs = jobs(&lifecycle);
        let listed: Vec<_> = jobs.iter().map(|job| (&*job.id, job.kind)).collect();
        assert_eq!(listed, [("bash", Kind::Command), ("mon", Kind::Watch)]);
        assert!(super::jobs(&json!({"state": "done"})).is_empty());
    }
}

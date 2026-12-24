//! The agents that a thread's agent started.

use std::fs;

use anyhow::{Context as _, Result};
use serde_json::Value;

use crate::host;

#[derive(Clone, Debug, PartialEq)]
pub struct Subagent {
    pub id: String,
    pub title: String,
    pub running: bool,
    pub failed: bool,
    /// How it is doing, on one line.
    pub details: String,
    /// When it started, as text that sorts by time.
    created: String,
}

impl Subagent {
    fn new(task: &Value) -> Option<Self> {
        let text = |key: &str| task[key].as_str().filter(|text| !text.is_empty());
        let status = text("status")?;
        let running = ["running", "pending", "queued"].contains(&status);
        let stats = &task["run_stats"];
        let mut details = vec![status.replace('_', " ")];
        if let Some(runtime) = stats["runtime_ms"].as_u64().filter(|ms| *ms >= 1000) {
            let seconds = runtime / 1000;
            details.push(match seconds / 60 {
                0 => format!("{seconds} s"),
                minutes => format!("{minutes} min {} s", seconds % 60),
            });
        }
        match stats["tool_calls"].as_u64() {
            None | Some(0) => {}
            Some(1) => details.push("1 tool call".into()),
            Some(calls) => details.push(format!("{calls} tool calls")),
        }
        let model = text("model").and_then(|model| model.rsplit('/').next());
        details.extend(model.map(str::to_string));
        let title = text("task_summary")
            .or(text("description"))
            .or(text("name"));
        Some(Self {
            id: text("task_id")?.into(),
            title: title.unwrap_or("Subagent").into(),
            running,
            failed: !running && status != "completed",
            details: details.join(" · "),
            created: text("created_at").unwrap_or_default().into(),
        })
    }
}

/// Takes over what an event or a record says. Running agents come first, then the newest.
pub fn update<'a>(agents: &mut Vec<Subagent>, tasks: impl IntoIterator<Item = &'a Value>) {
    for agent in tasks.into_iter().filter_map(Subagent::new) {
        match agents.iter_mut().find(|known| known.id == agent.id) {
            Some(known) => *known = agent,
            None => agents.push(agent),
        }
    }
    agents.sort_by(|a, b| (b.running, &b.created).cmp(&(a.running, &a.created)));
}

/// The omo engine's records of the agents that a thread started. The engine only
/// reports changes, so this fills in the rest.
pub fn stored(session_id: &str) -> Result<Vec<Value>> {
    let projects = host::agent_dir()?.join("projects");
    let mut found = Vec::new();
    if !projects.exists() {
        return Ok(found);
    }
    for project in fs::read_dir(projects)? {
        let tasks = project?.path().join("senpi-task/tasks");
        if !tasks.exists() {
            continue;
        }
        for file in fs::read_dir(tasks)? {
            let path = file?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            let bytes =
                fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            // The engine may be writing this one, and then it reports it too.
            let Ok(task) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if task["parent_session_id"] == session_id {
                found.push(task);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn puts_running_agents_first_and_takes_over_changes() {
        let task = |id: &str, status: &str, created: &str| {
            json!({"task_id": id, "status": status, "created_at": created, "task_summary": id,
                "model": "provider/m", "run_stats": {"runtime_ms": 64000, "tool_calls": 2}})
        };
        let mut agents = Vec::new();
        update(
            &mut agents,
            &[task("a", "running", "1"), task("b", "completed", "2")],
        );
        assert_eq!(agents[0].details, "running · 1 min 4 s · 2 tool calls · m");
        update(
            &mut agents,
            &[task("c", "running", "3"), task("a", "cancelled", "1")],
        );
        let listed = agents
            .iter()
            .map(|agent| (&*agent.id, agent.running, agent.failed));
        let expected = [("c", true, false), ("b", false, false), ("a", false, true)];
        assert_eq!(listed.collect::<Vec<_>>(), expected);
    }
}

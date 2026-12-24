//! The goal that a thread's agent works toward on its own.

use std::{fs, path::Path};

use anyhow::{Context as _, Result};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Goal {
    pub objective: String,
    pub status: String,
    pub active: bool,
}

impl Goal {
    fn new(record: &Value) -> Option<Self> {
        let goal = &record["goal"];
        let status = goal["status"]
            .as_str()
            .filter(|status| *status != "complete")?;
        let stopped = goal["continuationStoppedAt"].is_number();
        Some(Self {
            objective: goal["objective"].as_str()?.into(),
            status: if stopped {
                "stopped".into()
            } else {
                status.replace('_', " ")
            },
            active: status == "active" && !stopped,
        })
    }
}

/// The open goal of a thread. The engine keeps it next to the thread's file.
pub fn read(thread: &Path, session_id: &str) -> Result<Option<Goal>> {
    let path = thread
        .with_file_name("extensions/goal")
        .join(format!("{session_id}.json"));
    if !path.exists() {
        return Ok(None);
    }
    let record = serde_json::from_slice(&fs::read(&path)?)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Goal::new(&record))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shows_a_goal_until_it_is_complete() {
        let goal =
            |status: &str| Goal::new(&json!({"goal": {"objective": "Ship", "status": status}}));
        assert!(goal("active").unwrap().active);
        assert_eq!(goal("budget_limited").unwrap().status, "budget limited");
        assert_eq!(goal("complete"), None);
        assert_eq!(Goal::new(&json!({"goal": null})), None);
    }
}

//! The goal that a thread's agent works toward on its own.

use std::{fs, path::Path};

use anyhow::{Context as _, Result, bail};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Goal {
    pub objective: String,
    pub status: String,
    pub active: bool,
}

impl Goal {
    fn new(record: &Value) -> Result<Option<Self>> {
        let goal = &record["goal"];
        if goal.is_null() {
            return Ok(None);
        }
        let (Some(status), Some(objective)) = (goal["status"].as_str(), goal["objective"].as_str())
        else {
            bail!("omo stores goals in a new format");
        };
        if status == "complete" {
            return Ok(None);
        }
        let stopped = goal["continuationStoppedAt"].is_number();
        Ok(Some(Self {
            objective: objective.into(),
            status: if stopped {
                "stopped".into()
            } else {
                status.replace('_', " ")
            },
            active: status == "active" && !stopped,
        }))
    }

    /// What the engine says about a goal that can't be read from its file.
    pub fn reported(status: &str) -> Self {
        Self {
            objective: status.into(),
            status: String::new(),
            active: true,
        }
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
    Goal::new(&record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shows_a_goal_until_it_is_complete() {
        let goal = |status: &str| {
            Goal::new(&json!({"goal": {"objective": "Ship", "status": status}})).unwrap()
        };
        assert!(goal("active").unwrap().active);
        assert_eq!(goal("budget_limited").unwrap().status, "budget limited");
        assert_eq!(goal("complete"), None);
        assert_eq!(Goal::new(&json!({"goal": null})).unwrap(), None);
        assert!(Goal::new(&json!({"goal": {"state": "active"}})).is_err());
    }
}

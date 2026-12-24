//! Reads OmO's thread list and stored history. Nothing here writes.

use std::{
    fs::File,
    io::{Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

/// Enough for the last screens of a thread, and quick to parse.
const PREVIEW_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct ThreadInfo {
    pub id: String,
    pub title: String,
    pub project: String,
    pub cwd: PathBuf,
    pub file: PathBuf,
    pub session_id: String,
    pub permission: &'static str,
}

pub fn list() -> Result<Vec<ThreadInfo>> {
    let home = match std::env::var_os("OMO_DESKTOP_HOME") {
        Some(home) => home.into(),
        None => std::env::home_dir()
            .context("no home folder")?
            .join(".omo/desktop"),
    };
    let path = home.join("userdata/state.sqlite");
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("cannot open {}", path.display()))?;
    let mut query = db.prepare(
        "SELECT t.thread_id, t.title, p.title, coalesce(t.worktree_path, p.workspace_root),
                json_extract(r.resume_cursor_json, '$.sessionFile'),
                json_extract(r.resume_cursor_json, '$.sessionId'), t.runtime_mode
         FROM projection_threads t
         JOIN projection_projects p USING (project_id)
         JOIN provider_session_runtime r USING (thread_id)
         WHERE t.deleted_at IS NULL AND t.archived_at IS NULL
           AND json_extract(r.resume_cursor_json, '$.sessionFile') IS NOT NULL
           AND json_extract(r.resume_cursor_json, '$.sessionId') IS NOT NULL
         ORDER BY coalesce(t.latest_user_message_at, t.updated_at) DESC",
    )?;
    let threads = query.query_map([], |row| {
        Ok(ThreadInfo {
            id: row.get(0)?,
            title: row.get(1)?,
            project: row.get(2)?,
            cwd: row.get::<_, String>(3)?.into(),
            file: row.get::<_, String>(4)?.into(),
            session_id: row.get(5)?,
            permission: permission(&row.get::<_, String>(6)?),
        })
    })?;
    Ok(threads.collect::<Result<_, _>>()?)
}

/// OmO's name for an approval mode, as the engine spells it. An unknown mode asks.
fn permission(mode: &str) -> &'static str {
    match mode {
        "full-access" => "full-access",
        "auto-accept-edits" => "accept-edits",
        "auto" => "auto",
        _ => "ask",
    }
}

/// The newest entries of a session file, to show before its engine is ready.
pub fn preview(file: &Path) -> Result<Vec<Value>> {
    let mut file = File::open(file)?;
    let start = file.metadata()?.len().saturating_sub(PREVIEW_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(parse_tail(&bytes))
}

/// The first line may be cut off, and the last one may still be being written.
fn parse_tail(bytes: &[u8]) -> Vec<Value> {
    let lines = bytes.split(|byte| *byte == b'\n');
    lines
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn skips_lines_that_are_cut_off() {
        let entries = parse_tail(b"d\":1}\n{\"id\":\"a\"}\n{\"id\":\"b\"}\n{\"id\":");
        assert_eq!(entries, [json!({"id": "a"}), json!({"id": "b"})]);
    }
}

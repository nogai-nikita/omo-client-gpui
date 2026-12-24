//! Lists threads and reads their stored history. OmO's own files are only read;
//! threads started in this app are remembered in a file of its own.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{Context as _, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

/// Enough for the last screens of a thread, and quick to parse.
const PREVIEW_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone)]
pub struct ThreadInfo {
    pub title: String,
    pub project: String,
    pub cwd: PathBuf,
    pub file: PathBuf,
    pub session_id: String,
    /// None uses the approval mode in the omo settings.
    pub permission: Option<&'static str>,
    /// When the thread was last used, in seconds since 1970.
    pub active: i64,
}

pub fn list() -> Result<Vec<ThreadInfo>> {
    let mut threads = Vec::new();
    let mut known = HashSet::new();
    if let Some(db) = open()? {
        let mut query = db.prepare(
            "SELECT t.title, p.title, coalesce(t.worktree_path, p.workspace_root),
                    json_extract(r.resume_cursor_json, '$.sessionFile'),
                    json_extract(r.resume_cursor_json, '$.sessionId'), t.runtime_mode,
                    coalesce(unixepoch(coalesce(t.latest_user_message_at, t.updated_at)), 0),
                    t.deleted_at IS NULL AND t.archived_at IS NULL
             FROM projection_threads t
             JOIN projection_projects p USING (project_id)
             JOIN provider_session_runtime r USING (thread_id)
             WHERE json_extract(r.resume_cursor_json, '$.sessionFile') IS NOT NULL
               AND json_extract(r.resume_cursor_json, '$.sessionId') IS NOT NULL",
        )?;
        let rows = query.query_map([], |row| {
            let thread = ThreadInfo {
                title: row.get(0)?,
                project: row.get(1)?,
                cwd: row.get::<_, String>(2)?.into(),
                file: row.get::<_, String>(3)?.into(),
                session_id: row.get(4)?,
                permission: Some(permission(&row.get::<_, String>(5)?)),
                active: row.get(6)?,
            };
            Ok((thread, row.get::<_, bool>(7)?))
        })?;
        for row in rows {
            let (thread, visible) = row?;
            known.insert(thread.session_id.clone());
            if visible {
                threads.push(thread);
            }
        }
    }
    // OmO lists these too once it finds them, and then its title and state count.
    let own = own_threads(&own_file()?)?;
    threads.extend(
        own.into_iter()
            .filter(|thread| !known.contains(&thread.session_id)),
    );
    threads.sort_by_key(|thread| std::cmp::Reverse(thread.active));
    Ok(threads)
}

/// The folders of OmO's projects, most recently used first.
pub fn projects() -> Result<Vec<(String, PathBuf)>> {
    let Some(db) = open()? else {
        return Ok(Vec::new());
    };
    let mut query = db.prepare(
        "SELECT p.title, p.workspace_root FROM projection_projects p
         LEFT JOIN projection_threads t USING (project_id)
         WHERE p.deleted_at IS NULL GROUP BY p.project_id
         ORDER BY max(coalesce(t.latest_user_message_at, t.updated_at, p.updated_at)) DESC",
    )?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?.into())))?;
    let projects = rows.collect::<Result<Vec<(String, PathBuf)>, _>>()?;
    Ok(projects
        .into_iter()
        .filter(|(_, folder)| folder.is_dir())
        .collect())
}

/// None when the OmO app has never run here.
fn open() -> Result<Option<Connection>> {
    let home = match std::env::var_os("OMO_DESKTOP_HOME") {
        Some(home) => home.into(),
        None => std::env::home_dir()
            .context("no home folder")?
            .join(".omo/desktop"),
    };
    let path = home.join("userdata/state.sqlite");
    if !path.exists() {
        return Ok(None);
    }
    let db = open_at(&path).with_context(|| format!("cannot open {}", path.display()))?;
    Ok(Some(db))
}

fn open_at(path: &Path) -> Result<Connection> {
    let read_only = OpenFlags::SQLITE_OPEN_READ_ONLY;
    if path.with_extension("sqlite-wal").exists() {
        return Ok(Connection::open_with_flags(path, read_only)?);
    }
    // OmO is not running and left no log. SQLite would have to create one, which
    // a read-only connection can't, unless it is told that nobody writes.
    let path = path.to_str().context("the path is not valid text")?;
    let path = path
        .replace('%', "%25")
        .replace('?', "%3f")
        .replace('#', "%23");
    let uri = format!("file:{path}?immutable=1");
    Ok(Connection::open_with_flags(
        uri,
        read_only | OpenFlags::SQLITE_OPEN_URI,
    )?)
}

fn own_file() -> Result<PathBuf> {
    let folder = match std::env::var_os("OMO_CLIENT_HOME") {
        Some(folder) => folder.into(),
        None => std::env::home_dir()
            .context("no home folder")?
            .join("Library/Application Support/omo-client-gpui"),
    };
    Ok(folder.join("threads.json"))
}

/// Keeps a thread started here in the list, also when OmO is not running.
pub fn remember(thread: &ThreadInfo) -> Result<()> {
    remember_in(&own_file()?, thread)
}

fn remember_in(path: &Path, thread: &ThreadInfo) -> Result<()> {
    let mut records = own_records(path)?;
    records.push(json!({
        "title": thread.title,
        "cwd": thread.cwd,
        "file": thread.file,
        "sessionId": thread.session_id,
        "started": thread.active,
    }));
    fs::create_dir_all(path.parent().context("no folder for the thread list")?)?;
    let new = path.with_extension("json.new");
    fs::write(&new, serde_json::to_vec_pretty(&records)?)?;
    Ok(fs::rename(new, path)?)
}

fn own_records(path: &Path) -> Result<Vec<Value>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&fs::read(path)?)
        .with_context(|| format!("cannot read {}", path.display()))
}

fn own_threads(path: &Path) -> Result<Vec<ThreadInfo>> {
    let threads = own_records(path)?.into_iter().filter_map(|record| {
        let file = PathBuf::from(record["file"].as_str()?);
        let cwd = PathBuf::from(record["cwd"].as_str()?);
        let used = fs::metadata(&file).and_then(|meta| meta.modified()).ok();
        let used = used.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Some(ThreadInfo {
            title: record["title"].as_str()?.into(),
            project: cwd.file_name().unwrap_or_default().to_string_lossy().into(),
            session_id: record["sessionId"].as_str()?.into(),
            permission: None,
            active: used.map_or(record["started"].as_i64()?, |used| used.as_secs() as i64),
            cwd,
            file,
        })
    });
    Ok(threads.collect())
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
    read_tail(file, PREVIEW_BYTES)
}

/// Every entry of a session file. This can take a moment for a long thread.
pub fn entries(file: &Path) -> Result<Vec<Value>> {
    read_tail(file, u64::MAX)
}

fn read_tail(file: &Path, limit: u64) -> Result<Vec<Value>> {
    let mut file = File::open(file)?;
    let start = file.metadata()?.len().saturating_sub(limit);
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

    #[test]
    fn remembers_threads_started_here() {
        let folder = std::env::temp_dir().join(format!("omo-client-test-{}", std::process::id()));
        let path = folder.join("threads.json");
        for (title, active) in [("one", 1), ("two", 2)] {
            let thread = ThreadInfo {
                title: title.into(),
                project: String::new(),
                cwd: "/work/project".into(),
                file: folder.join(title),
                session_id: title.into(),
                permission: None,
                active,
            };
            remember_in(&path, &thread).unwrap();
        }
        let threads = own_threads(&path).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let listed: Vec<_> = threads
            .iter()
            .map(|t| (&*t.title, &*t.project, t.active))
            .collect();
        assert_eq!(listed, [("one", "project", 1), ("two", "project", 2)]);
    }

    #[test]
    fn reads_the_list_while_omo_is_closed() {
        let folder = std::env::temp_dir().join(format!("omo client #{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("state.sqlite");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "PRAGMA journal_mode = WAL; CREATE TABLE t (x); INSERT INTO t VALUES (7); PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .unwrap();
        let read = || {
            open_at(&path)?
                .query_row("SELECT x FROM t", [], |row| row.get(0))
                .map_err(anyhow::Error::from)
        };
        let open: Result<i64> = read();
        drop(db);
        // Some builds of SQLite leave these behind and some remove them.
        for log in ["sqlite-wal", "sqlite-shm"] {
            let _ = fs::remove_file(path.with_extension(log));
        }
        let closed: Result<i64> = read();
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!((open.unwrap(), closed.unwrap()), (7, 7));
    }
}

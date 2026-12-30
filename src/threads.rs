//! Lists threads and reads their stored history. The files of omo and of the OmO app
//! are only read; what this app knows about threads is in a file of its own.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::{BufRead as _, BufReader, Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

use crate::{engine::APPROVAL_MODES, host, transcript};

/// Enough for the last screens of a thread, and quick to parse.
const PREVIEW_BYTES: u64 = 2 * 1024 * 1024;

/// How much of a thread is read at a time when you scroll back.
pub const OLDER_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct ThreadInfo {
    pub title: String,
    /// The title in omo's files or in the OmO app.
    pub omo_title: String,
    /// The title before Vellkite gave it another one, if it did.
    pub original: Option<String>,
    pub project: String,
    pub cwd: PathBuf,
    pub file: PathBuf,
    pub session_id: String,
    /// None uses the approval mode in the omo settings.
    pub permission: Option<&'static str>,
    /// When the thread was last used, in seconds since 1970.
    pub active: i64,
    pub done: bool,
    /// Hidden from the list in omo.
    pub archived: bool,
    /// Someone stopped it, and nobody continued it since.
    pub paused: bool,
    /// When someone last marked it done or reopened it in omo or the OmO app.
    pub done_in_omo: i64,
    pub reopened_in_omo: i64,
    pub pinned: bool,
    /// Whether someone chose the title.
    pub renamed: bool,
    pub auto_title: Option<Box<AutoTitle>>,
}

/// A title that a model wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoTitle {
    /// None if you reset it, or if the thread got another title in OmO or the terminal.
    pub text: Option<String>,
    /// The title in omo at that time.
    pub replaced: String,
    /// The title before the first one that a model wrote.
    pub original: Option<String>,
    /// The goal that the thread had.
    pub goal: Option<String>,
}

/// How many messages it takes until a thread without a goal gets a title.
const TITLE_AFTER: usize = 3;

impl ThreadInfo {
    /// Whether a model should write a title. One that you chose always stays.
    pub fn wants_title(&self, messages: usize, goal: Option<&str>) -> bool {
        if self.renamed {
            return false;
        }
        match &self.auto_title {
            None => goal.is_some() || messages >= TITLE_AFTER,
            Some(auto) => auto.text.is_some() && goal.is_some() && goal != auto.goal.as_deref(),
        }
    }

    /// The title to go back to.
    pub fn original_title(&self) -> &str {
        self.original.as_ref().unwrap_or(&self.omo_title)
    }

    /// Adds what omo's own file says.
    fn apply_session(&mut self, session: &Session) {
        if let Some(name) = &session.name {
            self.title.clone_from(name);
            self.renamed = true;
        }
        self.active = self.active.max(session.used);
        match session.settled {
            Some((true, at)) => self.done_in_omo = self.done_in_omo.max(at),
            Some((false, at)) => self.reopened_in_omo = at,
            None => {}
        }
        self.archived = session.archived;
        self.paused = session.paused;
    }

    /// Uses the approval mode you chose here, unless the thread's mode in the OmO app
    /// changed since. An old choice must not allow more than a later one there.
    fn apply_approval(&mut self, note: &Value) {
        let chosen = &note["approval"];
        if chosen["app"].as_str() == self.permission {
            let mode = APPROVAL_MODES.iter().find(|mode| chosen["mode"] == **mode);
            self.permission = mode.copied().or(self.permission);
        }
    }

    /// Apply local preferences to a fresh title from OmO or the session file.
    fn apply_notes(&mut self, note: &Value) {
        self.active = self.active.max(note["used"].as_i64().unwrap_or_default());
        self.done = is_done(self.active, self.done_in_omo, self.reopened_in_omo, note);
        self.pinned = note["pinned"] == true;
        self.omo_title.clone_from(&self.title);
        // If omo has a third title, someone chose it later.
        let omo = self.omo_title.clone();
        let counts = |title: &str, replaced: &str| omo == replaced || omo == title;
        let auto = &note["autoTitle"];
        if auto.is_object() {
            let field = |key: &str| auto[key].as_str().map(str::to_string);
            let replaced = field("replaced").unwrap_or_default();
            let original = field("original");
            let text = field("text").filter(|text| counts(text, &replaced));
            if let Some(text) = &text {
                self.title.clone_from(text);
                self.original = original.clone().or(Some(replaced.clone()));
                self.renamed = false;
            }
            self.auto_title = Some(Box::new(AutoTitle {
                text,
                replaced,
                original,
                goal: field("goal"),
            }));
        }
        // Titles from before Vellkite stored them in omo don't say what they replaced.
        let replaced = note["titleReplaced"].as_str().unwrap_or(&omo);
        let title = note["title"].as_str().filter(|s| !s.trim().is_empty());
        if let Some(title) = title.filter(|title| counts(title, replaced)) {
            let original = note["titleOriginal"].as_str().map(str::to_string);
            let original = original.or(self.original.take()).unwrap_or(omo.clone());
            self.original = Some(original).filter(|original| original != title);
            self.title = title.to_owned();
            self.renamed = true;
        }
    }
}

/// A thread of the OmO app, whether the app shows it, and when it changed there.
type AppThread = (ThreadInfo, bool, i64);

/// The threads in omo's session files, and what couldn't be read. If the OmO app was
/// used here, its titles and approval modes count, and threads that only it archived or
/// deleted are left out.
pub fn list() -> Result<(Vec<ThreadInfo>, Vec<String>)> {
    let folder = host::agent_dir()?.join("sessions");
    Ok(combine(app_threads(), &folder, &notes_file()?))
}

fn combine(
    app: Result<Vec<AppThread>>,
    folder: &Path,
    notes: &Path,
) -> (Vec<ThreadInfo>, Vec<String>) {
    let mut threads = Vec::new();
    let mut problems = Vec::new();
    let mut known = HashSet::new();
    let unsure = app.is_err();
    match app {
        Ok(app) => {
            for (mut thread, visible, changed) in app {
                known.insert(thread.session_id.clone());
                // The app doesn't notice what happens elsewhere.
                if visible && modified(&thread.file) > changed {
                    let file = thread.file.clone();
                    let read = with_session(&file, |session| thread.apply_session(session));
                    problems.extend(read.err().map(|error| format!("{error:#}")));
                }
                if visible {
                    threads.push(thread);
                }
            }
        }
        Err(error) => problems.push(format!(
            "Could not read OmO's list, so its titles are missing and threads open in ask mode: {error:#}"
        )),
    }
    threads.extend(sessions(folder, &known, &mut problems));
    if unsure {
        // Nobody knows which ones may act without asking.
        for thread in &mut threads {
            thread.permission = Some("ask");
        }
    }
    // OmO only notes use while it runs, so messages sent here count too.
    let notes = read_notes(notes).unwrap_or_else(|error| {
        problems.push(format!("Pins and own titles are missing: {error:#}"));
        json!({})
    });
    for thread in &mut threads {
        let note = &notes[&thread.session_id];
        thread.apply_notes(note);
        if !unsure {
            thread.apply_approval(note);
        }
    }
    threads.sort_by_key(|thread| std::cmp::Reverse(thread.active));
    (threads, problems)
}

fn app_threads() -> Result<Vec<AppThread>> {
    let Some(db) = open()? else {
        return Ok(Vec::new());
    };
    let mut query = db.prepare(
        "SELECT t.title, p.title, coalesce(t.worktree_path, p.workspace_root),
                json_extract(r.resume_cursor_json, '$.sessionFile'),
                json_extract(r.resume_cursor_json, '$.sessionId'), t.runtime_mode,
                coalesce(unixepoch(coalesce(t.latest_user_message_at, t.settled_at, t.updated_at)), 0),
                t.deleted_at IS NULL AND t.archived_at IS NULL,
                coalesce(unixepoch(t.settled_at), 0), coalesce(unixepoch(t.updated_at), 0)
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
            done_in_omo: row.get(8)?,
            ..ThreadInfo::default()
        };
        Ok((thread, row.get(7)?, row.get(9)?))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The latest choice counts, here or in omo. A new message brings a thread back.
fn is_done(active: i64, done_in_omo: i64, reopened_in_omo: i64, note: &Value) -> bool {
    let time = |key: &str| note[key].as_i64().unwrap_or_default();
    let done = done_in_omo.max(time("done"));
    done > reopened_in_omo.max(time("reopened")) && done >= active
}

/// The folders to start a thread in, most recently used first: OmO's projects, and
/// then the folders of other threads.
pub fn projects(threads: &[ThreadInfo], problems: &mut Vec<String>) -> Vec<(String, PathBuf)> {
    let mut projects = app_projects().unwrap_or_else(|error| {
        problems.push(format!("Could not read OmO's projects: {error:#}"));
        Vec::new()
    });
    for thread in threads {
        let listed =
            |(title, folder): &(String, PathBuf)| *title == thread.project || *folder == thread.cwd;
        if !projects.iter().any(listed) {
            projects.push((thread.project.clone(), thread.cwd.clone()));
        }
    }
    projects.retain(|(_, folder)| folder.is_dir());
    projects
}

fn app_projects() -> Result<Vec<(String, PathBuf)>> {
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
    Ok(rows.collect::<Result<_, _>>()?)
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
    // A drive letter needs a slash before it to count as part of the path.
    let path = if cfg!(windows) {
        format!("/{}", path.replace('\\', "/"))
    } else {
        path
    };
    let uri = format!("file:{path}?immutable=1");
    Ok(Connection::open_with_flags(
        uri,
        read_only | OpenFlags::SQLITE_OPEN_URI,
    )?)
}

/// Where this app keeps its own files. The folder has the app's first name, so that
/// settings from before the rename still count.
pub fn data_folder() -> Result<PathBuf> {
    if let Some(folder) = std::env::var_os("OMO_CLIENT_HOME") {
        return Ok(folder.into());
    }
    if cfg!(windows) {
        let data = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?;
        return Ok(PathBuf::from(data).join("omo-client-gpui"));
    }
    let home = std::env::home_dir().context("no home folder")?;
    Ok(home.join("Library/Application Support/omo-client-gpui"))
}

/// Per-session activity, compaction preferences, pins and local title overrides.
fn notes_file() -> Result<PathBuf> {
    Ok(data_folder()?.join("notes.json"))
}

fn read_notes(path: &Path) -> Result<Value> {
    if !path.exists() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&fs::read(path)?)
        .with_context(|| format!("cannot read {}", path.display()))
}

fn note(path: &Path, session_id: &str, key: &str, value: Value) -> Result<()> {
    note_all(path, session_id, [(key, value)])
}

fn note_all<const N: usize>(path: &Path, id: &str, values: [(&str, Value); N]) -> Result<()> {
    let mut notes = read_notes(path)?;
    for (key, value) in values {
        notes[id][key] = value;
    }
    write_json(path, &notes)
}

pub fn mark_used(session_id: &str) -> Result<()> {
    let now = Utc::now().timestamp();
    note(&notes_file()?, session_id, "used", json!(now))
}

pub fn set_pinned(session_id: &str, pinned: bool) -> Result<()> {
    note(&notes_file()?, session_id, "pinned", json!(pinned))
}

/// The note counts until omo has the title, and if omo can't store it.
pub fn set_title(thread: &ThreadInfo, title: &str) -> Result<()> {
    set_title_in(&notes_file()?, thread, title)
}

fn set_title_in(path: &Path, thread: &ThreadInfo, title: &str) -> Result<()> {
    let values = [
        ("title", json!(title)),
        ("titleReplaced", json!(thread.omo_title)),
        ("titleOriginal", json!(thread.original_title())),
    ];
    note_all(path, &thread.session_id, values)
}

pub fn set_auto_title(session_id: &str, title: &AutoTitle) -> Result<()> {
    note_auto_title(&notes_file()?, session_id, title)
}

fn note_auto_title(path: &Path, session_id: &str, title: &AutoTitle) -> Result<()> {
    let value = json!({"text": title.text, "replaced": title.replaced,
        "original": title.original, "goal": title.goal});
    note(path, session_id, "autoTitle", value)
}

/// Goes back to the original title, which then stays.
pub fn reset_title(thread: &ThreadInfo) -> Result<()> {
    reset_title_in(&notes_file()?, thread)
}

fn reset_title_in(path: &Path, thread: &ThreadInfo) -> Result<()> {
    set_title_in(path, thread, thread.original_title())?;
    note(path, &thread.session_id, "autoTitle", json!({"text": null}))
}

pub fn set_done(session_id: &str, done: bool) -> Result<()> {
    let (file, now) = (notes_file()?, Utc::now().timestamp());
    note(
        &file,
        session_id,
        "reopened",
        json!(if done { 0 } else { now }),
    )?;
    if done {
        note(&file, session_id, "done", json!(now))?;
    }
    Ok(())
}

pub fn set_auto_compaction(session_id: &str, on: bool) -> Result<()> {
    note(&notes_file()?, session_id, "autoCompaction", json!(on))
}

pub fn set_approval(session_id: &str, mode: &str) -> Result<()> {
    let threads = app_threads()?;
    let mut threads = threads.iter().map(|(thread, ..)| thread);
    let app = threads.find(|thread| thread.session_id == session_id);
    let app = app.and_then(|thread| thread.permission);
    note(
        &notes_file()?,
        session_id,
        "approval",
        json!({"mode": mode, "app": app}),
    )
}

/// None if nobody chose for this thread.
pub fn auto_compaction(session_id: &str) -> Result<Option<bool>> {
    Ok(read_notes(&notes_file()?)?[session_id]["autoCompaction"].as_bool())
}

/// Replaces the file in one step, so a crash can't leave half of it.
pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    fs::create_dir_all(path.parent().context("the file has no folder")?)?;
    let new = path.with_extension("json.new");
    fs::write(&new, serde_json::to_vec_pretty(value)?)?;
    Ok(fs::rename(new, path)?)
}

/// Passes on the complete lines that a file got since `read`, which moves on. A file
/// that got shorter is another one, so it returns false and starts again.
fn new_lines(path: &Path, read: &mut u64, mut add: impl FnMut(&[u8])) -> Result<bool> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() < *read {
        *read = 0;
        return Ok(false);
    }
    file.seek(SeekFrom::Start(*read))?;
    // Files can be large, so only one line at a time is in memory.
    let mut file = BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        file.read_until(b'\n', &mut line)?;
        // The last line may still be being written.
        if line.last() != Some(&b'\n') {
            return Ok(true);
        }
        add(&line);
        *read += line.len() as u64;
    }
}

/// The start of a line, which says what it is. Files get long, so only lines that
/// matter are parsed.
fn start(line: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(&line[..line.len().min(300)])
}

/// What the list needs from a session file. Files only grow, so what was read stays.
#[derive(Default)]
struct Session {
    read: u64,
    id: String,
    cwd: PathBuf,
    /// A subagent's session, which belongs to another thread.
    child: bool,
    name: Option<String>,
    first_message: Option<String>,
    used: i64,
    /// Whether it is done, and since when.
    settled: Option<(bool, i64)>,
    archived: bool,
    paused: bool,
}

impl Session {
    fn read_on(&mut self, path: &Path) -> Result<()> {
        let mut read = self.read;
        let same = new_lines(path, &mut read, |line| self.add(line));
        self.read = read;
        if same? {
            return Ok(());
        }
        *self = Self::default();
        self.read_on(path)
    }

    fn add(&mut self, line: &[u8]) {
        let start = start(line);
        let wanted = start.starts_with(r#"{"type":"session"#)
            || start.starts_with(r#"{"type":"message"#) && start.contains(r#""role":"user""#)
            || start.starts_with(r#"{"type":"custom","customType":"session_settled""#)
            || start.starts_with(r#"{"type":"custom","customType":"session_archived""#)
            || start.starts_with(r#"{"type":"custom","customType":"session-lifecycle""#);
        if !wanted {
            return;
        }
        let Ok(entry) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let text = |key: &str| entry[key].as_str().unwrap_or_default().to_string();
        match entry["type"].as_str() {
            Some("session") => {
                self.id = text("id");
                self.cwd = text("cwd").into();
                self.child = entry["spawnedBy"].is_object();
            }
            Some("session_info") => self.name = Some(text("name")).filter(|name| !name.is_empty()),
            Some("message") => {
                let message = transcript::text_of(&entry["message"]);
                self.first_message.get_or_insert_with(|| title(&message));
                let time = DateTime::parse_from_rfc3339(&text("timestamp"));
                self.used = time.map_or(self.used, |time| time.timestamp());
            }
            // A copy has the marks of its original, which don't count for it.
            Some("custom") if entry["customType"] == "session-lifecycle" => {
                if entry["data"]["rootSessionId"] == *self.id {
                    self.paused = entry["data"]["state"] == "paused";
                }
            }
            Some("custom") if entry["data"]["sessionId"] == *self.id => {
                let data = &entry["data"];
                if let Some(archived) = data["archived"].as_bool() {
                    self.archived = archived;
                }
                let at = data["at"].as_str().unwrap_or_default();
                if let (Some(settled), Ok(at)) =
                    (data["settled"].as_bool(), DateTime::parse_from_rfc3339(at))
                {
                    self.settled = Some((settled, at.timestamp()));
                }
            }
            _ => {}
        }
    }
}

fn title(message: &str) -> String {
    let line = message.lines().find(|line| !line.trim().is_empty());
    line.unwrap_or("Image").trim().chars().take(80).collect()
}

/// When a file changed, in seconds since 1970. Zero if it is gone.
fn modified(path: &Path) -> i64 {
    let time = fs::metadata(path).and_then(|file| file.modified());
    time.map_or(0, |time| DateTime::<Utc>::from(time).timestamp())
}

/// Reads what is new in a session file.
fn with_session(file: &Path, act: impl FnOnce(&Session)) -> Result<()> {
    static READ: Mutex<Option<HashMap<PathBuf, Session>>> = Mutex::new(None);
    let mut read = READ.lock().unwrap();
    let session = read.get_or_insert_default().entry(file.into()).or_default();
    session
        .read_on(file)
        .with_context(|| format!("cannot read {}", file.display()))?;
    act(session);
    Ok(())
}

/// The threads in a folder of session files that have a message and aren't known yet.
/// A file that can't be read doesn't hide the others.
fn sessions(folder: &Path, known: &HashSet<String>, problems: &mut Vec<String>) -> Vec<ThreadInfo> {
    let mut threads = Vec::new();
    if !folder.exists() {
        return threads;
    }
    let mut inside = |folder: &Path| {
        paths(folder).unwrap_or_else(|error| {
            problems.push(format!("{error:#}"));
            Vec::new()
        })
    };
    let projects = inside(folder).into_iter().filter(|path| path.is_dir());
    let files: Vec<_> = projects.flat_map(|project| inside(&project)).collect();
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let Some(name) = name.strip_suffix(".jsonl") else {
            continue;
        };
        // Names end in the session id, so known files needn't be read.
        if name.rsplit('_').next().is_some_and(|id| known.contains(id)) {
            continue;
        }
        let read = with_session(&file, |session| {
            let Some(first) = session.first_message.as_ref().filter(|_| !session.child) else {
                return;
            };
            let folder = session.cwd.file_name().unwrap_or_default();
            let mut thread = ThreadInfo {
                title: first.clone(),
                project: folder.to_string_lossy().into(),
                cwd: session.cwd.clone(),
                file: file.clone(),
                session_id: session.id.clone(),
                ..ThreadInfo::default()
            };
            thread.apply_session(session);
            threads.push(thread);
        });
        problems.extend(read.err().map(|error| format!("{error:#}")));
    }
    threads
}

fn paths(folder: &Path) -> Result<Vec<PathBuf>> {
    let read = || {
        fs::read_dir(folder)?
            .map(|entry| Ok(entry?.path()))
            .collect()
    };
    let read: std::io::Result<_> = read();
    read.with_context(|| format!("cannot read {}", folder.display()))
}

/// Finds threads whose messages contain every word, and a line that shows the first
/// one, by session id. Also returns what couldn't be read. Tool output isn't searched.
pub fn search(threads: &[ThreadInfo], query: &str) -> (HashMap<String, String>, Vec<String>) {
    static TEXTS: Mutex<Option<HashMap<PathBuf, Text>>> = Mutex::new(None);
    let mut texts = TEXTS.lock().unwrap();
    let texts = texts.get_or_insert_default();
    let words = words(query);
    let mut found = HashMap::new();
    let mut problems = Vec::new();
    for thread in threads {
        // OmO can list a thread whose file is gone.
        if !thread.file.exists() {
            continue;
        }
        let text = texts.entry(thread.file.clone()).or_default();
        if let Err(error) = text.read_on(&thread.file) {
            problems.push(format!("cannot read {}: {error:#}", thread.file.display()));
        }
        if let Some(line) = text.find(&words) {
            found.insert(thread.session_id.clone(), line);
        }
    }
    (found, problems)
}

pub fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// The messages in a session file.
#[derive(Default)]
struct Text {
    read: u64,
    text: String,
    lowercase: String,
}

impl Text {
    fn read_on(&mut self, path: &Path) -> Result<()> {
        let mut read = self.read;
        let same = new_lines(path, &mut read, |line| self.add(line));
        self.read = read;
        if same? {
            return Ok(());
        }
        *self = Self::default();
        self.read_on(path)
    }

    fn add(&mut self, line: &[u8]) {
        let start = start(line);
        let message = start.starts_with(r#"{"type":"message"#)
            && [r#""role":"user""#, r#""role":"assistant""#]
                .iter()
                .any(|role| start.contains(role));
        if message && let Ok(entry) = serde_json::from_slice::<Value>(line) {
            let text = transcript::text_of(&entry["message"]);
            self.lowercase.push_str(&text.to_lowercase());
            self.lowercase.push('\n');
            self.text.push_str(&text);
            self.text.push('\n');
        }
    }

    fn find(&self, words: &[String]) -> Option<String> {
        let first = words.first()?;
        if !words.iter().all(|word| self.lowercase.contains(word)) {
            return None;
        }
        let (line, at) = self.text.lines().find_map(|line| {
            let lowercase = line.to_lowercase();
            let at = lowercase.find(first)?;
            Some((line, lowercase[..at].chars().count()))
        })?;
        // The list is narrow, so the word has to come early.
        let skipped = at.saturating_sub(12);
        let shown: String = line.chars().skip(skipped).take(80).collect();
        let dots = if skipped > 0 { "…" } else { "" };
        Some(format!("{dots}{}", shown.trim()))
    }
}

/// The model that the thread last used.
pub fn last_model(entries: &[Value]) -> Option<String> {
    let model = entries
        .iter()
        .rev()
        .find_map(|entry| match entry["type"].as_str()? {
            "model_change" => entry["modelId"].as_str(),
            "message" => entry["message"]["model"].as_str(),
            _ => None,
        });
    model.map(str::to_string)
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

/// All entries of a session file, also those of its other branches.
pub fn entries(file: &Path) -> Result<Vec<Value>> {
    read_tail(file, u64::MAX)
}

/// The entries up to the one named `last`, as many as fit in `limit` bytes, and
/// whether these reach back to the start of the file.
pub fn older(file: &Path, last: &str, limit: usize) -> Result<(Vec<Value>, bool)> {
    let id = format!(r#""id":"{last}""#);
    let mut reader = BufReader::new(File::open(file)?);
    let mut lines = VecDeque::new();
    let (mut size, mut whole) = (0, true);
    loop {
        let mut line = Vec::new();
        if reader.read_until(b'\n', &mut line)? == 0 {
            // The id isn't where it is expected, so this takes the slow way.
            return Ok((read_tail(file, u64::MAX)?, true));
        }
        let found = start(&line).contains(&id);
        size += line.len();
        lines.push_back(line);
        while size > limit && lines.len() > 1 {
            size -= lines.pop_front().map_or(0, |line| line.len());
            whole = false;
        }
        if found {
            let entries = lines
                .iter()
                .filter_map(|line| serde_json::from_slice(line).ok());
            return Ok((entries.collect(), whole));
        }
    }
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
    use std::io::Write as _;

    #[test]
    fn skips_lines_that_are_cut_off() {
        let entries = parse_tail(b"d\":1}\n{\"id\":\"a\"}\n{\"id\":\"b\"}\n{\"id\":");
        assert_eq!(entries, [json!({"id": "a"}), json!({"id": "b"})]);
    }

    #[test]
    fn opens_a_database_that_nobody_writes() {
        let path = std::env::temp_dir().join(format!("omo #1 {}.sqlite", std::process::id()));
        let db = Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE t (n); INSERT INTO t VALUES (7);")
            .unwrap();
        drop(db);
        let read = open_at(&path)
            .and_then(|db| Ok(db.query_row("SELECT n FROM t", [], |row| row.get::<_, i64>(0))?));
        fs::remove_file(&path).unwrap();
        assert_eq!(read.unwrap(), 7);
    }

    #[test]
    fn lists_threads_from_session_files() {
        let root = std::env::temp_dir().join(format!("omo-client-list-{}", std::process::id()));
        let folder = root.join("--work-project--");
        fs::create_dir_all(&folder).unwrap();
        let header =
            |id: &str| format!(r#"{{"type":"session","id":"{id}","cwd":"/work/project"}}"#);
        let message = r#"{"type":"message","timestamp":"1970-01-01T00:00:07.000Z","message":{"role":"user","content":"\nFix it\nplease"}}"#;
        let child = r#"{"type":"session","id":"d","cwd":"/work","spawnedBy":{"taskId":"t"}}"#;
        for (id, content) in [
            ("a", format!("{}\n{message}\n", header("a"))),
            ("b", format!("{}\n", header("b"))),
            ("c", format!("{}\n{message}\n", header("c"))),
            ("d", format!("{child}\n{message}\n")),
        ] {
            fs::write(folder.join(format!("2026_{id}.jsonl")), content).unwrap();
        }
        let list = || {
            let threads = sessions(&root, &HashSet::from(["c".to_string()]), &mut Vec::new());
            let listed = threads.into_iter();
            let listed = listed.map(|t| (t.session_id, t.title, t.project, t.active));
            listed.collect::<Vec<_>>()
        };
        let unnamed = list();
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(folder.join("2026_a.jsonl"))
            .unwrap();
        file.write_all(b"{\"type\":\"session_info\",\"name\":\"Repair\"}\n{\"type\":\"mess")
            .unwrap();
        let named = list();
        fs::remove_dir_all(&root).unwrap();
        let thread = |title: &str| ("a".into(), title.into(), "project".into(), 7);
        assert_eq!(
            (unnamed, named),
            (vec![thread("Fix it")], vec![thread("Repair")])
        );
    }

    #[test]
    fn a_thread_is_paused_until_its_own_state_changes() {
        let mut session = Session::default();
        session.add(br#"{"type":"session","id":"a","cwd":"/project"}"#);
        let mut after = |id: &str, state: &str| {
            let data = json!({"state": state, "rootSessionId": id});
            // The engine writes the fields in this order.
            let line =
                format!(r#"{{"type":"custom","customType":"session-lifecycle","data":{data}}}"#);
            session.add(line.as_bytes());
            session.paused
        };
        assert!(!after("a", "running"));
        assert!(after("a", "paused"));
        // A copy has the states of its original.
        assert!(after("original", "running"));
        assert!(!after("a", "running"));
    }

    #[test]
    fn choices_from_the_terminal_count_for_threads_of_the_app_too() {
        let mark = |kind: &str, id: &str, mut data: Value| {
            data["sessionId"] = json!(id);
            data["at"] = json!("1970-01-01T00:00:09.000Z");
            // The engine writes the fields in this order.
            format!(r#"{{"type":"custom","customType":"{kind}","data":{data}}}"#)
        };
        let settled = |id: &str, on: bool| mark("session_settled", id, json!({"settled": on}));
        for app in [true, false] {
            let name = format!("vk-choices-{}-{app}", std::process::id());
            let root = std::env::temp_dir().join(name);
            fs::create_dir_all(root.join("project")).unwrap();
            let path = root.join("project/2026_a.jsonl");
            let mut file = File::create(&path).unwrap();
            let mut list_after = |line: &str| {
                writeln!(file, "{line}").unwrap();
                let thread = ThreadInfo {
                    title: "In the app".into(),
                    file: path.clone(),
                    session_id: "a".into(),
                    ..ThreadInfo::default()
                };
                let app = if app {
                    vec![(thread, true, 1)]
                } else {
                    Vec::new()
                };
                let (threads, _) = combine(Ok(app), &root, &root.join("notes.json"));
                let listed = threads.into_iter();
                listed
                    .map(|t| (t.title, t.active, t.done || t.archived))
                    .collect::<Vec<_>>()
            };
            list_after(r#"{"type":"session","id":"a","cwd":"/project"}"#);
            list_after(
                r#"{"type":"message","timestamp":"1970-01-01T00:00:07.000Z","message":{"role":"user","content":"Hi"}}"#,
            );
            let named = |done| [("Named".to_string(), 7, done)];
            let line = r#"{"type":"session_info","name":"Named"}"#;
            assert_eq!(list_after(line), named(false));
            assert_eq!(list_after(&settled("a", true)), named(true));
            assert_eq!(list_after(&settled("a", false)), named(false));
            // A copy has the marks of its original.
            assert_eq!(list_after(&settled("original", true)), named(false));
            let archived = mark("session_archived", "a", json!({"archived": true}));
            assert_eq!(list_after(&archived), named(true));
            let archived = mark("session_archived", "a", json!({"archived": false}));
            assert_eq!(list_after(&archived), named(false));
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn unreadable_data_leaves_the_other_threads_in_the_list() {
        let root = std::env::temp_dir().join(format!("vellkite-bad-{}", std::process::id()));
        let folder = root.join("sessions/project");
        // A folder in place of a file can't be read on any system.
        fs::create_dir_all(folder.join("2026_bad.jsonl")).unwrap();
        let source = concat!(
            "{\"type\":\"session\",\"id\":\"a\",\"cwd\":\"/project\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"Fix it\"}}\n"
        );
        fs::write(folder.join("2026_a.jsonl"), source).unwrap();
        let notes = root.join("notes.json");
        fs::write(&notes, "{").unwrap();
        let app = Err(anyhow::anyhow!("no such column"));
        let (threads, problems) = combine(app, &root.join("sessions"), &notes);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].title, "Fix it");
        // Its real approval mode is unknown.
        assert_eq!(threads[0].permission, Some("ask"));
        assert_eq!(problems.len(), 3);
    }

    #[test]
    fn reads_older_entries_in_parts() {
        let file = std::env::temp_dir().join(format!("vellkite-older-{}", std::process::id()));
        let line = |id: &str| format!("{{\"type\":\"message\",\"id\":\"{id}\"}}\n");
        fs::write(&file, ["a", "b", "c", "d"].map(line).concat()).unwrap();
        let read = |last: &str, limit: usize| {
            let (entries, whole) = older(&file, last, limit).unwrap();
            let ids = entries.iter().map(|entry| entry["id"].as_str().unwrap());
            (ids.collect::<String>(), whole)
        };
        let size = line("a").len();
        let parts = [read("c", 2 * size), read("a", 2 * size), read("c", 1)];
        let missing = read("x", size);
        fs::remove_file(&file).unwrap();
        let expected = [("bc", false), ("a", true), ("c", false)];
        assert_eq!(parts, expected.map(|(ids, whole)| (ids.into(), whole)));
        assert_eq!(missing, ("abcd".into(), true));
    }

    #[test]
    fn a_chosen_approval_mode_counts_until_it_changes_in_the_app() {
        let folder = std::env::temp_dir().join(format!("vk-approval-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let notes = folder.join("notes.json");
        let chosen = json!({"mode": "full-access", "app": "ask"});
        fs::write(&notes, json!({"id": {"approval": chosen}}).to_string()).unwrap();
        let opens_in = |app: Result<&'static str>| {
            let app = app.map(|mode| {
                let thread = ThreadInfo {
                    title: String::new(),
                    project: String::new(),
                    cwd: PathBuf::new(),
                    file: PathBuf::new(),
                    session_id: "id".into(),
                    permission: Some(mode),
                    ..ThreadInfo::default()
                };
                vec![(thread, true, 0)]
            });
            let (threads, _) = combine(app, &folder.join("sessions"), &notes);
            threads.first().and_then(|thread| thread.permission)
        };
        assert_eq!(opens_in(Ok("ask")), Some("full-access"));
        assert_eq!(opens_in(Ok("read-only")), Some("read-only"));
        assert_eq!(opens_in(Err(anyhow::anyhow!("locked"))), None);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_new_message_brings_a_done_thread_back() {
        let none = json!({});
        assert!(!is_done(5, 0, 0, &none));
        assert!(is_done(5, 6, 0, &none));
        assert!(!is_done(7, 6, 0, &none));
        assert!(!is_done(5, 6, 0, &json!({"reopened": 7})));
        assert!(is_done(5, 0, 0, &json!({"done": 8, "reopened": 0})));
    }

    #[test]
    fn finds_words_in_messages_only() {
        let file = std::env::temp_dir().join(format!("omo-client-find-{}", std::process::id()));
        let line = |role: &str, text: &str| {
            let message = json!({"role": role, "content": text});
            format!(r#"{{"type":"message","message":{message}}}"#) + "\n"
        };
        fs::write(&file, line("user", "Hello\nWhy does the Blue build fail?")).unwrap();
        let mut text = Text::default();
        text.read_on(&file).unwrap();
        let more = line("assistant", "Fixed") + &line("toolResult", "secret");
        let mut writer = fs::OpenOptions::new().append(true).open(&file).unwrap();
        writer.write_all(more.as_bytes()).unwrap();
        text.read_on(&file).unwrap();
        fs::remove_file(&file).unwrap();
        let find = |query| text.find(&words(query));
        assert_eq!(
            find("BLUE fixed").as_deref(),
            Some("…hy does the Blue build fail?")
        );
        assert_eq!(
            (find("secret"), find("blue red"), find(" ")),
            (None, None, None)
        );
    }

    #[test]
    fn knows_the_model_a_thread_used() {
        let entries = [
            json!({"type": "model_change", "modelId": "old"}),
            json!({"type": "message", "message": {"role": "assistant", "model": "new"}}),
            json!({"type": "message", "message": {"role": "user"}}),
        ];
        assert_eq!(last_model(&entries).as_deref(), Some("new"));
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

    #[test]
    fn local_titles_and_pins_round_trip_without_changing_the_session() {
        let root = std::env::temp_dir().join(format!("vellkite-pins-{}", std::process::id()));
        let notes = root.join("notes.json");
        let folder = root.join("project");
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("2026_a.jsonl");
        let source = concat!(
            "{\"type\":\"session\",\"id\":\"a\",\"cwd\":\"/project\"}\n",
            "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"Original\"}}\n"
        );
        fs::write(&file, source).unwrap();
        let load = || {
            let mut thread = sessions(&root, &HashSet::new(), &mut Vec::new())
                .pop()
                .unwrap();
            thread.apply_notes(&read_notes(&notes).unwrap()["a"]);
            thread
        };
        note(&notes, "a", "used", json!(7)).unwrap();
        note(&notes, "a", "pinned", json!(true)).unwrap();
        note(&notes, "a", "title", json!("From an old version")).unwrap();
        assert_eq!(load().title, "From an old version");
        set_title_in(&notes, &load(), "Personal").unwrap();
        let custom = load();
        assert!(custom.pinned && custom.renamed);
        assert_eq!(custom.title, "Personal");
        note(&notes, "a", "pinned", json!(false)).unwrap();
        reset_title_in(&notes, &custom).unwrap();
        let restored = load();
        assert!(!restored.pinned && restored.original.is_none());
        assert_eq!(restored.title, "Original");
        assert_eq!(restored.active, 7);
        assert_eq!(fs::read_to_string(&file).unwrap(), source);
        // A reset title stays, whatever happens in the thread.
        assert!(!restored.wants_title(9, Some("Ship")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_model_titles_a_thread_until_someone_else_does() {
        let root = std::env::temp_dir().join(format!("vellkite-titles-{}", std::process::id()));
        let notes = root.join("notes.json");
        let load = |source: &str| {
            let mut thread = ThreadInfo {
                title: source.into(),
                project: String::new(),
                cwd: PathBuf::new(),
                file: PathBuf::new(),
                session_id: "a".into(),
                ..ThreadInfo::default()
            };
            thread.apply_notes(&read_notes(&notes).unwrap()["a"]);
            thread
        };
        let new = load("hi");
        assert!(!new.wants_title(2, None));
        assert!(new.wants_title(3, None) && new.wants_title(1, Some("Ship")));

        let title = AutoTitle {
            text: Some("Ship the app".into()),
            replaced: "hi".into(),
            original: Some("hi".into()),
            goal: Some("Ship".into()),
        };
        note_auto_title(&notes, "a", &title).unwrap();
        let titled = load("hi");
        assert_eq!(titled.title, "Ship the app");
        assert_eq!(titled.original.as_deref(), Some("hi"));
        // omo has the title now, and it is still one that a model wrote.
        let stored = load("Ship the app");
        assert_eq!(stored.original.as_deref(), Some("hi"));
        assert!(stored.wants_title(9, Some("Test")));
        assert!(!titled.wants_title(9, None) && !titled.wants_title(9, Some("Ship")));
        assert!(titled.wants_title(9, Some("Test")));

        let renamed_in_omo = load("Release");
        assert_eq!(renamed_in_omo.title, "Release");
        assert!(!renamed_in_omo.wants_title(9, Some("Test")));

        set_title_in(&notes, &stored, "Mine").unwrap();
        for source in ["Ship the app", "Mine"] {
            let renamed_here = load(source);
            assert_eq!(renamed_here.title, "Mine");
            assert_eq!(renamed_here.original.as_deref(), Some("hi"));
            assert!(!renamed_here.wants_title(9, Some("Test")));
        }
        assert_eq!(load("Later in the terminal").title, "Later in the terminal");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn keeps_notes_on_each_thread() {
        let folder = std::env::temp_dir().join(format!("omo-client-notes-{}", std::process::id()));
        let path = folder.join("notes.json");
        note(&path, "a", "used", json!(5)).unwrap();
        note(&path, "a", "autoCompaction", json!(false)).unwrap();
        note(&path, "b", "used", json!(6)).unwrap();
        let notes = read_notes(&path).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(
            notes,
            json!({"a": {"used": 5, "autoCompaction": false}, "b": {"used": 6}})
        );
    }
}

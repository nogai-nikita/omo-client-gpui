//! Exchanges JSON lines with the omo engine that runs a thread.

use std::{
    io::{BufRead, Write as _},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use crate::{bundle, host};

/// The `omo` of the terminal, found on PATH.
const TERMINAL_OMO: &str = "omo";

/// How the omo that runs the threads gets updates.
#[derive(Clone, Debug, PartialEq)]
pub enum Updates {
    /// With `omo update`.
    Terminal,
    /// Together with the OmO app at this path, which installs its own updates.
    App(PathBuf),
    /// Not from here.
    Never,
}

#[derive(Clone)]
pub enum Source {
    New,
    /// A session to copy history from. The engine only reads the source.
    Fork {
        /// Its id or file.
        from: String,
        /// The id of your message that the copy ends before. None copies everything.
        before: Option<String>,
    },
    /// An existing thread to continue in place.
    Session {
        file: PathBuf,
        id: String,
    },
}

/// The engine's names for what the agent may do without asking, from most to least.
pub const APPROVAL_MODES: [&str; 6] = [
    "full-access",
    "workspace",
    "auto",
    "accept-edits",
    "read-only",
    "ask",
];

#[derive(Clone)]
pub struct EngineConfig {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub source: Source,
    pub permission: Option<&'static str>,
}

pub enum EngineEvent {
    Record(Value),
    Disconnected(String),
}

/// A connection to the engine that runs a thread. Dropping it only disconnects:
/// the engine finishes the turn and keeps background work going.
pub struct Engine {
    records: mpsc::Sender<String>,
    next_id: u64,
    /// The engine's handle for the thread.
    session: Option<String>,
    /// Whether this app's engine runs the thread, and not OmO's.
    own: bool,
}

/// The folder of the OmO app. On macOS, that is the app itself.
fn omo_app() -> Option<PathBuf> {
    if cfg!(windows) {
        let data = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
        Some(data.join(r"Programs\omo"))
    } else {
        Some("/Applications/OmO.app".into())
    }
}

/// Where the OmO app keeps its engine.
fn bundled_omo() -> Option<PathBuf> {
    let app = omo_app()?;
    if cfg!(windows) {
        Some(app.join(r"resources\omo-runtime\win32-x64\omo.exe"))
    } else {
        let runtimes = app.join("Contents/Resources/omo-runtime");
        let runtime = if cfg!(target_arch = "x86_64") {
            "darwin-x64"
        } else {
            "darwin-arm64"
        };
        Some(runtimes.join(runtime).join("omo"))
    }
}

/// The `OMO_BIN` override, then the `omo` of the terminal.
pub fn default_program() -> PathBuf {
    std::env::var_os("OMO_BIN").map_or(TERMINAL_OMO.into(), PathBuf::from)
}

/// What to run for this program. The engine inside the OmO app stands in for the `omo`
/// of the terminal if there is none. This blocks.
pub fn installed(program: &Path) -> PathBuf {
    if program != Path::new(TERMINAL_OMO) || bundle::on_path(TERMINAL_OMO) {
        return program.into();
    }
    bundled_omo()
        .filter(|bundled| bundled.exists())
        .unwrap_or(program.into())
}

/// Whether there is neither an `omo` of the terminal nor one in the OmO app. This blocks.
pub fn is_missing(program: &Path) -> bool {
    let program = installed(program);
    program == Path::new(TERMINAL_OMO) && !bundle::on_path(TERMINAL_OMO)
}

/// Any other path in `OMO_BIN` names a certain omo, which has to stay as it is.
pub fn updates(program: &Path) -> Updates {
    if program == Path::new(TERMINAL_OMO) {
        return Updates::Terminal;
    }
    match omo_app().filter(|app| program.starts_with(app)) {
        Some(app) if cfg!(windows) => Updates::App(app.join("OmO.exe")),
        Some(app) => Updates::App(app),
        None => Updates::Never,
    }
}

impl Engine {
    /// Joins the engine that has the thread open, or opens it in this app's engine. This blocks.
    pub fn open(config: &EngineConfig) -> Result<(Self, async_channel::Receiver<EngineEvent>)> {
        Ok(Self::over(host::open(config)?))
    }

    pub fn over(connection: host::Connection) -> (Self, async_channel::Receiver<EngineEvent>) {
        let host::Connection {
            reader,
            mut writer,
            session,
            own,
            recovered,
        } = connection;
        // Writes get their own thread so a full socket never blocks the UI.
        let (records, outgoing) = mpsc::channel::<String>();
        thread::spawn(move || {
            for record in outgoing {
                if writer.write_all(record.as_bytes()).is_err() {
                    // The engine is gone; the reader thread reports it.
                    break;
                }
            }
            // Fails only if the engine already closed the connection.
            let _ = writer.shutdown(std::net::Shutdown::Both);
        });
        let (events, incoming) = async_channel::unbounded();
        let this_session = session.clone();
        thread::spawn(move || {
            let emit = |record: Value| {
                let other = record["sessionId"]
                    .as_str()
                    .is_some_and(|id| id != this_session);
                other || events.send_blocking(EngineEvent::Record(record)).is_ok()
            };
            if let Some(recovered) = recovered {
                emit(recovered);
            }
            let read = read_records(reader, emit);
            let reason = match read {
                Ok(()) => "the engine closed the connection".into(),
                Err(error) => format!("{error:#}"),
            };
            // A closed channel means the thread was left and nobody needs this.
            let _ = events.send_blocking(EngineEvent::Disconnected(reason));
        });
        let engine = Self {
            records,
            next_id: 0,
            session: Some(session),
            own,
        };
        (engine, incoming)
    }

    /// An engine without a process, and the records sent to it.
    #[cfg(test)]
    pub fn recording() -> (Self, mpsc::Receiver<String>) {
        let (records, sent) = mpsc::channel();
        (
            Self {
                records,
                next_id: 0,
                session: None,
                own: true,
            },
            sent,
        )
    }

    /// The same, but as if OmO's engine runs the thread.
    #[cfg(test)]
    pub fn recording_for_omo() -> (Self, mpsc::Receiver<String>) {
        let (engine, sent) = Self::recording();
        (
            Self {
                own: false,
                ..engine
            },
            sent,
        )
    }

    pub fn is_own(&self) -> bool {
        self.own
    }

    /// Sends a command and returns the id its response will carry.
    pub fn send(&mut self, mut command: Value) -> String {
        self.next_id += 1;
        let id = format!("c{}", self.next_id);
        command["id"] = json!(id);
        self.write(command);
        id
    }

    /// Answers a dialog. The record's id is the dialog's own id.
    pub fn answer(&self, dialog_id: &str, mut answer: Value) {
        answer["type"] = json!("extension_ui_response");
        answer["id"] = json!(dialog_id);
        self.write(answer);
    }

    fn write(&self, mut record: Value) {
        if let Some(session) = &self.session {
            record["sessionId"] = json!(session);
        }
        // Fails only after the engine exits, which arrives as EngineEvent::Disconnected.
        let _ = self.records.send(format!("{record}\n"));
    }
}

/// Splits on LF only: U+2028 and U+2029 are valid inside a record.
pub fn read_records(mut input: impl BufRead, mut emit: impl FnMut(Value) -> bool) -> Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let record = serde_json::from_slice(&line).context("the engine sent invalid JSON")?;
        if !emit(record) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_records_on_line_feeds_only() {
        let input = "{\"a\":\"x\u{2028}y\"}\r\n\n{\"a\":\"z\"}";
        let mut records = Vec::new();
        read_records(input.as_bytes(), |record| {
            records.push(record);
            true
        })
        .unwrap();
        assert_eq!(records, [json!({"a": "x\u{2028}y"}), json!({"a": "z"})]);
    }

    #[test]
    fn updates_the_engine_of_the_app_with_the_app() {
        let bundled = bundled_omo().unwrap();
        let Updates::App(app) = updates(&bundled) else {
            panic!("the app's engine gets no updates");
        };
        assert!(app.starts_with(omo_app().unwrap()));
        assert_eq!(updates(Path::new(TERMINAL_OMO)), Updates::Terminal);
        assert_eq!(updates(Path::new("/opt/omo")), Updates::Never);
    }

    #[test]
    fn reports_invalid_json() {
        assert!(read_records("nope\n".as_bytes(), |_| true).is_err());
    }
}

//! Exchanges JSON lines with an omo engine: a child process, or the engine
//! that already has the thread open.

use std::{
    io::{BufRead, BufReader, Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use crate::host;

const BUNDLED_OMO: &str = "/Applications/OmO.app/Contents/Resources/omo-runtime/darwin-arm64/omo";

#[derive(Clone)]
pub enum Source {
    New,
    /// A session to copy history from. The engine only reads the source.
    Fork(String),
    /// An existing thread to continue in place.
    Session {
        file: PathBuf,
        id: String,
    },
}

#[derive(Clone)]
pub struct EngineConfig {
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub source: Source,
    pub permission: Option<&'static str>,
}

pub enum EngineEvent {
    Record(Value),
    Exited { status: String, stderr: String },
}

/// A handle to an engine. Dropping it shuts down a child engine, and only
/// disconnects from an engine that another app started.
pub struct Engine {
    records: mpsc::Sender<String>,
    next_id: u64,
    /// The engine's handle for the thread, when it can serve several.
    session: Option<String>,
    /// Closes when the child engine has exited. None if another app runs the engine.
    exited: Option<async_channel::Receiver<()>>,
}

/// The `OMO_BIN` override, then the engine inside OmO.app, then `omo` on PATH.
pub fn default_program() -> PathBuf {
    if let Some(program) = std::env::var_os("OMO_BIN") {
        return program.into();
    }
    let bundled = Path::new(BUNDLED_OMO);
    if bundled.exists() {
        bundled.into()
    } else {
        "omo".into()
    }
}

impl Engine {
    /// Joins the engine that has the thread open, or starts one. This blocks.
    ///
    /// Only one engine may write a thread. If another one takes it between the
    /// two steps, the engine started here refuses to open the file and exits.
    pub fn open(config: &EngineConfig) -> Result<(Self, async_channel::Receiver<EngineEvent>)> {
        if let Source::Session { file, id } = &config.source
            && let Some(connection) = host::attach(file, id)?
        {
            return Ok(Self::join(connection));
        }
        Self::spawn(config)
    }

    fn join(connection: host::Connection) -> (Self, async_channel::Receiver<EngineEvent>) {
        let host::Connection {
            reader,
            mut writer,
            session,
        } = connection;
        let (records, outgoing) = mpsc::channel::<String>();
        thread::spawn(move || {
            for record in outgoing {
                if writer.write_all(record.as_bytes()).is_err() {
                    break;
                }
            }
            // Fails only if the engine already closed the connection.
            let _ = writer.shutdown(std::net::Shutdown::Both);
        });
        let (events, incoming) = async_channel::unbounded();
        let own = session.clone();
        thread::spawn(move || {
            let read = read_records(reader, |record| {
                let other = record["sessionId"].as_str().is_some_and(|id| id != own);
                other || events.send_blocking(EngineEvent::Record(record)).is_ok()
            });
            let status = match read {
                Ok(()) => "disconnected".into(),
                Err(error) => format!("connection failed: {error:#}"),
            };
            // A closed channel means the thread was released and nobody needs this.
            let _ = events.send_blocking(EngineEvent::Exited {
                status,
                stderr: String::new(),
            });
        });
        (
            Self {
                records,
                next_id: 0,
                session: Some(session),
                exited: None,
            },
            incoming,
        )
    }

    fn spawn(config: &EngineConfig) -> Result<(Self, async_channel::Receiver<EngineEvent>)> {
        let mut command = Command::new(&config.program);
        command.args(["--mode", "rpc"]);
        match &config.source {
            Source::New => {}
            Source::Fork(source) => {
                command.args(["--fork", source]);
            }
            Source::Session { file, .. } => {
                command.arg("--session").arg(file);
            }
        }
        if let Some(permission) = config.permission {
            command.args(["--permission-preset", permission]);
        }
        let mut child = command
            .current_dir(&config.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("could not start {}", config.program.display()))?;

        let mut stdin = child.stdin.take().context("engine stdin is not piped")?;
        let stdout = child.stdout.take().context("engine stdout is not piped")?;
        let mut stderr = child.stderr.take().context("engine stderr is not piped")?;

        // Writes get their own thread so a full pipe never blocks the UI.
        let (records, outgoing) = mpsc::channel::<String>();
        thread::spawn(move || {
            for record in outgoing {
                if stdin.write_all(record.as_bytes()).is_err() {
                    // The engine is gone; the reader thread reports its exit.
                    break;
                }
            }
        });

        let stderr = thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stderr.read_to_end(&mut bytes);
            let mut text = String::from_utf8_lossy(&bytes).into_owned();
            if let Err(error) = result {
                text.push_str(&format!("\n(stderr closed early: {error})"));
            }
            text
        });

        let (alive, exited) = async_channel::bounded(1);
        let (events, incoming) = async_channel::unbounded();
        thread::spawn(move || {
            let read = read_records(BufReader::new(stdout), |record| {
                events.send_blocking(EngineEvent::Record(record)).is_ok()
            });
            let status = match (read, child.wait()) {
                (Err(error), _) => format!("read failed: {error:#}"),
                (_, Ok(status)) => status.to_string(),
                (_, Err(error)) => format!("unknown status: {error}"),
            };
            drop(alive);
            let stderr = stderr.join().unwrap_or_default();
            // A closed channel means the window is gone and nobody needs this.
            let _ = events.send_blocking(EngineEvent::Exited { status, stderr });
        });

        Ok((
            Self {
                records,
                next_id: 0,
                session: None,
                exited: Some(exited),
            },
            incoming,
        ))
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
                exited: None,
            },
            sent,
        )
    }

    /// Shuts the engine down. The result closes once it no longer holds the thread.
    pub fn close(self) -> Option<async_channel::Receiver<()>> {
        self.exited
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
        // Fails only after the engine exits, which arrives as EngineEvent::Exited.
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
    fn reports_invalid_json() {
        assert!(read_records("nope\n".as_bytes(), |_| true).is_err());
    }
}

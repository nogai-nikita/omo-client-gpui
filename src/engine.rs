//! Runs the omo engine as a child process and exchanges JSON lines with it.

use std::{
    io::{BufRead, BufReader, Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

const BUNDLED_OMO: &str = "/Applications/OmO.app/Contents/Resources/omo-runtime/darwin-arm64/omo";

pub struct EngineConfig {
    pub program: PathBuf,
    pub cwd: PathBuf,
    /// A session to copy history from. The engine only reads the source.
    pub fork: Option<String>,
}

pub enum EngineEvent {
    Record(Value),
    Exited { status: String, stderr: String },
}

/// A handle to the running engine. Dropping it closes the engine's stdin,
/// which the engine treats as a request to shut down.
pub struct Engine {
    records: mpsc::Sender<String>,
    next_id: u64,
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
    pub fn spawn(config: &EngineConfig) -> Result<(Self, async_channel::Receiver<EngineEvent>)> {
        let mut command = Command::new(&config.program);
        command.args(["--mode", "rpc"]);
        if let Some(source) = &config.fork {
            command.args(["--fork", source]);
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
            let stderr = stderr.join().unwrap_or_default();
            // A closed channel means the window is gone and nobody needs this.
            let _ = events.send_blocking(EngineEvent::Exited { status, stderr });
        });

        Ok((
            Self {
                records,
                next_id: 0,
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
            },
            sent,
        )
    }

    /// Sends a command and returns the id its response will carry.
    pub fn send(&mut self, mut command: Value) -> String {
        self.next_id += 1;
        let id = format!("c{}", self.next_id);
        command["id"] = json!(id);
        self.write(&command);
        id
    }

    /// Answers a dialog. The record's id is the dialog's own id.
    pub fn answer(&self, dialog_id: &str, mut answer: Value) {
        answer["type"] = json!("extension_ui_response");
        answer["id"] = json!(dialog_id);
        self.write(&answer);
    }

    fn write(&self, record: &Value) {
        // Fails only after the engine exits, which arrives as EngineEvent::Exited.
        let _ = self.records.send(format!("{record}\n"));
    }
}

/// Splits on LF only: U+2028 and U+2029 are valid inside a record.
fn read_records(mut input: impl BufRead, mut emit: impl FnMut(Value) -> bool) -> Result<()> {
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

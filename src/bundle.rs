//! What differs between systems, and when this runs as an app and not from a terminal.

use std::{
    env,
    ffi::{OsStr, OsString},
    io::{self, Read, Write as _},
    process::{Command, Output, Stdio},
    sync::{LazyLock, mpsc},
    thread,
    time::{Duration, Instant},
};

fn is_app() -> bool {
    static IS_APP: LazyLock<bool> = LazyLock::new(|| {
        let program = env::current_exe().unwrap_or_default();
        program.to_string_lossy().contains(".app/Contents/MacOS/")
    });
    *IS_APP
}

/// Whether the system lets this program show notifications of its own. macOS only
/// lets apps in a bundle do that.
pub fn can_notify() -> bool {
    cfg!(windows) || is_app()
}

/// A key with the modifier that shortcuts have on this system.
macro_rules! shortcut {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}
pub(crate) use shortcut;

/// A command that runs unseen. Windows would open a console window for it.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command
}

/// Runs a command with this input to its end, or stops it if that takes too long.
pub fn output_within(mut command: Command, input: Vec<u8>, limit: Duration) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // Fails only if the command ends without reading it, and then its status counts.
        thread::spawn(move || stdin.write_all(&input));
    }
    let (stdout, stderr) = (read_all(child.stdout.take()), read_all(child.stderr.take()));
    let deadline = Instant::now() + limit;
    let late = || io::Error::new(io::ErrorKind::TimedOut, "it took too long");
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(late());
        }
        thread::sleep(Duration::from_millis(10));
    };
    // A process that it started can keep these open.
    let rest = |output: mpsc::Receiver<io::Result<Vec<u8>>>| {
        let left = deadline.saturating_duration_since(Instant::now());
        output.recv_timeout(left).map_err(|_| late())?
    };
    Ok(Output {
        status,
        stdout: rest(stdout)?,
        stderr: rest(stderr)?,
    })
}

fn read_all(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (sender, output) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = pipe.map_or(Ok(0), |mut pipe| pipe.read_to_end(&mut bytes));
        // Fails only if nobody waits for it anymore.
        let _ = sender.send(read.map(|_| bytes));
    });
    output
}

/// The variables of a new terminal. macOS starts apps with almost none, but the
/// agent's commands need the ones from your shell, like PATH. Empty in a terminal.
#[cfg(unix)]
pub fn environment() -> &'static [(OsString, OsString)] {
    static ENVIRONMENT: LazyLock<Vec<(OsString, OsString)>> = LazyLock::new(|| {
        if !is_app() {
            return Vec::new();
        }
        let shell = env::var_os("SHELL").unwrap_or("/bin/zsh".into());
        let output = Command::new(shell)
            .args([
                "-l",
                "-i",
                "-c",
                "printf '\\0omo-client\\0'; /usr/bin/env -0",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        // Without the shell's variables, the engine still runs.
        output.map_or(Vec::new(), |output| parse(&output.stdout))
    });
    &ENVIRONMENT
}

/// Empty, because Windows starts apps with the same variables as a terminal.
#[cfg(windows)]
pub fn environment() -> &'static [(OsString, OsString)] {
    &[]
}

/// Whether a new terminal finds this program. This blocks.
pub fn on_path(program: &str) -> bool {
    let path = environment()
        .iter()
        .find(|(name, _)| name == "PATH")
        .map(|(_, path)| path.clone())
        .or_else(|| env::var_os("PATH"));
    let file = format!("{program}{}", env::consts::EXE_SUFFIX);
    path.is_some_and(|path| env::split_paths(&path).any(|folder| folder.join(&file).is_file()))
}

/// A shell can print greetings first, so the variables start after a marker.
#[cfg(unix)]
fn parse(output: &[u8]) -> Vec<(OsString, OsString)> {
    use std::os::unix::ffi::OsStringExt as _;

    let mut parts = output.split(|byte| *byte == 0);
    parts.by_ref().find(|part| *part == b"omo-client");
    parts
        .filter_map(|variable| {
            let at = variable.iter().position(|byte| *byte == b'=')?;
            let (name, value) = (&variable[..at], &variable[at + 1..]);
            // These describe the shell itself.
            let own: [&[u8]; 4] = [b"_", b"PWD", b"OLDPWD", b"SHLVL"];
            let text = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
            (!own.contains(&name)).then(|| (text(name), text(value)))
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn stops_a_command_that_takes_too_long() {
        let shell = |script: &str| {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            command
        };
        let done = output_within(
            shell("cat; echo err >&2; exit 3"),
            b"out\n".into(),
            Duration::MAX / 4,
        );
        let done = done.unwrap();
        assert_eq!(
            (&*done.stdout, &*done.stderr),
            (&b"out\n"[..], &b"err\n"[..])
        );
        assert_eq!(done.status.code(), Some(3));
        let late = output_within(shell("exec sleep 600"), Vec::new(), Duration::ZERO);
        let late = late.unwrap_err();
        assert_eq!(late.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn reads_variables_after_a_greeting() {
        let output = b"Hello A=1\n\0omo-client\0PATH=/a:/b\0SHLVL=2\0TEXT=x=y\nz\0";
        let expected = [("PATH", "/a:/b"), ("TEXT", "x=y\nz")];
        let expected = expected.map(|(name, value)| (name.into(), value.into()));
        assert_eq!(parse(output), expected);
    }
}

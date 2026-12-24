//! What differs between systems, and when this runs as an app and not from a terminal.

use std::{
    env,
    ffi::{OsStr, OsString},
    process::Command,
    sync::LazyLock,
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

/// The variables of a new terminal. macOS starts apps with almost none, but the
/// agent's commands need the ones from your shell, like PATH. Empty in a terminal.
#[cfg(unix)]
pub fn environment() -> &'static [(OsString, OsString)] {
    use std::process::Stdio;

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
    fn reads_variables_after_a_greeting() {
        let output = b"Hello A=1\n\0omo-client\0PATH=/a:/b\0SHLVL=2\0TEXT=x=y\nz\0";
        let expected = [("PATH", "/a:/b"), ("TEXT", "x=y\nz")];
        let expected = expected.map(|(name, value)| (name.into(), value.into()));
        assert_eq!(parse(output), expected);
    }
}

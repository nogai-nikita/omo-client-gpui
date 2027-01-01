//! Connects to the engine that runs a thread.
//!
//! An engine host is a process of its own that outlives this app. One host runs all
//! threads opened here. A thread that OmO has open runs in OmO's host instead.

use std::{
    fs,
    io::{BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Duration,
};

#[cfg(unix)]
use std::os::unix::net::UnixStream as Socket;

use anyhow::{Context as _, Result, bail, ensure};
use hmac::{Hmac, KeyInit as _, Mac as _};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

#[cfg(windows)]
use crate::pipe::Pipe as Socket;
use crate::{
    bundle,
    engine::{self, EngineConfig, Source},
    threads,
};

mod live;
pub use live::{Update, follow};

/// Held while omo's files are replaced or an engine starts from them.
static INSTALL: Mutex<()> = Mutex::new(());

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const START_TIMEOUT: Duration = Duration::from_secs(60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

/// Where the OmO app looks for its updates.
const APP_RELEASE: &str = if cfg!(windows) {
    "https://get.omo.dev/stable/latest.yml"
} else {
    "https://get.omo.dev/stable/latest-mac.yml"
};

/// Names the newest version of the `omo` of the terminal.
const TERMINAL_RELEASE: &str = "https://get.omo.dev/channels/latest";

/// Where omo in a terminal listens.
const TERMINALS: &str = "rpc/tui";

pub struct Connection {
    pub reader: BufReader<Socket>,
    pub writer: Socket,
    pub session: String,
    pub own: bool,
    /// What the engine repaired in the thread. It says so before the thread is open.
    pub recovered: Option<Value>,
}

/// A command that the engine refused.
#[derive(Debug)]
struct Refused {
    code: String,
    message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Refused {}

pub fn open(config: &EngineConfig) -> Result<Connection> {
    open_in(&agent_dir()?, &own_socket()?, config)
}

/// Saves a change of a thread, like its title, where omo and its other apps see it. If
/// no engine has the thread open, it is opened for that long. This blocks.
pub fn change(config: &EngineConfig, command: Value) -> Result<()> {
    change_in(&agent_dir()?, &own_socket()?, config, command)
}

fn change_in(dir: &Path, own: &Path, config: &EngineConfig, mut command: Value) -> Result<()> {
    /// Quick changes of the same thread must not overtake each other.
    static CHANGE: Mutex<()> = Mutex::new(());
    let _changing = CHANGE.lock().unwrap();
    let Source::Session { file, id } = &config.source else {
        bail!("the thread has no file yet");
    };
    // The engine would start a new thread there.
    ensure!(file.exists(), "the thread's file is gone");
    let joined = match attach(dir, own, file, id)? {
        Some(connection) => Some(connection),
        None => terminal_with(dir, id),
    };
    let was_open = joined.is_some();
    let mut connection = match joined {
        Some(connection) => connection,
        None => open_own(dir, own, config)?,
    };
    connection
        .writer
        .set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let session = json!(connection.session);
    command["sessionId"] = session.clone();
    let mut ask = |command| call(&mut connection.reader, &mut connection.writer, command);
    let changed = ask(command);
    if !was_open {
        match ask(json!({"type": "unload_session", "sessionId": session})) {
            // Someone started to use the thread meanwhile, so it stays open.
            Err(error) if !error.is::<Refused>() => return Err(error),
            _ => {}
        }
    }
    changed.map(|_| ())
}

/// `dir` is the folder of the engine's files, and `own` the socket of this app's host.
fn open_in(dir: &Path, own: &Path, config: &EngineConfig) -> Result<Connection> {
    if let Source::Session { file, id } = &config.source
        && let Some(connection) = attach(dir, own, file, id)?
    {
        return Ok(connection);
    }
    open_own(dir, own, config)
}

/// Opens a thread that no engine has open in this app's host.
fn open_own(dir: &Path, own: &Path, config: &EngineConfig) -> Result<Connection> {
    let mut open = json!({"cwd": config.cwd, "kind": "interactive"});
    match &config.source {
        Source::New => {}
        Source::Fork { from, .. } => open["forkFrom"] = json!(from),
        Source::Session { file, .. } => open["sessionPath"] = json!(file),
    }
    if let Some(permission) = config.permission {
        open["permissionPreset"] = json!(permission);
    }
    let mut connection = match working_host(dir, own)? {
        Some(connection) => connection,
        None => {
            start_host(dir, own, &config.program)?;
            let stream = Socket::connect(own).context("could not reach the engine")?;
            greet(dir, stream)?.0
        }
    };
    connection.own = true;
    let mut connection = open_session(connection, open)?;
    if let Source::Fork { before, .. } = &config.source {
        prepare_copy(&mut connection, before.as_deref())?;
    }
    Ok(connection)
}

/// Gives a copied thread its own title, and takes it back to before a message.
fn prepare_copy(connection: &mut Connection, before: Option<&str>) -> Result<()> {
    connection
        .writer
        .set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let session = connection.session.clone();
    let mut ask = |mut command: Value| {
        command["sessionId"] = json!(session);
        call(&mut connection.reader, &mut connection.writer, command)
    };
    if let Some(message) = before {
        ask(json!({"type": "navigate_tree", "entryId": message}))
            .context("could not go back to that message")?;
    }
    let state = ask(json!({"type": "get_state"}))?;
    // Without a title, the list shows the first message.
    if let Some(title) = state["sessionName"].as_str() {
        let title = format!("Copy of {}", title.trim_start_matches("Copy of "));
        ask(json!({"type": "set_session_name", "name": title}))?;
    }
    connection.writer.set_read_timeout(None)?;
    Ok(())
}

/// Joins the engine that has the thread open. None if no running engine has.
fn attach(dir: &Path, own: &Path, file: &Path, id: &str) -> Result<Option<Connection>> {
    let holders = file.with_file_name("session-holders").join(id);
    let Ok(holders) = fs::read_dir(holders) else {
        return Ok(None);
    };
    let mut failed = None;
    for holder in holders.flatten() {
        // Records of engines that crashed stay behind, so an unusable one is skipped.
        let Ok(record) = fs::read(holder.path()) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<Value>(&record) else {
            continue;
        };
        let Some(socket) = record["host_socket"].as_str() else {
            continue;
        };
        let Ok(stream) = Socket::connect(socket) else {
            continue;
        };
        let (mut connection, instance) = match greet(dir, stream) {
            Ok(greeted) => greeted,
            Err(error) => {
                failed.get_or_insert(error);
                continue;
            }
        };
        connection.own = Path::new(socket) == own;
        // With the instance named, this only joins: it never opens a second copy.
        let open = json!({"sessionPath": file, "expectedHostInstance": instance});
        match open_session(connection, open) {
            Ok(connection) => return Ok(Some(connection)),
            Err(error) => match error.downcast_ref::<Refused>() {
                // The engine let go of the thread since it wrote the record.
                Some(refused)
                    if ["session_not_held", "owner_changed"].contains(&&*refused.code) => {}
                _ => return Err(error),
            },
        }
    }
    // An engine that answers wrongly may still have the thread, so it isn't opened twice.
    failed.map_or(Ok(None), Err)
}

/// Updates omo. Returns what changed or what keeps omo old, or None if it is up to
/// date. Engines that are running keep working. This blocks.
pub fn update(program: &Path) -> Result<Option<String>> {
    let _installing = INSTALL.lock().unwrap();
    let output = bundle::command(program)
        .envs(bundle::environment().iter().cloned())
        .arg("update")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not start {}. Is omo installed?", program.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "{}",
            stderr.trim().lines().last().unwrap_or("unknown error")
        );
    }
    let output = String::from_utf8_lossy(&output.stdout);
    let Some(installed) = newest_package(&output) else {
        return Ok(updated(&output));
    };
    let mut release = bundle::command("curl");
    release.args(["-fsSL", TERMINAL_RELEASE]);
    let latest = checked(release)?;
    let latest = latest.trim();
    Ok(is_newer(latest, installed)?.then(|| {
        format!(
            "omo {latest} is available, but npm and Bun only have {installed}. \
             To update, install omo from get.omo.dev."
        )
    }))
}

/// The version of an omo from npm or Bun if `omo update` found no newer package. The
/// releases on get.omo.dev can be ahead of the packages.
fn newest_package(output: &str) -> Option<&str> {
    output.lines().find_map(|line| {
        let (version, _) = line
            .strip_prefix("omo ")?
            .split_once(" is up to date (omo-ai@latest ")?;
        Some(version)
    })
}

/// The change that `omo update` reports as `omo 1.0 -> 1.1 (engine: …)`, or as
/// `omo updated 1.0 -> 1.1` if omo is from get.omo.dev.
fn updated(output: &str) -> Option<String> {
    let change = output
        .lines()
        .find_map(|line| line.strip_prefix("omo ")?.split_once(" -> "));
    let (before, after) = change?;
    let before = before.strip_prefix("updated ").unwrap_or(before);
    let after = after.split(' ').next()?;
    Some(format!("Updated omo from {before} to {after}"))
}

/// The newest version of the OmO app if the one at this path is older. This blocks.
pub fn newer_app(app: &Path) -> Result<Option<String>> {
    let installed = if cfg!(windows) {
        let mut version = bundle::command("powershell");
        version.env("OMO_APP", app).args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-Item -LiteralPath $env:OMO_APP -ErrorAction Stop).VersionInfo.ProductVersion",
        ]);
        version
    } else {
        let mut version = bundle::command("/usr/bin/plutil");
        version
            .args(["-extract", "CFBundleShortVersionString", "raw"])
            .arg(app.join("Contents/Info.plist"));
        version
    };
    let mut release = bundle::command("curl");
    release.args(["-fsSL", APP_RELEASE]);
    newer(&checked(release)?, &checked(installed)?)
}

fn checked(command: Command) -> Result<String> {
    let output = bundle::output_within(command, Vec::new(), CHECK_TIMEOUT)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(output.status.success(), "{}", stderr.trim());
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The version that a release names as `version: '1.2.3'`, if it is newer.
fn newer(release: &str, installed: &str) -> Result<Option<String>> {
    let latest = release
        .lines()
        .find_map(|line| line.strip_prefix("version:"))
        .context("the release has no version")?;
    let latest = latest.trim().trim_matches(['\'', '"']);
    Ok(is_newer(latest, installed.trim())?.then(|| latest.into()))
}

fn is_newer(latest: &str, installed: &str) -> Result<bool> {
    let numbers = |version: &str| -> Result<Vec<u64>> {
        let parts = version.split('.').map(str::parse);
        parts
            .collect::<Result<_, _>>()
            .with_context(|| format!("unknown version {version}"))
    };
    Ok(numbers(latest)? > numbers(installed)?)
}

/// Connects to this app's host if it has to keep running as it is. A host of a new
/// version takes over the threads, but that ends their background commands and
/// questions, so it has to wait for them.
fn working_host(dir: &Path, socket: &Path) -> Result<Option<Connection>> {
    let Ok(stream) = Socket::connect(socket) else {
        return Ok(None);
    };
    let (mut connection, _) = greet(dir, stream)?;
    if INSTALL.try_lock().is_err() {
        return Ok(Some(connection));
    }
    let mut ask = |command| call(&mut connection.reader, &mut connection.writer, command);
    let listed = ask(json!({"type": "list_sessions"}))?;
    for session in listed["sessions"].as_array().into_iter().flatten() {
        if session["dormant"] == true {
            continue;
        }
        match ask(json!({"type": "get_state", "sessionId": session["sessionId"]})) {
            Ok(state) if is_working(&state) => return Ok(Some(connection)),
            Ok(_) => {}
            // The thread closed since it was listed.
            Err(error) if error.is::<Refused>() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn is_working(state: &Value) -> bool {
    let asks = |list: &str| state[list].as_array().is_some_and(|list| !list.is_empty());
    state["activity"]["busy"] == true
        || state["isStreaming"] == true
        || state["isCompacting"] == true
        || asks("pendingQuestions")
        || asks("pendingDialogs")
}

/// Each data folder of this app has a host of its own.
fn own_socket() -> Result<PathBuf> {
    let owner = format!("i:omo-client-gpui:{}", threads::data_folder()?.display());
    let key = hex::encode(Sha256::digest(owner));
    Ok(agent_dir()?
        .join("rpc/shards")
        .join(format!("i-{}.sock", &key[..16])))
}

/// Starts the host unless it is running. After an update of omo, this also moves
/// idle threads to a host of the new version.
fn start_host(dir: &Path, socket: &Path, program: &Path) -> Result<()> {
    let _installed = INSTALL.lock().unwrap();
    let program = engine::installed(program);
    let mut command = bundle::command(&program);
    command
        .envs(bundle::environment().iter().cloned())
        .args(["host", "ensure", "--socket"])
        .arg(socket)
        .current_dir(dir);
    let output = bundle::output_within(command, Vec::new(), START_TIMEOUT)
        .with_context(|| format!("could not start {}. Is omo installed?", program.display()))?;
    if output.status.success() {
        return Ok(());
    }
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let reason = answer["detail"].as_str().or(answer["reason"].as_str());
    let stderr = String::from_utf8_lossy(&output.stderr);
    bail!(
        "the engine did not start: {}",
        reason.unwrap_or(stderr.trim())
    )
}

/// Proves both sides and returns the connection, still without a session, and what
/// the host says about itself.
fn authenticate(dir: &Path, stream: Socket) -> Result<(Connection, Value)> {
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);

    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).context("no random numbers available")?;
    let nonce = hex::encode(nonce);
    // A client that only observes doesn't keep an idle engine running.
    let info =
        json!({"type": "get_protocol_info", "observe": true, "auth": {"client_nonce": nonce}});
    let info = call(&mut reader, &mut writer, info)?;
    let proof = prove(dir, &info["auth"], &nonce)?;
    call(
        &mut reader,
        &mut writer,
        json!({"type": "authenticate", "client_proof": proof}),
    )?;
    let connection = Connection {
        reader,
        writer,
        session: String::new(),
        own: false,
        recovered: None,
    };
    Ok((connection, info))
}

/// Connects to an omo in a terminal, which runs one thread. It proves nothing, but its
/// socket and the secret are private.
fn enter_terminal(socket: &Path) -> Result<Connection> {
    let mut secret = socket.as_os_str().to_owned();
    secret.push(".secret");
    let secret = fs::read(secret).context("the terminal's secret is missing")?;
    let mut writer = Socket::connect(socket)?;
    writer.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    writer.write_all(&secret)?;
    Ok(Connection {
        reader: BufReader::new(writer.try_clone()?),
        writer,
        session: String::new(),
        own: false,
        recovered: None,
    })
}

/// Connects to the terminal that has the thread open. None if there is none.
fn terminal_with(dir: &Path, id: &str) -> Option<Connection> {
    live::sockets_in(&dir.join(TERMINALS)).find_map(|socket| {
        // Terminals that crashed leave sockets behind.
        let mut connection = enter_terminal(&socket).ok()?;
        let (reader, writer) = (&mut connection.reader, &mut connection.writer);
        let listed = call(reader, writer, json!({"type": "list_sessions"})).ok()?;
        let threads = listed["sessions"].as_array()?;
        // It has no handles of its own.
        connection.session = id.into();
        let has_it = threads.iter().any(|thread| thread["sessionId"] == id);
        has_it.then_some(connection)
    })
}

/// Connects as the app of a person, and returns the id of the host's instance too.
fn greet(dir: &Path, stream: Socket) -> Result<(Connection, Value)> {
    let (mut connection, mut info) = authenticate(dir, stream)?;
    let capabilities = info["capabilities"].as_array();
    let fenced = capabilities.is_some_and(|all| all.iter().any(|c| c == "expected_host_instance"));
    ensure!(fenced, "the running engine is too old to share a thread");
    // Only the client of a person may pause a thread, and only a person's message
    // resumes one. The engine holds back messages from any other client.
    let capabilities = [
        "question",
        "extension_events",
        "interactive_user",
        "grant_select",
        "secret_input_v1",
    ];
    let client = json!({"type": "set_client_info", "capabilities": capabilities});
    call(&mut connection.reader, &mut connection.writer, client)?;
    Ok((connection, info["instanceId"].take()))
}

fn open_session(mut connection: Connection, mut open: Value) -> Result<Connection> {
    open["type"] = json!("open_session");
    // Without this, the thread would end when this app disconnects.
    open["retain_on_disconnect"] = json!(true);
    let recovered = &mut connection.recovered;
    let opened = call_and_see(
        &mut connection.reader,
        &mut connection.writer,
        open,
        |event| {
            if event["type"] == "session_recovered" {
                *recovered = Some(event);
            }
        },
    )?;
    let session = opened["sessionId"]
        .as_str()
        .context("the engine named no session")?;
    connection.session = session.into();
    connection.writer.set_read_timeout(None)?;
    Ok(connection)
}

/// Checks that the engine knows the launch key, then proves that we do.
fn prove(dir: &Path, auth: &Value, client_nonce: &str) -> Result<String> {
    let field = |name: &str| {
        auth[name]
            .as_str()
            .with_context(|| format!("no {name} in reply"))
    };
    let (launch, server_nonce) = (field("launch_id")?, field("server_nonce")?);
    let key = launch_key(dir, launch)?;
    mac(
        &key,
        ["senpi-rpc-server", launch, client_nonce, server_nonce],
    )
    .verify_slice(&hex::decode(field("server_proof")?)?)
    .context("the engine could not prove its identity")?;
    let proof = mac(
        &key,
        ["senpi-rpc-client", launch, server_nonce, client_nonce],
    );
    Ok(hex::encode(proof.finalize().into_bytes()))
}

fn mac(key: &[u8], parts: [&str; 4]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(parts.join("\n").as_bytes());
    mac
}

fn launch_key(dir: &Path, launch: &str) -> Result<Vec<u8>> {
    let plain = launch.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    ensure!(plain && !launch.is_empty(), "invalid launch id");
    let path = dir.join("rpc/keys").join(launch);
    let meta = fs::symlink_metadata(&path).context("the engine's key is missing")?;
    ensure!(
        meta.is_file() && is_private(&meta),
        "the engine's key file is not private"
    );
    let record: Value = serde_json::from_slice(&fs::read(&path)?)?;
    Ok(hex::decode(
        record["key"]
            .as_str()
            .context("the engine's key file has no key")?,
    )?)
}

#[cfg(unix)]
fn is_private(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    meta.mode() & 0o077 == 0
}

/// Files have no mode on Windows. There, the user's folder keeps other users out.
#[cfg(windows)]
fn is_private(_: &fs::Metadata) -> bool {
    true
}

pub fn agent_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("OMO_CODING_AGENT_DIR") {
        return Ok(dir.into());
    }
    let home = std::env::home_dir().context("no home folder")?;
    Ok(home.join(".omo/agent"))
}

/// Sends one command and waits for its answer, skipping events.
fn call(reader: &mut BufReader<Socket>, writer: &mut Socket, command: Value) -> Result<Value> {
    call_and_see(reader, writer, command, |_| ())
}

/// Like [`call`], but `see` gets the events that come before the answer.
fn call_and_see(
    reader: &mut BufReader<Socket>,
    writer: &mut Socket,
    mut command: Value,
    mut see: impl FnMut(Value),
) -> Result<Value> {
    let id = format!("handshake-{}", command["type"].as_str().unwrap_or_default());
    command["id"] = json!(id);
    writer.write_all(format!("{command}\n").as_bytes())?;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            bail!("the running engine closed the connection");
        }
        let mut record: Value = serde_json::from_slice(&line)?;
        if record["type"] == "response" && record["id"] == id.as_str() {
            if record["success"] != true {
                let text = |key: &str| record[key].as_str().map(str::to_string);
                return Err(Refused {
                    code: text("errorCode").unwrap_or_default(),
                    message: text("error").unwrap_or("the engine refused".into()),
                }
                .into());
            }
            return Ok(record["data"].take());
        }
        see(record);
    }
}

#[cfg(all(test, unix))]
mod fake;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_an_update_changed() {
        let output = "omo is updated via bun: bun add\nomo 5.1.1 -> 5.1.2 (engine: senpi 7)\n";
        let change = updated(output);
        assert_eq!(change.as_deref(), Some("Updated omo from 5.1.1 to 5.1.2"));
        let change = updated("omo updated 5.1.1 -> 5.1.2\n");
        assert_eq!(change.as_deref(), Some("Updated omo from 5.1.1 to 5.1.2"));
        assert_eq!(updated("omo 5.1.2 is the newest stable release"), None);
    }

    #[test]
    fn tells_packages_from_other_installs() {
        let package = "omo 5.1.2 is up to date (omo-ai@latest is 5.1.2)\n";
        assert_eq!(newest_package(package), Some("5.1.2"));
        assert_eq!(
            newest_package("omo 5.1.2 is the newest stable release"),
            None
        );
    }

    #[test]
    fn compares_versions_by_number() {
        let release = "version: '0.0.100'\nfiles:\n";
        assert_eq!(newer(release, "0.0.87\n").unwrap(), Some("0.0.100".into()));
        assert_eq!(newer(release, "0.0.100").unwrap(), None);
        assert_eq!(newer(release, "0.1.0").unwrap(), None);
        assert!(newer("<html>", "0.0.87").is_err());
    }

    #[test]
    fn keeps_a_host_with_background_work_or_questions() {
        let idle = json!({"activity": {"busy": false}, "pendingQuestions": []});
        assert!(!is_working(&idle));
        assert!(is_working(&json!({"activity": {"busy": true}})));
        assert!(is_working(&json!({"pendingQuestions": [{"id": "q"}]})));
    }
}

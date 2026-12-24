//! Finds the engine that already has a thread open and connects to it.

use std::{
    fs,
    io::{BufRead as _, BufReader, Write as _},
    os::unix::{fs::MetadataExt as _, net::UnixStream},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use hmac::{Hmac, KeyInit as _, Mac as _};
use serde_json::{Value, json};
use sha2::Sha256;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Connection {
    pub reader: BufReader<UnixStream>,
    pub writer: UnixStream,
    pub session: String,
}

/// Returns None when no running engine has the thread open.
pub fn attach(file: &Path, id: &str) -> Result<Option<Connection>> {
    let holders = file.with_file_name("session-holders").join(id);
    let Ok(holders) = fs::read_dir(holders) else {
        return Ok(None);
    };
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
        let Ok(stream) = UnixStream::connect(socket) else {
            continue;
        };
        return join(stream, file).map(Some);
    }
    Ok(None)
}

fn join(stream: UnixStream, file: &Path) -> Result<Connection> {
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);

    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).context("no random numbers available")?;
    let nonce = hex::encode(nonce);
    let info = json!({"type": "get_protocol_info", "auth": {"client_nonce": nonce}});
    let info = call(&mut reader, &mut writer, info)?;
    let capabilities = info["capabilities"].as_array();
    let fenced = capabilities.is_some_and(|all| all.iter().any(|c| c == "expected_host_instance"));
    ensure!(fenced, "the running engine is too old to share a thread");

    let proof = prove(&info["auth"], &nonce)?;
    call(
        &mut reader,
        &mut writer,
        json!({"type": "authenticate", "client_proof": proof}),
    )?;

    // With the instance named, this only joins: it never opens a second copy.
    let open = json!({
        "type": "open_session",
        "sessionPath": file,
        "expectedHostInstance": info["instanceId"],
        "retain_on_disconnect": true,
    });
    let opened = call(&mut reader, &mut writer, open)?;
    let session = opened["sessionId"]
        .as_str()
        .context("the engine named no session")?
        .into();
    writer.set_read_timeout(None)?;
    Ok(Connection {
        reader,
        writer,
        session,
    })
}

/// Checks that the engine knows the launch key, then proves that we do.
fn prove(auth: &Value, client_nonce: &str) -> Result<String> {
    let field = |name: &str| {
        auth[name]
            .as_str()
            .with_context(|| format!("no {name} in reply"))
    };
    let (launch, server_nonce) = (field("launch_id")?, field("server_nonce")?);
    let key = launch_key(launch)?;
    let mac = |parts: [&str; 4]| {
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("HMAC takes any key length");
        mac.update(parts.join("\n").as_bytes());
        mac
    };
    mac(["senpi-rpc-server", launch, client_nonce, server_nonce])
        .verify_slice(&hex::decode(field("server_proof")?)?)
        .context("the engine could not prove its identity")?;
    let proof = mac(["senpi-rpc-client", launch, server_nonce, client_nonce]).finalize();
    Ok(hex::encode(proof.into_bytes()))
}

fn launch_key(launch: &str) -> Result<Vec<u8>> {
    let plain = launch.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    ensure!(plain && !launch.is_empty(), "invalid launch id");
    let path = agent_dir()?.join("rpc/keys").join(launch);
    let meta = fs::symlink_metadata(&path).context("the engine's key is missing")?;
    ensure!(
        meta.is_file() && meta.mode() & 0o077 == 0,
        "the engine's key file is not private"
    );
    let record: Value = serde_json::from_slice(&fs::read(&path)?)?;
    Ok(hex::decode(
        record["key"]
            .as_str()
            .context("the engine's key file has no key")?,
    )?)
}

fn agent_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("OMO_CODING_AGENT_DIR") {
        return Ok(dir.into());
    }
    let home = std::env::home_dir().context("no home folder")?;
    Ok(home.join(".omo/agent"))
}

/// Sends one command and waits for its answer, skipping events.
fn call(
    reader: &mut BufReader<UnixStream>,
    writer: &mut UnixStream,
    mut command: Value,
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
                bail!(
                    "{}",
                    record["error"]
                        .as_str()
                        .unwrap_or("the running engine refused")
                );
            }
            return Ok(record["data"].take());
        }
    }
}

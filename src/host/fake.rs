//! An engine host that runs in the test and speaks the real protocol over a socket.

use std::{
    os::unix::{
        fs::PermissionsExt as _,
        net::{UnixListener, UnixStream},
    },
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use super::*;
use crate::engine::{Engine, EngineEvent};

const KEY: [u8; 32] = [7; 32];
const WAIT: Duration = Duration::from_secs(10);

/// What a host sends for a command after the handshake. Nothing closes the connection.
type Script = dyn Fn(&Value) -> Vec<Value> + Send + Sync;

/// A folder with the engine's files, and the commands that its hosts got.
struct Fake {
    dir: PathBuf,
    seen: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Fake {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("vk-{}-{count}", std::process::id()));
        fs::create_dir_all(dir.join("rpc/keys")).unwrap();
        fs::create_dir_all(dir.join("session-holders/id")).unwrap();
        let key = dir.join("rpc/keys/abc");
        fs::write(&key, json!({"key": hex::encode(KEY)}).to_string()).unwrap();
        fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
        let seen = Arc::default();
        Self { dir, seen }
    }

    /// Starts a host. One with another key can't prove who it is.
    fn host(&self, name: &'static str, key: [u8; 32], script: Arc<Script>) -> PathBuf {
        let socket = self.dir.join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        let seen = self.seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (seen, script) = (seen.clone(), script.clone());
                thread::spawn(move || serve(stream.unwrap(), name, &key, &seen, &*script));
            }
        });
        socket
    }

    /// Notes that a host has the thread open.
    fn hold(&self, socket: &Path) {
        let name = socket.file_name().unwrap();
        let record = json!({"host_socket": socket}).to_string();
        fs::write(self.dir.join("session-holders/id").join(name), record).unwrap();
    }

    fn open(&self) -> Result<Connection> {
        let config = EngineConfig {
            program: self.dir.join("no-such-program"),
            cwd: self.dir.clone(),
            source: Source::Session {
                file: self.dir.join("thread.jsonl"),
                id: "id".into(),
            },
            permission: Some("ask"),
        };
        open_in(&self.dir, &self.dir.join("own"), &config)
    }

    /// The commands of a kind, and the hosts that got them.
    fn seen(&self, kind: &str) -> Vec<(String, Value)> {
        let seen = self.seen.lock().unwrap();
        let seen = seen.iter().filter(|(_, command)| command["type"] == kind);
        seen.cloned().collect()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}

fn serve(
    mut stream: UnixStream,
    name: &str,
    key: &[u8],
    seen: &Mutex<Vec<(String, Value)>>,
    script: &Script,
) {
    let proof = |key: &[u8], parts: [&str; 4]| hex::encode(mac(key, parts).finalize().into_bytes());
    let mut nonce = String::new();
    let mut proven = false;
    for line in BufReader::new(stream.try_clone().unwrap()).lines() {
        let Ok(line) = line else { return };
        let command: Value = serde_json::from_str(&line).unwrap();
        seen.lock().unwrap().push((name.into(), command.clone()));
        let answers = match command["type"].as_str().unwrap() {
            "get_protocol_info" => {
                nonce = command["auth"]["client_nonce"].as_str().unwrap().into();
                let parts = ["senpi-rpc-server", "abc", &*nonce, "server"];
                vec![ok(
                    json!({"capabilities": ["expected_host_instance"], "instanceId": name,
                    "auth": {"launch_id": "abc", "server_nonce": "server",
                        "server_proof": proof(key, parts)}}),
                )]
            }
            "authenticate" => {
                let parts = ["senpi-rpc-client", "abc", "server", &*nonce];
                proven = command["client_proof"] == proof(key, parts);
                vec![ok(json!({}))]
            }
            _ if !proven => return,
            "set_client_info" => vec![ok(json!({}))],
            _ => script(&command),
        };
        if answers.is_empty() {
            return;
        }
        for mut answer in answers {
            if answer["type"] == "response" {
                answer["id"] = command["id"].clone();
            }
            // The app may have left already.
            if stream.write_all(format!("{answer}\n").as_bytes()).is_err() {
                return;
            }
        }
    }
}

fn ok(data: Value) -> Value {
    json!({"type": "response", "success": true, "data": data})
}

fn refused(code: &str) -> Value {
    json!({"type": "response", "success": false, "errorCode": code, "error": code})
}

/// A host that opens every thread.
fn opens() -> Arc<Script> {
    Arc::new(|_| vec![ok(json!({"sessionId": "s"}))])
}

#[test]
fn joins_the_engine_that_has_the_thread() {
    let fake = Fake::new();
    fake.hold(&fake.host("omo", KEY, opens()));
    let connection = fake.open().unwrap();
    assert_eq!((&*connection.session, connection.own), ("s", false));
    let opened = fake.seen("open_session");
    assert_eq!(opened.len(), 1);
    let (_, open) = &opened[0];
    // Without the instance, a host that restarted would open a second copy.
    assert_eq!(open["expectedHostInstance"], "omo");
    assert_eq!(open["retain_on_disconnect"], true);
    // Without this role, the engine refuses to pause and holds back messages.
    let (_, client) = &fake.seen("set_client_info")[0];
    let mut capabilities = client["capabilities"].as_array().unwrap().iter();
    assert!(capabilities.any(|capability| capability == "interactive_user"));
}

#[test]
fn an_impostor_gets_no_proof_and_does_not_hide_the_real_engine() {
    let fake = Fake::new();
    fake.hold(&fake.host("impostor", [8; 32], opens()));
    let Err(error) = fake.open() else {
        panic!("joined an engine without the key");
    };
    assert!(format!("{error:#}").contains("prove its identity"));
    assert!(fake.seen("authenticate").is_empty());

    fake.hold(&fake.host("omo", KEY, opens()));
    assert_eq!(fake.open().unwrap().session, "s");
    let opened = fake.seen("open_session");
    assert_eq!((opened.len(), &*opened[0].0), (1, "omo"));
}

#[test]
fn opens_a_released_thread_in_its_own_engine() {
    let fake = Fake::new();
    let released = Arc::new(|_: &Value| vec![refused("session_not_held")]);
    fake.hold(&fake.host("omo", KEY, released));
    // It works on another thread, so it stays and no program is started.
    let own = Arc::new(|command: &Value| {
        vec![ok(match command["type"].as_str() {
            Some("list_sessions") => json!({"sessions": [{"sessionId": "other"}]}),
            Some("get_state") => json!({"isStreaming": true}),
            _ => json!({"sessionId": "s"}),
        })]
    });
    fake.host("own", KEY, own);
    let connection = fake.open().unwrap();
    assert!(connection.own);
    let opened = fake.seen("open_session");
    let hosts: Vec<_> = opened.iter().map(|(host, _)| &**host).collect();
    assert_eq!(hosts, ["omo", "own"]);
    assert_eq!(opened[1].1["permissionPreset"], "ask");
}

#[test]
fn a_refusal_to_join_does_not_open_a_second_copy() {
    let fake = Fake::new();
    fake.hold(&fake.host("omo", KEY, Arc::new(|_| vec![refused("busy")])));
    fake.host("own", KEY, opens());
    assert!(fake.open().is_err());
    assert_eq!(fake.seen("open_session").len(), 1);
}

#[test]
fn an_engine_passes_on_its_thread_and_reports_the_end() {
    let fake = Fake::new();
    let script = Arc::new(|command: &Value| match command["type"].as_str() {
        Some("open_session") => vec![
            json!({"type": "session_recovered", "sessionId": "s"}),
            json!({"type": "settings_source_selected", "sessionId": "s"}),
            ok(json!({"sessionId": "s"})),
        ],
        Some("prompt") => vec![
            json!({"type": "agent_start", "sessionId": "other"}),
            json!({"type": "agent_start", "sessionId": "s"}),
            ok(json!({})),
        ],
        _ => Vec::new(),
    });
    fake.hold(&fake.host("omo", KEY, script));
    let (mut engine, events) = Engine::over(fake.open().unwrap());
    let (sender, received) = std::sync::mpsc::channel();
    thread::spawn(move || {
        while let Ok(event) = events.recv_blocking() {
            sender.send(event).unwrap();
        }
    });
    let next = || match received.recv_timeout(WAIT).unwrap() {
        EngineEvent::Record(record) => record,
        EngineEvent::Disconnected(reason) => json!({"disconnected": reason}),
    };
    // This came before the thread was open.
    assert_eq!(next()["type"], "session_recovered");
    let id = engine.send(json!({"type": "prompt", "message": "hi"}));
    let started = next();
    assert_eq!(
        (&started["type"], &started["sessionId"]),
        (&json!("agent_start"), &json!("s"))
    );
    assert_eq!(next()["id"], *id);
    assert_eq!(fake.seen("prompt")[0].1["sessionId"], "s");
    engine.send(json!({"type": "abort"}));
    assert!(next()["disconnected"].is_string());
}

#[test]
fn a_change_leaves_a_thread_as_open_as_it_was() {
    let config = |fake: &Fake| {
        let file = fake.dir.join("thread.jsonl");
        fs::write(&file, "").unwrap();
        EngineConfig {
            program: fake.dir.join("no-such-program"),
            cwd: fake.dir.clone(),
            source: Source::Session {
                file,
                id: "id".into(),
            },
            permission: None,
        }
    };
    let rename = json!({"type": "set_session_name", "name": "New"});
    let working = |refuses: bool| -> Arc<Script> {
        Arc::new(move |command: &Value| {
            vec![match command["type"].as_str() {
                Some("list_sessions") => ok(json!({"sessions": [{"sessionId": "other"}]})),
                Some("get_state") => ok(json!({"isStreaming": true})),
                Some("set_session_name") if refuses => refused("no"),
                _ => ok(json!({"sessionId": "s"})),
            }]
        })
    };
    for refuses in [false, true] {
        let fake = Fake::new();
        fake.host("own", KEY, working(refuses));
        let config = config(&fake);
        let changed = change_in(&fake.dir, &fake.dir.join("own"), &config, rename.clone());
        assert_eq!(changed.is_err(), refuses);
        let (_, renamed) = &fake.seen("set_session_name")[0];
        assert_eq!(
            (&renamed["sessionId"], &renamed["name"]),
            (&json!("s"), &json!("New"))
        );
        assert_eq!(fake.seen("unload_session").len(), 1);
    }

    let fake = Fake::new();
    fake.hold(&fake.host("omo", KEY, opens()));
    let config = config(&fake);
    change_in(&fake.dir, &fake.dir.join("own"), &config, rename).unwrap();
    assert_eq!(fake.seen("set_session_name").len(), 1);
    assert!(fake.seen("unload_session").is_empty());
}

#[test]
fn changes_a_thread_in_the_terminal_that_has_it_open() {
    use std::io::Read as _;

    let fake = Fake::new();
    let folder = fake.dir.join(TERMINALS);
    fs::create_dir_all(&folder).unwrap();
    let secret = [9; 32];
    let seen = fake.seen.clone();
    let listener = UnixListener::bind(folder.join("t.sock")).unwrap();
    fs::write(folder.join("t.sock.secret"), secret).unwrap();
    // What a terminal that crashed leaves.
    drop(UnixListener::bind(folder.join("old.sock")).unwrap());
    thread::spawn(move || {
        let mut stream = listener.accept().unwrap().0;
        let mut got = [0; 32];
        stream.read_exact(&mut got).unwrap();
        assert_eq!(got, secret);
        for line in BufReader::new(stream.try_clone().unwrap()).lines() {
            let command: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let mut answer = ok(json!({"sessions": [{"sessionId": "id"}]}));
            answer["id"] = command["id"].clone();
            seen.lock().unwrap().push(("terminal".into(), command));
            stream.write_all(format!("{answer}\n").as_bytes()).unwrap();
        }
    });
    let file = fake.dir.join("thread.jsonl");
    fs::write(&file, "").unwrap();
    let config = EngineConfig {
        program: fake.dir.join("no-such-program"),
        cwd: fake.dir.clone(),
        source: Source::Session {
            file,
            id: "id".into(),
        },
        permission: None,
    };
    let rename = json!({"type": "set_session_name", "name": "New"});
    change_in(&fake.dir, &fake.dir.join("own"), &config, rename).unwrap();
    assert_eq!(fake.seen("set_session_name")[0].1["sessionId"], "id");
    assert!(fake.seen("unload_session").is_empty());
}

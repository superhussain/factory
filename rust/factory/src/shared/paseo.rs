//! The Paseo server and session this process runs under.

use std::fs;
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::{Error, HandshakeError, Message};

use super::consts::PASEO_ID;
use super::exit::{fail, Res};
use super::proc::{paseo_bin, paseo_capture, paseo_run};
use super::py::{strip, universal_newlines};

/// PASEO_HOME when set, else ~/.paseo; None without a home folder.
pub fn paseo_home() -> Option<PathBuf> {
    match std::env::var_os("PASEO_HOME").filter(|v| !v.is_empty()) {
        Some(home) => Some(PathBuf::from(home)),
        None => Some(std::env::home_dir()?.join(".paseo")),
    }
}

/// This host's Paseo server id, else None.
pub fn paseo_server() -> Option<String> {
    let text = String::from_utf8(fs::read(paseo_home()?.join("server-id")).ok()?).ok()?;
    let server = strip(&universal_newlines(text)).to_string();
    PASEO_ID.is_full(&server).then_some(server)
}

/// {"server", "agent"} of the Paseo session running this process, else None.
pub fn paseo_session() -> Option<Value> {
    let agent = std::env::var("PASEO_AGENT_ID").unwrap_or_default();
    let agent = strip(&agent);
    let server = paseo_server()?;
    (PASEO_ID.is_full(agent) && !agent.starts_with('-'))
        .then(|| json!({"server": server, "agent": agent}))
}

/// False once this host's Paseo has rejected `--background`, as one older than the flag does.
static BACKGROUND: AtomicBool = AtomicBool::new(true);

/// This host's `paseo ls -g --background --json` list, with any further arguments, under
/// PASEO_HOME when set; None when paseo is missing, fails, or prints no JSON. `--background` keeps
/// agents in background workspaces, which the plain list leaves out. A Paseo that rejects the
/// flag is asked once more without it, and the flag stays off until the daemon restarts.
pub fn paseo_ls(extra: &[&str]) -> Option<Value> {
    paseo_ls_with(&paseo_bin()?, extra)
}

fn paseo_ls_with(exe: &str, extra: &[&str]) -> Option<Value> {
    let home = std::env::var("PASEO_HOME").unwrap_or_default();
    let run = |background: bool| {
        let mut argv = vec![exe, "ls", "-g"];
        if background {
            argv.push("--background");
        }
        argv.push("--json");
        argv.extend(extra);
        if !home.is_empty() {
            argv.extend(["--home", home.as_str()]);
        }
        paseo_capture(&argv, Duration::from_secs(20)).ok()
    };
    let mut r = run(BACKGROUND.load(Ordering::Relaxed))?;
    if r.code != 0
        && BACKGROUND.load(Ordering::Relaxed)
        && r.stderr.contains("unknown option '--background'")
    {
        BACKGROUND.store(false, Ordering::Relaxed);
        r = run(false)?;
    }
    serde_json::from_str(&r.stdout).ok().filter(|_| r.code == 0)
}

/// The running Paseo daemon's `host:port`; Err says why it is unknown.
fn daemon_listen() -> Result<String, String> {
    let (code, out) = paseo_run(&["status", "--json"]);
    let status = serde_json::from_str::<Value>(&out)
        .ok()
        .filter(|_| code == 0)
        .ok_or("paseo status failed")?;
    let listen = status["listen"]
        .as_str()
        .ok_or("the Paseo daemon is not running")?;
    Ok(listen.to_string())
}

const LATE: &str = "the Paseo daemon did not answer in time";
const CLOSED: &str = "the Paseo daemon closed the connection";

/// The hello that opens a Paseo session, on the daemon or on a routed host.
fn hello(client_id: &str) -> Value {
    json!({"type": "hello", "clientId": client_id, "clientType": "cli", "protocolVersion": 1})
}

/// One client connection to the Paseo daemon, with one deadline for all its reads and writes.
struct Daemon {
    ws: tungstenite::WebSocket<TcpStream>,
    tcp: TcpStream,
    deadline: Instant,
}

/// The time until deadline, and give it to tcp's reads and writes.
fn time_left(tcp: &TcpStream, deadline: Instant, lost: &str) -> Result<Duration, String> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(LATE.into());
    }
    tcp.set_read_timeout(Some(left))
        .and_then(|_| tcp.set_write_timeout(Some(left)))
        .map_err(|_| lost)?;
    Ok(left)
}

impl Daemon {
    /// Connect to listen and send hello. client names this caller.
    fn connect(listen: &str, client: &str, limit: Duration) -> Result<Self, String> {
        const CONNECT: &str = "cannot connect to the Paseo daemon";
        let deadline = Instant::now() + limit;
        let listen = listen
            .replacen("0.0.0.0:", "127.0.0.1:", 1)
            .replacen("[::]:", "[::1]:", 1);
        let addrs = listen
            .to_socket_addrs()
            .map_err(|_| "the Paseo daemon has no TCP address")?;
        let mut stream = None;
        for addr in addrs {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(LATE.into());
            }
            if let Ok(s) = TcpStream::connect_timeout(&addr, left) {
                stream = Some(s);
                break;
            }
        }
        let stream = stream.ok_or(CONNECT)?;
        let tcp = stream.try_clone().map_err(|_| CONNECT)?;
        time_left(&tcp, deadline, CONNECT)?;
        let (ws, _) =
            tungstenite::client(format!("ws://{listen}/ws"), stream).map_err(|e| match e {
                HandshakeError::Interrupted(_) => LATE,
                HandshakeError::Failure(_) => CONNECT,
            })?;
        let mut daemon = Daemon { ws, tcp, deadline };
        daemon.send(&hello(&format!("{client}-{}", std::process::id())))?;
        Ok(daemon)
    }

    fn send(&mut self, frame: &Value) -> Result<(), String> {
        self.ws
            .send(Message::text(frame.to_string()))
            .map_err(|_| CLOSED.into())
    }

    /// The `message` of the next text frame. Skips binary frames.
    fn message(&mut self) -> Result<Value, String> {
        loop {
            time_left(&self.tcp, self.deadline, CLOSED)?;
            match self.ws.read() {
                Ok(Message::Text(text)) => {
                    let frame = serde_json::from_str::<Value>(&text).unwrap_or_default();
                    return Ok(frame["message"].clone());
                }
                Ok(_) => continue,
                Err(Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    return Err(LATE.into())
                }
                Err(_) => return Err(CLOSED.into()),
            }
        }
    }
}

/// This host's record of workspace wks, from the running Paseo daemon; Err says why it is unknown.
pub fn paseo_workspace(wks: &str) -> Result<Value, String> {
    ask_workspace(&daemon_listen()?, wks, Duration::from_secs(10))
}

/// One fetch_workspace_request over the WebSocket that Paseo's own CLI uses. Paseo leaves `labels`
/// out when there are none, so a daemon that does not report labels at all is an Err.
fn ask_workspace(listen: &str, wks: &str, limit: Duration) -> Result<Value, String> {
    let mut daemon = Daemon::connect(listen, "factory-archive", limit)?;
    let mut asked = false;
    loop {
        let message = daemon.message()?;
        let payload = &message["payload"];
        if !asked {
            if message["type"] == "status" && payload["status"] == "server_info" {
                if payload["features"]["workspaceLabels"] != true {
                    return Err("this Paseo does not report workspace labels".into());
                }
                let ask = json!({"type": "session", "message": {"type": "fetch_workspace_request", "requestId": "labels", "workspaceId": wks}});
                daemon.send(&ask)?;
                asked = true;
            }
        } else if payload["requestId"] == "labels" {
            return match message["type"].as_str() {
                Some("fetch_workspace_response")
                    if payload["error"].is_null() && payload["workspace"].is_object() =>
                {
                    Ok(payload["workspace"].clone())
                }
                Some("fetch_workspace_response") if payload["error"].is_null() => {
                    Err("Paseo has no such workspace".into())
                }
                _ => Err("Paseo could not read the workspace".into()),
            };
        }
    }
}

/// server when it names another host than here, else None.
pub fn routed<'a>(server: Option<&'a str>, here: Option<&str>) -> Option<&'a str> {
    server.filter(|server| Some(*server) != here)
}

/// Rows in the `paseo ls` shape that can hold agent: this host's list, or the agent alone read on
/// connected host server. None when the read may work later; Err when it cannot.
pub fn agent_rows(server: Option<&str>, agent: &str) -> Res<Option<Value>> {
    let Some(server) = routed(server, paseo_server().as_deref()) else {
        return Ok(paseo_ls(&[]));
    };
    match daemon_listen() {
        Ok(listen) => ask_agent(&listen, server, agent, Duration::from_secs(20)),
        Err(_) => Ok(None),
    }
}

/// agent on connected host server, through the daemon at listen.
fn ask_agent(listen: &str, server: &str, agent: &str, limit: Duration) -> Res<Option<Value>> {
    // The outer Err is a read that may work later, the inner one a refusal.
    let read = || -> Result<Result<Value, String>, String> {
        let client = format!("factory-agent-{}", std::process::id());
        let mut daemon = Daemon::connect(listen, "factory-agent", limit)?;
        let session = |message: Value| json!({"type": "session", "message": message});
        let mut route = Value::Null;
        let framed = |route: &Value, inner: &Value| {
            session(
                json!({"type": "hosts.route.frame.request", "routeId": route, "binary": false, "data": inner.to_string()}),
            )
        };
        loop {
            let message = daemon.message()?;
            let payload = &message["payload"];
            match message["type"].as_str() {
                Some("status") if payload["status"] == "server_info" => {
                    if payload["features"]["connectedHosts"] != true {
                        return Ok(Err(
                            "Paseo on this host is too old to reach another host. Update Paseo."
                                .into(),
                        ));
                    }
                    daemon.send(&session(json!({"type": "hosts.route.open.request", "requestId": "route", "serverId": server, "scopeId": client})))?;
                }
                Some("rpc_error") if payload["requestId"] == "route" => {
                    return match payload["code"].as_str() {
                        Some("host_unknown") => Ok(Err(format!("Paseo on this host has no connected host {server}. paseo host ls lists them."))),
                        Some("host_disabled") => Ok(Err(format!("Paseo host {server} is disabled. Find its ID in paseo host ls, then run paseo host enable <ID>."))),
                        _ => Err(CLOSED.into()),
                    };
                }
                Some("hosts.route.open.response") if payload["requestId"] == "route" => {
                    route = payload["routeId"].clone();
                    // Without these, Paseo answers as if it had no agent whose provider it does not
                    // name itself, or whose workspace has no project.
                    let mut hello = hello(&client);
                    hello["capabilities"] =
                        json!({"all_providers": true, "projectless_workspaces": true});
                    daemon.send(&framed(&route, &hello))?;
                }
                Some("hosts.route.closed") if payload["subscriptionId"] == route => {
                    return Err(CLOSED.into());
                }
                Some("hosts.route.frame") if payload["subscriptionId"] == route => {
                    let data = payload["data"].as_str().unwrap_or_default();
                    let inner = serde_json::from_str::<Value>(data).unwrap_or_default();
                    let message = &inner["message"];
                    let payload = &message["payload"];
                    if message["type"] == "status" && payload["status"] == "server_info" {
                        let fetch = session(
                            json!({"type": "fetch_agent_request", "requestId": "agent", "agentId": agent}),
                        );
                        daemon.send(&framed(&route, &fetch))?;
                    } else if payload["requestId"] == "agent" {
                        if message["type"] != "fetch_agent_response" || !payload["error"].is_null()
                        {
                            return Err(CLOSED.into());
                        }
                        let close = json!({"type": "hosts.route.close.request", "routeId": route});
                        let _ = daemon.send(&session(close));
                        let mut row = payload.get("agent").ok_or(CLOSED)?.clone();
                        // `paseo ls` leaves out archived agents too.
                        if row.is_null() || !row["archivedAt"].is_null() {
                            return Ok(Ok(json!([])));
                        }
                        // The status is printed on the `status:` line.
                        if !row["status"].as_str().is_some_and(|s| PASEO_ID.is_full(s)) {
                            return Err(CLOSED.into());
                        }
                        // Paseo also takes an id prefix or a title, and answers with the full id.
                        row["id"] = agent.into();
                        return Ok(Ok(json!([row])));
                    }
                }
                _ => {}
            }
        }
    };
    match read() {
        Ok(Ok(rows)) => Ok(Some(rows)),
        Ok(Err(why)) => Err(fail(why, 5)),
        Err(_) => Ok(None),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn ask_workspace_times_out() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = silent.local_addr().unwrap().to_string();
        assert_eq!(
            ask_workspace(&listen, "wks_0a1b", Duration::from_millis(200)),
            Err("the Paseo daemon did not answer in time".into())
        );
    }

    /// A Paseo without `--background` rejects it as Paseo does an unknown option; the list is
    /// read again without it, and later reads leave it off.
    #[test]
    fn a_paseo_without_background_is_asked_without_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::shared::fs::temp_dir("paseo-no-background");
        let (fake, log) = (dir.join("paseo"), dir.join("calls"));
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$*\" in *--background*) echo \"error: unknown option '--background'\" >&2; exit 1;; esac\necho '[{{\"id\":\"a1\"}}]'\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let fake = fake.to_string_lossy().into_owned();
        assert_eq!(paseo_ls_with(&fake, &[]), Some(json!([{"id": "a1"}])));
        assert_eq!(paseo_ls_with(&fake, &[]), Some(json!([{"id": "a1"}])));
        let calls = std::fs::read_to_string(&log).unwrap();
        let calls: Vec<&str> = calls
            .lines()
            .map(|l| l.split(" --home").next().unwrap())
            .collect();
        assert_eq!(
            calls,
            ["ls -g --background --json", "ls -g --json", "ls -g --json"]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn agent_rows_own_server_is_local() {
        assert_eq!(routed(Some("srv_a"), Some("srv_a")), None);
        assert_eq!(routed(None, Some("srv_a")), None);
        assert_eq!(routed(None, None), None);
        assert_eq!(routed(Some("srv_b"), Some("srv_a")), Some("srv_b"));
    }

    #[test]
    fn ask_workspace_skips_a_frame_that_is_not_an_object() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            let frame = |kind: &str, payload: Value| {
                let frame =
                    json!({"type": "session", "message": {"type": kind, "payload": payload}});
                Message::text(frame.to_string())
            };
            let _ = ws.read();
            let _ = ws.send(Message::text("42"));
            let info = json!({"status": "server_info", "features": {"workspaceLabels": true}});
            let _ = ws.send(frame("status", info));
            let _ = ws.read();
            let found = json!({"requestId": "labels", "workspace": {"id": "wks_0a1b"}});
            let _ = ws.send(frame("fetch_workspace_response", found));
            let _ = ws.read();
        });
        assert_eq!(
            ask_workspace(&listen, "wks_0a1b", Duration::from_secs(5)),
            Ok(json!({"id": "wks_0a1b"}))
        );
    }

    /// A daemon that plays one routed read of agent; refuse is the route's rpc_error code. Like
    /// Paseo, it hides agent from a routed hello without both capabilities.
    fn routing_daemon(
        connected: bool,
        refuse: Option<&'static str>,
        agent: Option<Value>,
    ) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            let mut shown = false;
            let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            let outer = |kind: &str, payload: Value| {
                let frame =
                    json!({"type": "session", "message": {"type": kind, "payload": payload}});
                Message::text(frame.to_string())
            };
            let inner = |kind: &str, payload: Value| {
                let data =
                    json!({"type": "session", "message": {"type": kind, "payload": payload}});
                outer(
                    "hosts.route.frame",
                    json!({"subscriptionId": "route-1", "binary": false, "data": data.to_string()}),
                )
            };
            let replies = [
                outer(
                    "status",
                    json!({"status": "server_info", "features": {"connectedHosts": connected}}),
                ),
                match refuse {
                    Some(code) => outer("rpc_error", json!({"requestId": "route", "code": code})),
                    None => outer(
                        "hosts.route.open.response",
                        json!({"requestId": "route", "routeId": "route-1"}),
                    ),
                },
                inner("status", json!({"status": "server_info"})),
                {
                    let mut payload = json!({"requestId": "agent", "error": null});
                    if let Some(agent) = agent {
                        payload["agent"] = agent;
                    }
                    inner("fetch_agent_response", payload)
                },
            ];
            for (at, mut reply) in replies.into_iter().enumerate() {
                let Ok(sent) = ws.read() else {
                    return;
                };
                if at == 2 {
                    let sent: Value = serde_json::from_str(sent.to_text().unwrap()).unwrap();
                    let hello = sent["message"]["data"].as_str().unwrap();
                    let hello: Value = serde_json::from_str(hello).unwrap();
                    shown = hello["capabilities"]
                        == json!({"all_providers": true, "projectless_workspaces": true});
                }
                if at == 3 && !shown {
                    reply = inner(
                        "fetch_agent_response",
                        json!({"requestId": "agent", "agent": null, "error": null}),
                    );
                }
                if at == 1 {
                    let _ = ws.send(outer("agent_stream", json!({"agentId": "agent-2"})));
                }
                let _ = ws.send(reply);
            }
            let _ = ws.read();
        });
        listen
    }

    fn ask(listen: &str) -> Res<Option<Value>> {
        ask_agent(listen, "srv_far", "agent-1", Duration::from_secs(5))
    }

    #[test]
    fn agent_rows_reads_a_routed_agent() {
        let row = json!({"id": "agent-1", "status": "running"});
        let listen = routing_daemon(true, None, Some(row.clone()));
        assert_eq!(ask(&listen).unwrap(), Some(json!([row])));
    }

    /// Paseo also resolves a unique id prefix or a title, and answers with the full id.
    #[test]
    fn agent_rows_returns_the_requested_id() {
        let row = json!({"id": "agent-1-full", "status": "running"});
        let listen = routing_daemon(true, None, Some(row));
        assert_eq!(
            ask(&listen).unwrap(),
            Some(json!([{"id": "agent-1", "status": "running"}]))
        );
    }

    #[test]
    fn agent_rows_unusable_reply_is_retried() {
        let forged = "idle\nstatus: agent agent-1 agent=idle";
        for agent in [
            None,
            Some(json!({"id": "agent-1", "status": forged})),
            Some(json!({"id": "agent-1"})),
        ] {
            let listen = routing_daemon(true, None, agent.clone());
            assert_eq!(ask(&listen).unwrap(), None, "{agent:?}");
        }
    }

    #[test]
    fn agent_rows_unknown_agent_is_absent() {
        let listen = routing_daemon(true, None, Some(Value::Null));
        assert_eq!(ask(&listen).unwrap(), Some(json!([])));
    }

    #[test]
    fn agent_rows_archived_agent_is_absent() {
        let row = json!({"id": "agent-1", "archivedAt": "2030-01-01T00:00:00Z"});
        let listen = routing_daemon(true, None, Some(row));
        assert_eq!(ask(&listen).unwrap(), Some(json!([])));
    }

    #[test]
    fn agent_rows_offline_host_is_retried() {
        let listen = routing_daemon(true, Some("host_offline"), Some(Value::Null));
        assert_eq!(ask(&listen).unwrap(), None);
    }

    #[test]
    fn agent_rows_refused_host_fails() {
        for (connected, code, text) in [
            (
                true,
                Some("host_unknown"),
                "Paseo on this host has no connected host srv_far. paseo host ls lists them.\n",
            ),
            (
                true,
                Some("host_disabled"),
                "Paseo host srv_far is disabled. Find its ID in paseo host ls, then run paseo host enable <ID>.\n",
            ),
            (
                false,
                None,
                "Paseo on this host is too old to reach another host. Update Paseo.\n",
            ),
        ] {
            let e = ask(&routing_daemon(connected, code, Some(Value::Null))).unwrap_err();
            assert_eq!((e.code, e.stderr.as_str()), (5, text));
        }
    }
}

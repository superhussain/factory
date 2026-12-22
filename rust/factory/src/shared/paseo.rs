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

/// This host's record of workspace wks, from the running Paseo daemon; Err says why it is unknown.
pub fn paseo_workspace(wks: &str) -> Result<Value, String> {
    let (code, out) = paseo_run(&["status", "--json"]);
    let status = serde_json::from_str::<Value>(&out)
        .ok()
        .filter(|_| code == 0)
        .ok_or("paseo status failed")?;
    let listen = status["listen"]
        .as_str()
        .ok_or("the Paseo daemon is not running")?;
    ask_workspace(listen, wks, Duration::from_secs(10))
}

/// One fetch_workspace_request over the WebSocket that Paseo's own CLI uses. Paseo leaves `labels`
/// out when there are none, so a daemon that does not report labels at all is an Err.
fn ask_workspace(listen: &str, wks: &str, limit: Duration) -> Result<Value, String> {
    const CONNECT: &str = "cannot connect to the Paseo daemon";
    const LATE: &str = "the Paseo daemon did not answer in time";
    const CLOSED: &str = "the Paseo daemon closed the connection";
    let deadline = Instant::now() + limit;
    let left = || {
        let left = deadline.saturating_duration_since(Instant::now());
        (!left.is_zero()).then_some(left).ok_or(LATE)
    };
    let listen = listen
        .replacen("0.0.0.0:", "127.0.0.1:", 1)
        .replacen("[::]:", "[::1]:", 1);
    let addrs = listen
        .to_socket_addrs()
        .map_err(|_| "the Paseo daemon has no TCP address")?;
    let mut stream = None;
    for addr in addrs {
        if let Ok(s) = TcpStream::connect_timeout(&addr, left()?) {
            stream = Some(s);
            break;
        }
    }
    let stream = stream.ok_or(CONNECT)?;
    let tcp = stream.try_clone().map_err(|_| CONNECT)?;
    let set = |t| {
        tcp.set_read_timeout(Some(t))
            .and_then(|_| tcp.set_write_timeout(Some(t)))
    };
    set(left()?).map_err(|_| CONNECT)?;
    let (mut ws, _) =
        tungstenite::client(format!("ws://{listen}/ws"), stream).map_err(|e| match e {
            HandshakeError::Interrupted(_) => LATE,
            HandshakeError::Failure(_) => CONNECT,
        })?;
    let hello = json!({"type": "hello", "clientId": format!("factory-archive-{}", std::process::id()), "clientType": "cli", "protocolVersion": 1});
    ws.send(Message::text(hello.to_string()))
        .map_err(|_| CLOSED)?;
    let mut asked = false;
    loop {
        set(left()?).map_err(|_| CLOSED)?;
        let frame = match ws.read() {
            Ok(Message::Text(text)) => serde_json::from_str::<Value>(&text).unwrap_or_default(),
            Ok(_) => continue,
            Err(Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                return Err(LATE.into())
            }
            Err(_) => return Err(CLOSED.into()),
        };
        let message = &frame["message"];
        let payload = &message["payload"];
        if !asked {
            if message["type"] == "status" && payload["status"] == "server_info" {
                if payload["features"]["workspaceLabels"] != true {
                    return Err("this Paseo does not report workspace labels".into());
                }
                let ask = json!({"type": "session", "message": {"type": "fetch_workspace_request", "requestId": "labels", "workspaceId": wks}});
                ws.send(Message::text(ask.to_string()))
                    .map_err(|_| CLOSED)?;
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
}

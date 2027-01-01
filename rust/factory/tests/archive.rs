#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

const BOARD: &str = r#"{"updated":"2026-11-01T00:00:00Z","jobs":[{"id":"042-dark-mode","project":"sample","stage":"merged"}]}"#;
const HOSTS: &str =
    r#"[{"id":"host-b","state":"active","status":{"scheduler":"cron"},"offline":true}]"#;
/// The last calls of archive-finish. Nothing writes to the fixture folder after them.
const FINISHED: &str = "workspace archive wks_0a1b\narchive agent-1\n";
/// What Paseo prints when a running agent keeps a workspace from being archived.
const BLOCKED: &str = "Archive blocked: 1 agent is still running and will be stopped.";
const NEEDS_HOST: &str = r#"{"needs_host":"host-b"}"#;
const NOT_BEFORE: &str = r#"{"not_before":"2999-01-01T00:00:00Z"}"#;

fn git(dir: &Path, global: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Sample",
            "-c",
            "user.email=sample@example.test",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", global)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

struct Fixture {
    tmp: PathBuf,
    home: PathBuf,
    wt: PathBuf,
    paseo_home: PathBuf,
    bin: PathBuf,
    global: PathBuf,
    path: String,
}

fn setup(name: &str) -> Fixture {
    setup_board(name, BOARD)
}

/// A fixture whose Worker starts from `board`, stores each board write, and lists the job files in
/// `<tmp>/jobs-reply`, or none without that file. `<tmp>/hosts-reply` replaces `HOSTS`.
fn setup_board(name: &str, board: &str) -> Fixture {
    let tmp = std::env::temp_dir().join(format!("factory-archive-{name}-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let tmp = fs::canonicalize(&tmp).unwrap();
    let global = tmp.join("gitconfig");
    // The user's own ignore file may list .context/.
    fs::write(&global, "[core]\n\texcludesFile = /dev/null\n").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let board = Arc::new(Mutex::new(board.to_string()));
    let jobs_reply = tmp.join("jobs-reply");
    let hosts_reply = tmp.join("hosts-reply");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut seen = Vec::new();
            let mut buf = [0; 4096];
            while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                seen.extend_from_slice(&buf[..n]);
            }
            let text = String::from_utf8(seen.clone()).unwrap();
            let body = if text.starts_with("GET /api/jobs/") {
                fs::read_to_string(&jobs_reply).unwrap_or_else(|_| "[]".into())
            } else if text.starts_with("GET /api/hosts") {
                fs::read_to_string(&hosts_reply).unwrap_or_else(|_| HOSTS.into())
            } else if text.starts_with("PUT /api/board") {
                let head = text.find("\r\n\r\n").unwrap() + 4;
                let length: usize = text[..head]
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap();
                let mut put = seen[head..].to_vec();
                while put.len() < length {
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0, "short board write");
                    put.extend_from_slice(&buf[..n]);
                }
                *board.lock().unwrap() = String::from_utf8(put).unwrap();
                "{}".into()
            } else {
                board.lock().unwrap().clone()
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nETag: \"1\"\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });

    let home = tmp.join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("config.md"),
        format!("---\napi_url: http://127.0.0.1:{port}\ndevice: test\n---\n"),
    )
    .unwrap();
    fs::write(
        home.join(".env"),
        "FACTORY_ACCESS_CLIENT_ID=parity-client-id\nFACTORY_ACCESS_CLIENT_SECRET=parity-client-secret\n",
    )
    .unwrap();

    let remote = tmp.join("remote.git");
    let wt = tmp.join("factory-042-dark-mode");
    git(
        &tmp,
        &global,
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    git(
        &tmp,
        &global,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    git(
        &wt,
        &global,
        &["checkout", "-q", "-b", "factory/042-dark-mode"],
    );
    fs::write(wt.join("a.txt"), "a\n").unwrap();
    git(&wt, &global, &["add", "a.txt"]);
    git(&wt, &global, &["commit", "-q", "-m", "a"]);
    git(
        &wt,
        &global,
        &["push", "-q", "-u", "origin", "factory/042-dark-mode"],
    );
    fs::write(wt.join("a.txt"), "a changed\n").unwrap();
    fs::write(wt.join("notes.txt"), "notes\n").unwrap();
    fs::create_dir(wt.join(".context")).unwrap();
    fs::write(wt.join(".context/scratch.md"), "scratch\n").unwrap();

    let paseo_home = tmp.join("paseo");
    fs::create_dir_all(paseo_home.join("projects")).unwrap();
    fs::write(paseo_home.join("server-id"), "srv_1\n").unwrap();
    let bin = tmp.join("bin");
    fs::create_dir(&bin).unwrap();
    serve_paseo(&bin, true, json!({"workspace": {}}));
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    Fixture {
        tmp,
        home,
        wt,
        paseo_home,
        bin,
        global,
        path,
    }
}

/// Points the fake `paseo status --json` at `listen`.
fn paseo_status(bin: &Path, listen: &str) {
    fs::write(
        bin.join("status.json"),
        json!({"listen": listen}).to_string(),
    )
    .unwrap();
}

/// The next client's WebSocket, past its `hello`.
fn accept_hello(listener: &TcpListener) -> WebSocket<std::net::TcpStream> {
    let mut ws = tungstenite::accept(listener.accept().unwrap().0).unwrap();
    let hello: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(hello["type"], "hello");
    ws
}

fn send(ws: &mut WebSocket<std::net::TcpStream>, kind: &str, payload: Value) {
    let frame = json!({"type": "session", "message": {"type": kind, "payload": payload}});
    ws.send(Message::text(frame.to_string())).unwrap();
}

/// A Paseo daemon answering `fetch_workspace_request` with `reply`: the response fields, or
/// {"rpc_error": text}.
fn serve_paseo(bin: &Path, labels_feature: bool, reply: Value) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    paseo_status(bin, &listener.local_addr().unwrap().to_string());
    std::thread::spawn(move || loop {
        let mut ws = accept_hello(&listener);
        send(
            &mut ws,
            "status",
            json!({"status": "server_info", "features": {"workspaceLabels": labels_feature}}),
        );
        if !labels_feature {
            let _ = ws.read();
            continue;
        }
        let ask: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
        assert_eq!(ask["message"]["type"], "fetch_workspace_request");
        assert_eq!(ask["message"]["workspaceId"], "wks_0a1b");
        let id = ask["message"]["requestId"].clone();
        send(&mut ws, "status", json!({"status": "unrelated"}));
        if let Some(error) = reply.get("rpc_error") {
            send(
                &mut ws,
                "rpc_error",
                json!({"requestId": id, "error": error}),
            );
        } else {
            let mut payload = reply.clone();
            payload["requestId"] = id;
            payload["error"] = reply["error"].clone();
            send(&mut ws, "fetch_workspace_response", payload);
        }
        let _ = ws.read();
    });
}

/// The file Paseo stopped writing in 0.22.
fn old_store(f: &Fixture, text: &str) {
    fs::write(f.paseo_home.join("projects/workspaces.json"), text).unwrap();
}

/// The JSON line `archive-workspace` printed.
fn result_line(out: &std::process::Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .find_map(|l| serde_json::from_str(l).ok())
        .unwrap_or_else(|| panic!("{stdout}"))
}

/// A `paseo workspace ls` row for a worktree workspace.
fn space(id: &str, cwd: &Path) -> Value {
    json!({"workspaceId": id, "cwd": cwd, "isolation": "worktree"})
}

/// A fake paseo that logs every call to `calls`. `archive` is the shell body run for `workspace archive`.
fn fake_paseo(bin: &Path, wt: &Path, calls: &Path, archive: &str, archived: bool, agent_code: i32) {
    use std::os::unix::fs::PermissionsExt;
    let paseo = bin.join("paseo");
    let wt_text = wt.to_str().unwrap();
    let calls = calls.to_str().unwrap();
    let status = bin.join("status.json");
    let status = status.to_str().unwrap();
    let agents = bin.join("agents.json");
    fs::write(&agents, "[]").unwrap();
    let agents = agents.to_str().unwrap();
    let spaces = bin.join("spaces.json");
    fs::write(&spaces, json!([space("wks_0a1b", wt)]).to_string()).unwrap();
    let spaces = spaces.to_str().unwrap();
    fs::write(
        &paseo,
        format!(
            "#!/bin/sh\n[ \"$1\" = --home ] && shift 2\necho \"$*\" >> {calls}\ncase \"$1 $2\" in\n\
             \"status --json\") cat {status} ;;\n\
             \"inspect \"*) echo '{{\"Cwd\": \"{wt_text}\", \"Archived\": {archived}, \"PendingPermissions\": []}}' ;;\n\
             \"ls -g\") cat {agents} ;;\n\
             \"workspace ls\") cat {spaces} ;;\n\
             \"workspace archive\") {archive} ;;\n\
             \"archive \"*) exit {agent_code} ;;\n\
             *) exit 1 ;;\nesac\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&paseo, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Makes the fake paseo list `agents`.
fn paseo_agents(f: &Fixture, agents: Value) {
    fs::write(f.bin.join("agents.json"), agents.to_string()).unwrap();
}

fn wait_for(calls: &Path, needle: &str) {
    for _ in 0..150 {
        if fs::read_to_string(calls).is_ok_and(|t| t.contains(needle)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("no {needle:?} in {calls:?}");
}

/// `factory --home <home>` in the Paseo session of `agent`.
fn factory(f: &Fixture, agent: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_factory"));
    cmd.arg("--home")
        .arg(&f.home)
        .env("PATH", &f.path)
        .env("PASEO_HOME", &f.paseo_home)
        .env("PASEO_AGENT_ID", agent)
        .env("GIT_CONFIG_GLOBAL", &f.global)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("FACTORY_SESSION")
        .env_remove("FACTORY_ACCESS_CLIENT_ID")
        .env_remove("FACTORY_ACCESS_CLIENT_SECRET")
        .stdin(std::process::Stdio::null());
    cmd
}

fn archive_workspace(f: &Fixture) -> std::process::Output {
    factory(f, "agent-1")
        .args(["archive-workspace", "sample/042-dark-mode"])
        .output()
        .unwrap()
}

/// Write `patch` to job 042-dark-mode with `factory board` from `agent`, and echo what it printed.
fn board_park(f: &Fixture, agent: &str, patch: &str) -> (Value, String) {
    let mut child = factory(f, agent)
        .arg("board")
        .arg(&f.home)
        .arg("042-dark-mode")
        .env("FACTORY_SESSION", "abc123")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(patch.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    println!("board {patch}\nstdout:\n{stdout}stderr:\n{stderr}");
    assert!(out.status.success(), "{stderr}");
    let row: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(row["id"], "042-dark-mode");
    for (key, value) in serde_json::from_str::<Value>(patch)
        .unwrap()
        .as_object()
        .unwrap()
    {
        assert_eq!(&row[key], value, "{row}");
    }
    (row, stderr)
}

/// The JSON `board` printed on stderr for the archive.
fn park_line(stderr: &str) -> Value {
    let line = stderr
        .strip_prefix("archive-workspace: ")
        .unwrap_or_else(|| panic!("no archive-workspace line in {stderr:?}"));
    serde_json::from_str(line).unwrap()
}

/// A board whose 042-dark-mode row is at build, linked to agent-1 and unclaimed, plus `more` rows.
fn build_board(more: &[Value]) -> Value {
    let row = json!({"id": "042-dark-mode", "project": "sample", "stage": "build",
        "updated": "2026-11-01T00:00:00Z", "paseo": {"server": "srv_1", "agent": "agent-1"}});
    let jobs: Vec<Value> = std::iter::once(row).chain(more.iter().cloned()).collect();
    json!({"updated": "2026-11-01T00:00:00Z", "jobs": jobs})
}

/// `build_board` with 042-dark-mode claimed by the session `board_park` runs as.
fn claimed_board(more: &[Value]) -> String {
    let mut board = build_board(more);
    board["jobs"][0]["claim"] = json!({"device": "test", "session": "abc123",
        "at": "2026-11-01T00:00:00Z", "seen": "2026-11-01T00:00:00Z"});
    board.to_string()
}

fn claim_marker(f: &Fixture) -> PathBuf {
    f.home.join("paseo-claims/042-dark-mode/agent-1")
}

fn archive_finish(f: &Fixture, job: &str) -> std::process::Output {
    archive_finish_cmd(f, job).output().unwrap()
}

fn archive_finish_cmd(f: &Fixture, job: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_factory"));
    cmd.arg("--home")
        .arg(&f.home)
        .args(["archive-finish", "wks_0a1b", "agent-1", job])
        .env("PATH", &f.path)
        .env("PASEO_HOME", &f.paseo_home)
        .env("GIT_CONFIG_GLOBAL", &f.global)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("FACTORY_PARITY_NOW", "0")
        .stdin(std::process::Stdio::null());
    cmd
}

#[test]
fn archive_workspace_saves_leftovers() {
    let f = setup("leftovers");
    let Fixture {
        tmp, wt, global, ..
    } = &f;
    let head = git(wt, global, &["rev-parse", "HEAD"]);
    let calls = tmp.join("paseo-calls");
    fake_paseo(&f.bin, wt, &calls, ":", true, 0);
    let out = archive_workspace(&f);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{out:?}");
    let line: serde_json::Value = stdout
        .lines()
        .find_map(|l| serde_json::from_str(l).ok())
        .unwrap_or_else(|| panic!("{stdout}"));
    assert_eq!(line["archived"], "wks_0a1b", "{stdout}");
    let saved = line["saved"].as_str().unwrap();
    let folder = format!("{}/", f.home.join("backups/sample/042-dark-mode").display());
    let suffix = format!(" applies to {head}");
    assert!(saved.starts_with(&folder), "{saved}");
    let patch = saved
        .strip_suffix(&suffix)
        .unwrap_or_else(|| panic!("{saved}"));
    let text = fs::read_to_string(patch).unwrap();
    assert!(
        text.contains("notes.txt") && text.contains("a.txt"),
        "{text}"
    );
    assert!(!text.contains(".context/"), "{text}");

    wait_for(&calls, FINISHED);
    assert!(f.home.join("logs/archive-workspace.log").exists());

    let fresh = tmp.join("fresh");
    git(
        tmp,
        global,
        &[
            "clone",
            "-q",
            tmp.join("remote.git").to_str().unwrap(),
            fresh.to_str().unwrap(),
        ],
    );
    git(&fresh, global, &["checkout", "-q", &head]);
    git(&fresh, global, &["apply", patch]);
    assert_eq!(
        fs::read_to_string(fresh.join("notes.txt")).unwrap(),
        "notes\n"
    );

    fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn archive_workspace_archives_unlabelled_in_paseo() {
    let f = setup("unlabelled");
    old_store(&f, "[]");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    let line = result_line(&archive_workspace(&f));
    assert_eq!(line["archived"], "wks_0a1b", "{line}");
    wait_for(&calls, FINISHED);
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_workspace_keeps_labelled_in_paseo() {
    let f = setup("labelled");
    old_store(&f, r#"[{"workspaceId": "wks_0a1b"}]"#);
    serve_paseo(
        &f.bin,
        true,
        json!({"workspace": {"labels": ["Persistent"]}}),
    );
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    let line = result_line(&archive_workspace(&f));
    assert_eq!(line["reason"], "workspace wks_0a1b is labeled Persistent");
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(!seen.contains("workspace archive"), "{seen}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_workspace_keeps_when_labels_unread() {
    let f = setup("unread");
    old_store(&f, r#"[{"workspaceId": "wks_0a1b"}]"#);
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    let status = f.bin.join("status.json");
    let keeps = |cause: &str| {
        let line = result_line(&archive_workspace(&f));
        assert_eq!(line["archived"], Value::Null, "{line}");
        assert_eq!(
            line["reason"],
            format!("workspace wks_0a1b labels unknown: {cause}")
        );
    };

    fs::write(&status, "not json").unwrap();
    keeps("paseo status failed");
    fs::write(&status, r#"{"listen": null}"#).unwrap();
    keeps("the Paseo daemon is not running");
    paseo_status(&f.bin, "/run/paseo.sock");
    keeps("the Paseo daemon has no TCP address");

    let closed = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    paseo_status(&f.bin, &closed.to_string());
    keeps("cannot connect to the Paseo daemon");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    paseo_status(&f.bin, &listener.local_addr().unwrap().to_string());
    std::thread::spawn(move || drop(accept_hello(&listener)));
    keeps("the Paseo daemon closed the connection");

    serve_paseo(&f.bin, false, json!({}));
    keeps("this Paseo does not report workspace labels");
    for (reply, cause) in [
        (json!({"workspace": null}), "Paseo has no such workspace"),
        (
            json!({"rpc_error": "sample failure"}),
            "Paseo could not read the workspace",
        ),
        (
            json!({"workspace": {}, "error": "sample failure"}),
            "Paseo could not read the workspace",
        ),
        (
            json!({"workspace": {"labels": "persistent"}}),
            "labels is not an array",
        ),
    ] {
        serve_paseo(&f.bin, true, reply);
        keeps(cause);
    }

    let seen = fs::read_to_string(&calls).unwrap();
    assert!(!seen.contains("workspace archive"), "{seen}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_workspace_exits_zero_when_archive_kills_session() {
    let f = setup("kills");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, "kill -TERM $PPID", true, 0);
    let out = archive_workspace(&f);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line: serde_json::Value = stdout
        .lines()
        .find_map(|l| serde_json::from_str(l).ok())
        .unwrap_or_else(|| panic!("{stdout}"));
    assert_eq!(line["archived"], "wks_0a1b", "{stdout}");
    wait_for(&calls, "workspace archive wks_0a1b");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_finish_waits_for_the_running_agent() {
    let f = setup("waits");
    let calls = f.tmp.join("paseo-calls");
    let blocked = format!(
        "if grep -q running {}; then echo '{BLOCKED}' >&2; exit 1; fi",
        f.bin.join("agents.json").display()
    );
    fake_paseo(&f.bin, &f.wt, &calls, &blocked, true, 0);
    let agent =
        |status: &str| json!([{"id": "agent-1", "status": status, "workspaceId": "wks_0a1b"}]);
    paseo_agents(&f, agent("running"));
    let child = archive_finish_cmd(&f, "sample/042-dark-mode")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..50 {
        if fs::read_to_string(&calls).is_ok_and(|t| t.contains("ls -g")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let before = fs::read_to_string(&calls).unwrap_or_default();
    paseo_agents(&f, agent("idle"));
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!before.contains("workspace archive"), "{before}");
    let seen = fs::read_to_string(&calls).unwrap();
    assert_eq!(
        seen.matches("workspace archive wks_0a1b\n").count(),
        1,
        "{seen}"
    );
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_finish_archives_agent_left() {
    let f = setup("agent-left");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", false, 0);
    let out = archive_finish(&f, "sample/042-dark-mode");
    assert!(out.status.success(), "{out:?}");
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(seen.ends_with(FINISHED), "{seen}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_finish_reports_agent_archive_failure() {
    let f = setup("agent-fails");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", false, 3);
    let out = archive_finish(&f, "sample/042-dark-mode");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        err,
        "1970-01-01T00:00:00Z sample/042-dark-mode workspace wks_0a1b archived, but agent agent-1 was not: paseo archive agent-1 exit 3\n"
    );
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_finish_reports_workspace_archive_failure() {
    let f = setup("workspace-fails");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(
        &f.bin,
        &f.wt,
        &calls,
        "echo 'disk  is busy'; exit 4",
        false,
        0,
    );
    let out = archive_finish(&f, "sample/042-dark-mode");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        err,
        "1970-01-01T00:00:00Z sample/042-dark-mode workspace wks_0a1b kept: paseo workspace archive wks_0a1b exit 4: disk is busy\n"
    );
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(!seen.contains("archive agent-1"), "{seen}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_finish_accepts_an_archived_agent() {
    for (name, text) in [
        ("agent-archived", "Agent agent-1 is already archived"),
        ("agent-gone", "Agent not found: agent-1"),
    ] {
        let f = setup(name);
        git(&f.wt, &f.global, &["reset", "-q", "--hard"]);
        git(&f.wt, &f.global, &["clean", "-fdq"]);
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 3);
        let paseo = f.bin.join("paseo");
        let script = fs::read_to_string(&paseo).unwrap();
        fs::write(
            &paseo,
            script.replace("exit 3 ;;", &format!("echo '{text}' >&2; exit 1 ;;")),
        )
        .unwrap();
        let out = archive_finish(&f, "sample/042-dark-mode");
        assert!(out.status.success(), "{out:?}");
        assert_eq!((&out.stdout[..], &out.stderr[..]), (&b""[..], &b""[..]));
        let seen = fs::read_to_string(&calls).unwrap();
        assert!(seen.ends_with(FINISHED), "{seen}");
        fs::remove_dir_all(&f.tmp).unwrap();
    }
}

/// A fake `workspace archive` that refuses a worktree with uncommitted files, as Paseo does.
fn refuse_dirty(wt: &Path) -> String {
    format!(
        "if [ -n \"$(git -C {} status --porcelain --untracked-files=all)\" ]; then echo 'Archive blocked: uncommitted changes' >&2; exit 1; fi",
        wt.display()
    )
}

#[test]
fn archive_finish_clears_saved_leftovers() {
    let f = setup("clears");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, &refuse_dirty(&f.wt), true, 0);
    let out = archive_finish(&f, "sample/042-dark-mode");
    assert!(out.status.success(), "{out:?}");
    let head = git(&f.wt, &f.global, &["rev-parse", "HEAD"]);
    let patch = f
        .home
        .join("backups/sample/042-dark-mode/19700101T000000Z.patch");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!(
            "1970-01-01T00:00:00Z sample/042-dark-mode saved {} applies to {head}, scratch copied to {}\n",
            patch.display(),
            patch.with_file_name("19700101T000000Z-context").display()
        )
    );
    git(&f.wt, &f.global, &["apply", patch.to_str().unwrap()]);
    assert_eq!(
        fs::read_to_string(f.wt.join("notes.txt")).unwrap(),
        "notes\n"
    );
    assert_eq!(
        fs::read_to_string(f.wt.join("a.txt")).unwrap(),
        "a changed\n"
    );
    assert!(!f.wt.join(".context").exists());
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(seen.ends_with(FINISHED), "{seen}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_finish_refuses_bad_job() {
    let f = setup("bad-job");
    let out = archive_finish(&f, "../x");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.starts_with("usage: archive-finish"), "{err}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn board_park_archives_workspace() {
    for (name, patch) in [("park-host", NEEDS_HOST), ("park-time", NOT_BEFORE)] {
        let f = setup_board(name, &claimed_board(&[]));
        let kept = f.home.join("worktrees/sample/042-dark-mode/keep.txt");
        fs::create_dir_all(kept.parent().unwrap()).unwrap();
        fs::write(&kept, "keep\n").unwrap();
        fs::create_dir_all(claim_marker(&f).parent().unwrap()).unwrap();
        fs::write(claim_marker(&f), "").unwrap();
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
        let (row, stderr) = board_park(&f, "agent-1", patch);
        assert_eq!(row.get("claim"), None, "{row}");
        let line = park_line(&stderr);
        assert_eq!(line["archived"], "wks_0a1b", "{line}");
        assert!(!claim_marker(&f).exists());
        wait_for(&calls, FINISHED);
        assert!(kept.exists());
        fs::remove_dir_all(&f.tmp).unwrap();
    }
}

#[test]
fn board_park_clears_neighbor_marker() {
    let parked = |id: &str, agent: &str| {
        json!({"id": id, "project": "sample", "stage": "build", "needs_host": "host-b",
            "paseo": {"server": "srv_1", "agent": agent}})
    };
    let f = setup_board(
        "park-neighbor",
        &claimed_board(&[
            parked("043-other", "agent-2"),
            parked("044-elsewhere", "agent-9"),
        ]),
    );
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    paseo_agents(
        &f,
        json!([{"id": "agent-2", "status": "idle", "workspaceId": "wks_0a1b"},
            {"id": "agent-9", "status": "idle", "workspaceId": "wks_9z"}]),
    );
    let neighbor = f.home.join("paseo-claims/043-other/agent-2");
    let elsewhere = f.home.join("paseo-claims/044-elsewhere/agent-9");
    for marker in [&neighbor, &elsewhere] {
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(marker, "").unwrap();
    }
    let (_, stderr) = board_park(&f, "agent-1", NEEDS_HOST);
    assert_eq!(park_line(&stderr)["archived"], "wks_0a1b", "{stderr}");
    wait_for(&calls, FINISHED);
    assert!(elsewhere.exists(), "agent-9 runs in another workspace");
    assert!(!neighbor.exists(), "agent-2 went with wks_0a1b");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn board_park_keeps_unpushed() {
    let f = setup_board("park-unpushed", &claimed_board(&[]));
    let folder = f.home.join("jobs/sample/042-dark-mode");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("scratchpad.md"), "notes\n").unwrap();
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    let (_, stderr) = board_park(&f, "agent-1", NEEDS_HOST);
    let line = park_line(&stderr);
    assert_eq!(line["archived"], Value::Null, "{line}");
    assert_eq!(
        line["reason"],
        "job files not pushed: scratchpad.md is local-only; the sync manifest has no entry for it"
    );
    assert!(claim_marker(&f).exists());
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn board_park_keeps_other_work() {
    let other = json!({"id": "043-other", "project": "sample", "stage": "build",
        "paseo": {"server": "srv_1", "agent": "agent-1"}});
    let f = setup_board("park-open-job", &claimed_board(&[other]));
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    let (_, stderr) = board_park(&f, "agent-1", NEEDS_HOST);
    let line = park_line(&stderr);
    assert_eq!(line["archived"], Value::Null, "{line}");
    assert_eq!(
        line["reason"],
        "workspace wks_0a1b still has open jobs: 043-other"
    );
    fs::remove_dir_all(&f.tmp).unwrap();

    let returned = json!({"id": "043-other", "project": "sample", "stage": "build",
        "needs_host": "test", "paseo": {"server": "srv_1", "agent": "agent-1"}});
    let f = setup_board("park-host-returned", &claimed_board(&[returned]));
    fake_paseo(&f.bin, &f.wt, &f.tmp.join("paseo-calls"), ":", true, 0);
    let (_, stderr) = board_park(&f, "agent-1", NEEDS_HOST);
    assert_eq!(
        park_line(&stderr)["reason"],
        "workspace wks_0a1b still has open jobs: 043-other",
        "a wait for this host is over"
    );
    fs::remove_dir_all(&f.tmp).unwrap();

    let f = setup_board("park-running", &claimed_board(&[]));
    fake_paseo(&f.bin, &f.wt, &f.tmp.join("paseo-calls"), ":", true, 0);
    paseo_agents(
        &f,
        json!([{"id": "agent-2", "status": "running", "workspaceId": "wks_0a1b"}]),
    );
    let (_, stderr) = board_park(&f, "agent-1", NEEDS_HOST);
    let line = park_line(&stderr);
    assert_eq!(line["archived"], Value::Null, "{line}");
    assert_eq!(
        line["reason"],
        "workspace wks_0a1b has another running agent agent-2"
    );
    fs::remove_dir_all(&f.tmp).unwrap();
}

/// A Worker reply for host-b: back online, or a registry that cannot be read.
const HOST_B_UNHELD: [(&str, &str); 2] = [
    (
        "online",
        r#"[{"id":"host-b","state":"active","status":{"scheduler":"cron"},"offline":false}]"#,
    ),
    ("unread", "not json"),
];

#[test]
fn board_park_keeps_other_work_once_its_host_is_back() {
    let neighbor = |patch: Value| {
        let mut j = json!({"id": "043-other", "project": "sample", "stage": "build",
            "needs_host": "host-b", "paseo": {"server": "srv_1", "agent": "agent-1"}});
        if !patch.is_null() {
            j["not_before"] = patch;
        }
        claimed_board(&[j])
    };
    for (name, hosts) in HOST_B_UNHELD {
        let f = setup_board(&format!("park-host-{name}"), &neighbor(Value::Null));
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
        fs::write(f.tmp.join("hosts-reply"), hosts).unwrap();
        let (_, stderr) = board_park(&f, "agent-1", NOT_BEFORE);
        assert_eq!(
            park_line(&stderr)["reason"],
            "workspace wks_0a1b still has open jobs: 043-other",
            "{name}"
        );
        fs::remove_dir_all(&f.tmp).unwrap();

        let f = setup_board(
            &format!("park-time-{name}"),
            &neighbor(json!("2999-01-01T00:00:00Z")),
        );
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
        fs::write(f.tmp.join("hosts-reply"), hosts).unwrap();
        let (_, stderr) = board_park(&f, "agent-1", NOT_BEFORE);
        assert_eq!(park_line(&stderr)["archived"], "wks_0a1b", "{stderr}");
        wait_for(&calls, FINISHED);
        fs::remove_dir_all(&f.tmp).unwrap();
    }
}

#[test]
fn archive_workspace_keeps_an_open_neighbor_marker() {
    let mut board = build_board(&[
        json!({"id": "043-other", "project": "sample", "stage": "build",
        "needs_host": "host-b", "paseo": {"server": "srv_1", "agent": "agent-1"}}),
    ]);
    board["jobs"][0]["stage"] = json!("merged");
    for (name, hosts, kept) in [("offline", HOSTS, false)]
        .into_iter()
        .chain(HOST_B_UNHELD.map(|(name, hosts)| (name, hosts, true)))
    {
        let f = setup_board(&format!("merged-host-{name}"), &board.to_string());
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
        fs::write(f.tmp.join("hosts-reply"), hosts).unwrap();
        let marker = f.home.join("paseo-claims/043-other/agent-1");
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, "").unwrap();
        let line = result_line(&archive_workspace(&f));
        if kept {
            assert_eq!(line["archived"], Value::Null, "{name}: {line}");
            assert_eq!(
                line["reason"],
                "workspace wks_0a1b still has open jobs: 043-other"
            );
        } else {
            assert_eq!(line["archived"], "wks_0a1b", "{line}");
            wait_for(&calls, FINISHED);
        }
        assert_eq!(marker.exists(), kept, "{name}");
        fs::remove_dir_all(&f.tmp).unwrap();
    }
}

#[test]
fn archive_workspace_keeps_a_merged_job_in_use() {
    let other = json!({"id": "043-other", "project": "sample", "stage": "build",
        "paseo": {"server": "srv_1", "agent": "agent-1"}});
    let agent_2 = json!([{"id": "agent-2", "status": "running", "workspaceId": "wks_0a1b"}]);
    for stage in ["merged", "closed"] {
        for (name, more, agents, reason) in [
            (
                "open-job",
                vec![other.clone()],
                json!([]),
                "workspace wks_0a1b still has open jobs: 043-other",
            ),
            (
                "running",
                vec![],
                agent_2.clone(),
                "workspace wks_0a1b has another running agent agent-2",
            ),
        ] {
            let mut board = build_board(&more);
            board["jobs"][0]["stage"] = json!(stage);
            let f = setup_board(&format!("{stage}-{name}"), &board.to_string());
            let calls = f.tmp.join("paseo-calls");
            fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
            paseo_agents(&f, agents);
            for flag in [None, Some("--check")] {
                let out = factory(&f, "agent-1")
                    .args(["archive-workspace", "sample/042-dark-mode"])
                    .args(flag)
                    .output()
                    .unwrap();
                assert_eq!(
                    result_line(&out),
                    json!({"archived": null, "reason": reason}),
                    "{stage} {name} {flag:?}"
                );
            }
            fs::remove_dir_all(&f.tmp).unwrap();
        }
    }
}

#[test]
fn board_park_only_own_job() {
    for (name, agent, patch) in [
        ("park-agent-2", "agent-2", NEEDS_HOST),
        (
            "park-past",
            "agent-1",
            r#"{"not_before":"2020-01-01T00:00:00Z"}"#,
        ),
        ("park-note", "agent-1", r#"{"note":"still building"}"#),
        (
            "park-needs",
            "agent-1",
            r#"{"needs_host":"host-b","needs":"pick a color"}"#,
        ),
        (
            "park-human",
            "agent-1",
            r#"{"needs_host":"host-b","stage":"needs-human"}"#,
        ),
    ] {
        let f = setup_board(name, &build_board(&[]).to_string());
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
        let (_, stderr) = board_park(&f, agent, patch);
        assert!(!stderr.contains("archive-workspace: "), "{stderr}");
        let seen = fs::read_to_string(&calls).unwrap_or_default();
        assert!(!seen.contains("workspace archive"), "{seen}");
        fs::remove_dir_all(&f.tmp).unwrap();
    }

    let mut board = build_board(&[]);
    board["jobs"][0].as_object_mut().unwrap().remove("paseo");
    let f = setup_board("park-terminal", &board.to_string());
    let (_, stderr) = board_park(&f, "", NEEDS_HOST);
    assert_eq!(stderr, "", "a terminal parks an unlinked job");
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn board_park_survives_archive_error() {
    let f = setup_board("park-inspect-fails", &claimed_board(&[]));
    fake_paseo(&f.bin, &f.wt, &f.tmp.join("paseo-calls"), ":", true, 0);
    fs::write(f.bin.join("paseo"), "#!/bin/sh\nexit 1\n").unwrap();
    let (_, stderr) = board_park(&f, "agent-1", NEEDS_HOST);
    assert_eq!(
        stderr,
        "archive-workspace: job parked, archive failed: paseo inspect failed: exit 1\n"
    );
    fs::remove_dir_all(&f.tmp).unwrap();

    let f = setup_board("park-listing-fails", &claimed_board(&[]));
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    fs::write(f.tmp.join("jobs-reply"), "not json").unwrap();
    let (_, stderr) = board_park(&f, "agent-1", NEEDS_HOST);
    assert!(
        stderr.starts_with("archive-workspace: job parked, archive failed: "),
        "{stderr}"
    );
    assert!(!stderr.contains("\"archived\""), "{stderr}");
    assert!(!calls.exists());
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_workspace_parked_check() {
    let check = |f: &Fixture| {
        factory(f, "agent-1")
            .args(["archive-workspace", "sample/042-dark-mode", "--check"])
            .output()
            .unwrap()
    };
    let mut board = build_board(&[]);
    let f = setup_board("open-check", &board.to_string());
    fake_paseo(&f.bin, &f.wt, &f.tmp.join("paseo-calls"), ":", true, 0);
    let out = check(&f);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not merged, closed or parked"), "{err}");
    fs::remove_dir_all(&f.tmp).unwrap();

    board["jobs"][0]["needs_host"] = json!("host-b");
    let f = setup_board("parked-check", &board.to_string());
    fake_paseo(&f.bin, &f.wt, &f.tmp.join("paseo-calls"), ":", true, 0);
    let line = result_line(&check(&f));
    assert_eq!(line["would_archive"], "wks_0a1b", "{line}");
    assert_eq!(line["archived"], Value::Null, "{line}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

/// 2026-11-24T12:00:00Z, the time of every sweep below.
const SWEEP_NOW: &str = "1795521600";

/// `archive-workspace --all` outside a Paseo session.
fn archive_all(f: &Fixture) -> std::process::Output {
    archive_all_at(f, SWEEP_NOW)
}

fn archive_all_at(f: &Fixture, now: &str) -> std::process::Output {
    factory(f, "")
        .args(["archive-workspace", "--all"])
        .env("FACTORY_PARITY_NOW", now)
        .output()
        .unwrap()
}

/// agent-1, idle in wks_0a1b since 2026-11-20, with `patch` on top.
fn quiet_agent(patch: Value) -> Value {
    let mut agent = json!({"id": "agent-1", "status": "idle", "workspaceId": "wks_0a1b",
        "waitingOn": 0, "updatedAt": "2026-11-20T00:00:00.000Z"});
    for (key, value) in patch.as_object().unwrap() {
        agent[key] = value.clone();
    }
    agent
}

fn write_spaces(f: &Fixture, spaces: Value) {
    fs::write(f.bin.join("spaces.json"), spaces.to_string()).unwrap();
}

#[test]
fn archive_all_archives_finished_jobs() {
    for stage in ["merged", "closed"] {
        let other = json!({"id": "043-other", "project": "sample", "stage": "build"});
        let mut board = build_board(&[other]);
        board["jobs"][0]["stage"] = json!(stage);
        let f = setup_board(&format!("all-{stage}"), &board.to_string());
        let head = git(&f.wt, &f.global, &["rev-parse", "HEAD"]);
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, &refuse_dirty(&f.wt), true, 0);
        let closed = json!({"id": "agent-2", "status": "closed", "waitingOn": 1});
        paseo_agents(&f, json!([quiet_agent(json!({})), quiet_agent(closed)]));
        write_spaces(
            &f,
            json!([
                space("wks_0a1b", &f.wt),
                space("wks_9z", &f.tmp.join("factory-043-other-2"))
            ]),
        );
        let out = archive_all(&f);
        assert!(out.status.success(), "{out:?}");
        let patch = f
            .home
            .join("backups/sample/042-dark-mode/20261124T120000Z.patch");
        let want = format!(
            r#"{{
  "archived": [
    {{
      "job": "sample/042-dark-mode",
      "workspace": "wks_0a1b",
      "saved": "{} applies to {head}, scratch copied to {}"
    }}
  ],
  "kept": [
    {{
      "job": "sample/043-other",
      "workspace": "wks_9z",
      "reason": "043-other is at build"
    }}
  ]
}}
"#,
            patch.display(),
            patch.with_file_name("20261124T120000Z-context").display()
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap(), want);
        assert!(fs::read_to_string(&patch).unwrap().contains("notes.txt"));
        let seen = fs::read_to_string(&calls).unwrap();
        assert_eq!(seen.matches("workspace archive").count(), 1, "{seen}");
        fs::remove_dir_all(&f.tmp).unwrap();
    }
}

#[test]
fn archive_all_skips_other_workspaces() {
    let f = setup("all-skips");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    write_spaces(
        &f,
        json!([
            space("wks_7c", &f.tmp.join("sweep-nov")),
            space("wks_8d", &f.tmp.join("042-dark-mode"))
        ]),
    );
    let out = archive_all(&f);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({"archived": [], "kept": []})
    );
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(!seen.contains("workspace archive"), "{seen}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

/// Replaces `from` in the fake paseo script.
fn patch_paseo(f: &Fixture, from: &str, to: &str) {
    let paseo = f.bin.join("paseo");
    let script = fs::read_to_string(&paseo).unwrap();
    assert!(script.contains(from), "{script}");
    fs::write(&paseo, script.replace(from, to)).unwrap();
}

fn decision(f: &Fixture, text: &[u8]) {
    let folder = f.home.join("jobs/sample/042-dark-mode");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("decision.md"), text).unwrap();
}

/// What one kept workspace starts from: a patch for the 042-dark-mode row, one for agent-1, and
/// any other change to the fixture.
type Kept = (&'static str, Value, Value, fn(&Fixture), &'static str);

#[test]
fn archive_all_keeps() {
    let none = || json!({});
    let same: fn(&Fixture) = |_| {};
    let rows: Vec<Kept> = vec![
        (
            "ls-fails",
            none(),
            none(),
            |f| fs::write(f.bin.join("agents.json"), "not json").unwrap(),
            "paseo ls failed",
        ),
        (
            "running",
            none(),
            json!({"status": "running"}),
            same,
            "agent agent-1 is running",
        ),
        (
            "asks",
            none(),
            none(),
            |f| patch_paseo(f, "\"PendingPermissions\": []", "\"PendingPermissions\": [{}]"),
            "agent agent-1 waits for an answer",
        ),
        (
            "asks-unknown",
            none(),
            none(),
            |f| patch_paseo(f, "\"PendingPermissions\": []", "\"Other\": []"),
            "agent agent-1 permission state unknown",
        ),
        (
            "stage",
            json!({"stage": "build"}),
            none(),
            same,
            "042-dark-mode is at build",
        ),
        (
            "parked",
            json!({"stage": "build", "needs_host": "host-b"}),
            none(),
            same,
            "042-dark-mode is at build",
        ),
        (
            "in-use",
            none(),
            none(),
            same,
            "workspace wks_0a1b still has open jobs: 043-other",
        ),
        (
            "needs",
            json!({"needs": "pick a color"}),
            none(),
            same,
            "042-dark-mode needs a person",
        ),
        (
            "close-out",
            json!({"github": {"close_out": {"due": "2026-11-24T00:00:00Z"}}}),
            none(),
            same,
            "042-dark-mode still owes its close-out",
        ),
        (
            "rollout",
            none(),
            none(),
            |f| {
                decision(
                    f,
                    b"APPROVE\n\n## Rollout\n\n| Host | Step | Result |\n| --- | --- | --- |\n| host-a | one | for a person, declined |\n| host-b | two | for a person |\n",
                )
            },
            "042-dark-mode has a rollout step for a person",
        ),
        (
            "decision",
            none(),
            none(),
            |f| decision(f, b"\xff"),
            "cannot read decision.md",
        ),
        (
            "waits-on",
            none(),
            json!({"waitingOn": 1}),
            same,
            "agent agent-1 waits on 1 task",
        ),
        (
            "background",
            none(),
            json!({"waitingOn": null, "backgroundWork": {"count": 2}}),
            same,
            "agent agent-1 waits on 2 tasks",
        ),
        (
            "active",
            none(),
            json!({"updatedAt": "2026-11-24T11:55:30.000Z"}),
            same,
            "agent agent-1 was active 4 minutes ago",
        ),
        (
            "activity-unknown",
            none(),
            json!({"updatedAt": "soon"}),
            same,
            "agent agent-1 last activity unknown",
        ),
        (
            "spaces-fail",
            none(),
            none(),
            |f| {
                let calls = f.tmp.join("paseo-calls");
                let second = format!(
                    "\"workspace ls\") [ \"$(grep -c 'workspace ls' {})\" -gt 1 ] && exit 1; cat",
                    calls.display()
                );
                patch_paseo(f, "\"workspace ls\") cat", &second);
            },
            "paseo workspace ls failed",
        ),
        (
            "shared",
            none(),
            none(),
            |f| {
                let mut local = space("wks_9z", &f.wt);
                local["isolation"] = json!("local");
                write_spaces(f, json!([space("wks_0a1b", &f.wt), local]));
            },
            "shares its folder with wks_9z",
        ),
        (
            "label",
            none(),
            none(),
            |f| serve_paseo(&f.bin, true, json!({"workspace": {"labels": ["poc"]}})),
            "workspace wks_0a1b is labeled poc",
        ),
        (
            "labels-unread",
            none(),
            none(),
            |f| fs::write(f.bin.join("status.json"), "not json").unwrap(),
            "workspace wks_0a1b labels unknown: paseo status failed",
        ),
        (
            "unpushed",
            none(),
            none(),
            |f| {
                git(&f.wt, &f.global, &["commit", "-q", "-am", "b"]);
            },
            "1 unpushed commit",
        ),
        (
            "git-fails",
            none(),
            none(),
            |f| {
                git(&f.wt, &f.global, &["config", "filter.a=b.clean", "x"]);
            },
            "git status failed: filter driver 'a=b' cannot be switched off",
        ),
        (
            "not-saved",
            none(),
            none(),
            |f| std::os::unix::fs::symlink(&f.tmp, f.home.join("backups")).unwrap(),
            "leftovers not saved: {home}/backups is a symlink or junction",
        ),
        (
            "refused",
            none(),
            none(),
            |f| {
                let blocked = format!("\"workspace archive\") echo '{BLOCKED}' >&2; exit 1 ;;");
                patch_paseo(f, "\"workspace archive\") : ;;", &blocked);
            },
            "paseo workspace archive wks_0a1b exit 1: Archive blocked: 1 agent is still running and will be stopped.; leftovers saved: {home}/backups/sample/042-dark-mode/20261124T120000Z.patch applies to {head}, scratch copied to {home}/backups/sample/042-dark-mode/20261124T120000Z-context",
        ),
        (
            "no-job",
            json!({"id": "041-gone"}),
            none(),
            same,
            "no job on the board",
        ),
        (
            "not-worktree",
            none(),
            none(),
            |f| {
                let mut local = space("wks_0a1b", &f.wt);
                local["isolation"] = json!("local");
                write_spaces(f, json!([local]));
            },
            "not a worktree workspace",
        ),
        (
            "bad-target",
            json!({"project": "../x"}),
            none(),
            same,
            "not a valid job target",
        ),
    ];
    for (name, row, agent, change, reason) in rows {
        let other = json!({"id": "043-other", "project": "sample", "stage": "build",
            "paseo": {"server": "srv_1", "agent": "agent-1"}});
        let more = if name == "in-use" {
            vec![other]
        } else {
            vec![]
        };
        let mut board = build_board(&more);
        board["jobs"][0]["stage"] = json!("merged");
        for (key, value) in row.as_object().unwrap() {
            board["jobs"][0][key] = value.clone();
        }
        let f = setup_board(&format!("keeps-{name}"), &board.to_string());
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
        paseo_agents(&f, json!([quiet_agent(agent)]));
        change(&f);
        let out = archive_all(&f);
        assert!(out.status.success(), "{name}: {out:?}");
        let got: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(got["archived"], json!([]), "{name}");
        let head = git(&f.wt, &f.global, &["rev-parse", "HEAD"]);
        let reason = reason
            .replace("{home}", f.home.to_str().unwrap())
            .replace("{head}", &head);
        assert_eq!(got["kept"][0]["workspace"], "wks_0a1b", "{name}");
        assert_eq!(got["kept"][0]["reason"], reason, "{name}");
        let job = match name {
            "no-job" => "042-dark-mode",
            "bad-target" => "../x/042-dark-mode",
            _ => "sample/042-dark-mode",
        };
        assert_eq!(got["kept"][0]["job"], job, "{name}");
        let seen = fs::read_to_string(&calls).unwrap();
        assert_eq!(
            seen.contains("workspace archive"),
            name == "refused",
            "{name}: {seen}"
        );
        fs::remove_dir_all(&f.tmp).unwrap();
    }
}

#[test]
fn archive_all_keeps_a_worktree_it_cannot_reset() {
    use std::os::unix::fs::PermissionsExt;
    let f = setup("all-not-reset");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    paseo_agents(&f, json!([quiet_agent(json!({}))]));
    let mode = |bits| fs::set_permissions(&f.wt, fs::Permissions::from_mode(bits)).unwrap();
    mode(0o555);
    let root = fs::write(f.wt.join("probe"), "").is_ok();
    let out = archive_all(&f);
    mode(0o755);
    if !root {
        let got: Value = serde_json::from_slice(&out.stdout).unwrap();
        let reason = got["kept"][0]["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("patch saved but not reset: "),
            "{reason}"
        );
        assert!(
            reason.contains("; leftovers saved: ") && reason.contains(".patch applies to "),
            "{reason}"
        );
        let seen = fs::read_to_string(&calls).unwrap();
        assert!(!seen.contains("workspace archive"), "{seen}");
    }
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_all_takes_no_other_argument() {
    let f = setup("all-usage");
    for args in [["--all", "--check"], ["sample/042-dark-mode", "--all"]] {
        let out = factory(&f, "")
            .arg("archive-workspace")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "usage: archive-workspace <project-slug>/<job-id> [--check] | --all\n"
        );
    }
    fs::remove_dir_all(&f.tmp).unwrap();
}

/// Paseo can refuse after the folder was cleared, so its untracked .context/ must survive somewhere.
#[test]
fn archive_all_keeps_a_copy_of_the_scratch() {
    use std::os::unix::fs::PermissionsExt;
    let f = setup("all-scratch");
    let calls = f.tmp.join("paseo-calls");
    let refuse = format!("echo '{BLOCKED}' >&2; exit 1");
    fake_paseo(&f.bin, &f.wt, &calls, &refuse, true, 0);
    paseo_agents(&f, json!([quiet_agent(json!({}))]));
    git(&f.wt, &f.global, &["reset", "-q", "--hard"]);
    fs::remove_file(f.wt.join("notes.txt")).unwrap();
    let secret = f.tmp.join("outside.txt");
    fs::write(&secret, "outside\n").unwrap();
    fs::create_dir(f.wt.join(".context/logs")).unwrap();
    fs::write(f.wt.join(".context/logs/a b.txt"), "log\n").unwrap();
    std::os::unix::fs::symlink(&secret, f.wt.join(".context/link")).unwrap();
    let out = archive_all(&f);
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    let copy = f
        .home
        .join("backups/sample/042-dark-mode/20261124T120000Z-context");
    assert_eq!(
        got["kept"][0]["reason"],
        format!(
            "paseo workspace archive wks_0a1b exit 1: {BLOCKED}; leftovers saved: scratch copied to {}",
            copy.display()
        )
    );
    assert!(!f.wt.join(".context").exists());
    let text = |path: &str| fs::read_to_string(copy.join(path)).unwrap();
    assert_eq!(text("scratch.md"), "scratch\n");
    assert_eq!(text("logs/a b.txt"), "log\n");
    assert_eq!(fs::read_link(copy.join("link")).unwrap(), secret);
    let mode = |path: &str| fs::metadata(copy.join(path)).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode("."), mode("logs"), mode("scratch.md")),
        (0o700, 0o700, 0o600)
    );
    fs::remove_dir_all(&f.tmp).unwrap();
}

/// A workspace folder that lost its .git file belongs, for git, to the repository above it.
#[test]
fn archive_all_keeps_a_folder_that_is_not_its_own_worktree() {
    let mut f = setup("all-parent");
    let parent = f.tmp.join("parent");
    let run = |dir: &Path, args: &[&str]| git(dir, &f.global, args);
    let remote = f.tmp.join("parent.git");
    run(&f.tmp, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    run(
        &f.tmp,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            parent.to_str().unwrap(),
        ],
    );
    fs::write(parent.join("a.txt"), "a\n").unwrap();
    run(&parent, &["add", "a.txt"]);
    run(&parent, &["commit", "-q", "-m", "a"]);
    run(&parent, &["push", "-q", "-u", "origin", "HEAD"]);
    fs::write(parent.join("a.txt"), "parent work in progress\n").unwrap();
    let wt = parent.join("factory-042-dark-mode");
    fs::rename(&f.wt, &wt).unwrap();
    fs::remove_dir_all(wt.join(".git")).unwrap();
    f.wt = wt;
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    paseo_agents(&f, json!([quiet_agent(json!({}))]));
    let before = git(&parent, &f.global, &["status", "--porcelain"]);
    let out = archive_all(&f);
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        fs::read_to_string(parent.join("a.txt")).unwrap(),
        "parent work in progress\n",
        "{got}"
    );
    assert_eq!(
        git(&parent, &f.global, &["status", "--porcelain"]),
        before,
        "nothing was staged"
    );
    assert!(f.wt.join("notes.txt").exists());
    assert_eq!(got["kept"][0]["reason"], "not the root of its own worktree");
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(!seen.contains("workspace archive"), "{seen}");
    fs::remove_dir_all(&f.tmp).unwrap();
}

/// A failed patch clears nothing, so each later sweep would leave one more copy of .context/.
#[test]
fn archive_all_keeps_no_scratch_copy_when_the_patch_fails() {
    let f = setup("all-patch-fails");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
    paseo_agents(&f, json!([quiet_agent(json!({}))]));
    fs::write(f.wt.join(".git/index.lock"), "").unwrap();
    let out = archive_all(&f);
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    let reason = got["kept"][0]["reason"].as_str().unwrap();
    assert!(reason.starts_with("leftovers not saved: "), "{reason}");
    assert!(f.wt.join(".context/scratch.md").exists());
    let backups = f.home.join("backups/sample/042-dark-mode");
    assert_eq!(fs::read_dir(backups).unwrap().count(), 0);
    fs::remove_dir_all(&f.tmp).unwrap();
}

/// Pickup sweeps every 30 minutes, so a folder git cannot clear must not gain a backup each time.
#[test]
fn archive_all_keeps_one_backup_of_leftovers_it_cannot_clear() {
    use std::os::unix::fs::PermissionsExt;
    for (name, folder, kind, error) in [
        (
            "scratch",
            ".context/locked",
            "-context",
            "scratch not removed: ",
        ),
        ("patch", "locked", ".patch", "patch saved but not reset: "),
    ] {
        let f = setup(&format!("all-repeat-{name}"));
        let calls = f.tmp.join("paseo-calls");
        fake_paseo(&f.bin, &f.wt, &calls, ":", true, 0);
        paseo_agents(&f, json!([quiet_agent(json!({}))]));
        git(&f.wt, &f.global, &["reset", "-q", "--hard"]);
        git(&f.wt, &f.global, &["clean", "-fdq"]);
        let locked = f.wt.join(folder);
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("a.txt"), "one\n").unwrap();
        std::os::unix::fs::symlink("a.txt", locked.join("link")).unwrap();
        let mode = |bits| fs::set_permissions(&locked, fs::Permissions::from_mode(bits)).unwrap();
        mode(0o555);
        let root = fs::write(locked.join("probe"), "").is_ok();
        let backups = f.home.join("backups/sample/042-dark-mode");
        let sweep = |now: &str, named: &str, count: usize| {
            let out = archive_all_at(&f, now);
            let got: Value = serde_json::from_slice(&out.stdout).unwrap();
            let reason = got["kept"][0]["reason"].as_str().unwrap();
            assert!(reason.starts_with(error), "{reason}");
            let path = backups.join(format!("{named}{kind}"));
            assert!(reason.contains(path.to_str().unwrap()), "{reason}");
            assert!(path.exists());
            assert_eq!(fs::read_dir(&backups).unwrap().count(), count, "{reason}");
        };
        if !root {
            sweep("1795521600", "20261124T120000Z", 1);
            sweep("1795523400", "20261124T120000Z", 1);
            fs::write(locked.join("a.txt"), "two\n").unwrap();
            sweep("1795525200", "20261124T130000Z", 2);
            sweep("1795527000", "20261124T130000Z", 2);
        }
        mode(0o755);
        fs::remove_dir_all(&f.tmp).unwrap();
    }
}

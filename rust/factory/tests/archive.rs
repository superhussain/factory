#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use tungstenite::{Message, WebSocket};

const BOARD: &str = r#"{"updated":"2026-11-01T00:00:00Z","jobs":[{"id":"042-dark-mode","project":"sample","stage":"merged"}]}"#;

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
    let tmp = std::env::temp_dir().join(format!("factory-archive-{name}-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let tmp = fs::canonicalize(&tmp).unwrap();
    let global = tmp.join("gitconfig");
    fs::write(&global, "").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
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
            let reply = format!(
                "HTTP/1.1 200 OK\r\nETag: \"1\"\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{BOARD}",
                BOARD.len()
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

/// A fake paseo that logs every call to `calls`. `archive` is the shell body run for `workspace archive`.
fn fake_paseo(bin: &Path, wt: &Path, calls: &Path, archive: &str, archived: bool, agent_code: i32) {
    use std::os::unix::fs::PermissionsExt;
    let paseo = bin.join("paseo");
    let wt_text = wt.to_str().unwrap();
    let calls = calls.to_str().unwrap();
    let status = bin.join("status.json");
    let status = status.to_str().unwrap();
    fs::write(
        &paseo,
        format!(
            "#!/bin/sh\n[ \"$1\" = --home ] && shift 2\necho \"$*\" >> {calls}\ncase \"$1 $2\" in\n\
             \"status --json\") cat {status} ;;\n\
             \"inspect \"*) echo '{{\"Cwd\": \"{wt_text}\", \"Archived\": {archived}}}' ;;\n\
             \"workspace ls\") echo '[{{\"workspaceId\": \"wks_0a1b\", \"cwd\": \"{wt_text}\", \"isolation\": \"worktree\"}}]' ;;\n\
             \"workspace archive\") {archive} ;;\n\
             \"archive \"*) exit {agent_code} ;;\n\
             *) exit 1 ;;\nesac\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&paseo, fs::Permissions::from_mode(0o755)).unwrap();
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

fn archive_workspace(f: &Fixture) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_factory"))
        .arg("--home")
        .arg(&f.home)
        .args(["archive-workspace", "sample/042-dark-mode"])
        .env("PATH", &f.path)
        .env("PASEO_HOME", &f.paseo_home)
        .env("PASEO_AGENT_ID", "agent-1")
        .env("GIT_CONFIG_GLOBAL", &f.global)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("FACTORY_SESSION")
        .env_remove("FACTORY_ACCESS_CLIENT_ID")
        .env_remove("FACTORY_ACCESS_CLIENT_SECRET")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

fn archive_finish(f: &Fixture, job: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_factory"))
        .arg("--home")
        .arg(&f.home)
        .args(["archive-finish"])
        .arg(f.bin.join("paseo"))
        .args(["wks_0a1b", "agent-1", job])
        .env("PASEO_HOME", &f.paseo_home)
        .env("FACTORY_PARITY_NOW", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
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

    wait_for(&calls, "workspace archive wks_0a1b");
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
    wait_for(&calls, "workspace archive wks_0a1b");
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
fn archive_finish_archives_agent_left() {
    let f = setup("agent-left");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, ":", false, 0);
    let out = archive_finish(&f, "sample/042-dark-mode");
    assert!(out.status.success(), "{out:?}");
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(seen.contains("archive agent-1 --force"), "{seen}");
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
        "1970-01-01T00:00:00Z sample/042-dark-mode workspace wks_0a1b archived, but agent archive failed: paseo archive agent-1 exit 3\n"
    );
    fs::remove_dir_all(&f.tmp).unwrap();
}

#[test]
fn archive_finish_reports_workspace_archive_failure() {
    let f = setup("workspace-fails");
    let calls = f.tmp.join("paseo-calls");
    fake_paseo(&f.bin, &f.wt, &calls, "exit 4", false, 0);
    let out = archive_finish(&f, "sample/042-dark-mode");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        err,
        "1970-01-01T00:00:00Z sample/042-dark-mode paseo workspace archive wks_0a1b exit 4\n"
    );
    let seen = fs::read_to_string(&calls).unwrap();
    assert!(!seen.contains("inspect"), "{seen}");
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

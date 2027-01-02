use std::fs;

fn raw(path: &str) -> String {
    fs::read_to_string(format!(
        "{}/../../skills/factory/{path}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn read(path: &str) -> String {
    raw(path).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn skill_uses_watch() {
    let skill = read("SKILL.md");
    assert!(skill.contains(
        "start `\"$RUNTIME\" watch \"$SLUG/<id>\" <artifact>...` once, with the Bash tool's `run_in_background` and its timeout at 7200000 ms"
    ));
    assert!(skill.contains("Run one watch per stage."));
    assert!(skill.contains(
        "run the watch in the foreground with `--timeout 540` and the Bash tool timeout at 600000 ms"
    ));
    assert!(skill.contains("`status: timeout`"));
    assert!(skill.contains("`status: malformed`"));
    assert!(skill.contains("`watch` and `wait` print those first lines."));
    let babysit = read("references/commands/babysit.md");
    assert!(!babysit.contains("--wait 540"));
    assert!(babysit.contains("watch \"$SLUG/<id>\" --pr"));
    assert!(!babysit.contains("Run every watch with the Bash tool timeout at 600000 ms."));
    assert!(babysit.contains(
        "Start every watch as `\"$RUNTIME\" watch \"$SLUG/<id>\" --pr` once, with the Bash tool's `run_in_background` and its timeout at 7200000 ms"
    ));
    assert!(babysit.contains("On `status: timeout`, start it again."));
    assert!(babysit.contains("run `tail -n 4 <output file>` once"));
    assert!(babysit.contains("Time inside a watch does not count toward the 10 minutes."));
}

/// Run `watch` on a job with no spec.md, which lands 3 s in, with --timeout 1. The board says the
/// job exists, and `pinned` sets the parity harness's clock.
#[cfg(unix)]
fn short_watch(name: &str, pinned: bool) -> (String, String) {
    use std::io::{Read, Write};
    let home = std::env::temp_dir().join(format!("factory-watch-{name}-{}", std::process::id()));
    let job = home.join("jobs/sample/043-empty");
    fs::create_dir_all(&job).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let body = r#"{"updated": "", "jobs": [{"id": "043-empty", "project": "sample", "stage": "spec"}]}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    fs::write(
        home.join("config.md"),
        format!("---\napi_url: http://127.0.0.1:{port}\ndevice: demo\n---\n"),
    )
    .unwrap();
    fs::write(
        home.join(".env"),
        "FACTORY_ACCESS_CLIENT_ID=demo\nFACTORY_ACCESS_CLIENT_SECRET=demo\n",
    )
    .unwrap();
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_factory"));
    cmd.arg("--home")
        .arg(&home)
        .args(["watch", "sample/043-empty", "spec.md", "--timeout", "1"])
        .env_remove("FACTORY_SESSION")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .env_remove("FACTORY_PARITY_NOW");
    if pinned {
        cmd.env("FACTORY_PARITY_NOW", "1798120920");
    }
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        fs::write(job.join("spec.md"), "# Spec: sample export\n").unwrap();
    });
    let out = cmd.output().unwrap();
    writer.join().unwrap();
    fs::remove_dir_all(home).unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[cfg(unix)]
#[test]
fn short_watch_waits_for_the_file() {
    let (stdout, stderr) = short_watch("lands", false);
    assert!(
        stdout.ends_with("status: files sample/043-empty spec.md=ok\n"),
        "{stdout}"
    );
    assert_eq!(stderr, "factory: this watch runs up to 540 s instead of 1 s, because short waits only add turns. It still ends early when there is a result. Give the Bash tool a timeout of 600000 ms.\n");
}

#[cfg(unix)]
#[test]
fn pinned_clock_keeps_a_short_watch() {
    let (stdout, stderr) = short_watch("pinned", true);
    assert!(
        stdout.ends_with("status: timeout sample/043-empty spec.md=pending\n"),
        "{stdout}"
    );
    assert_eq!(stderr, "");
}

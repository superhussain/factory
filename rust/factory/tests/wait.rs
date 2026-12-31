use std::fs;

fn skill() -> String {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../skills/factory/SKILL.md"
    ))
    .unwrap();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn skill_uses_wait() {
    let skill = skill();
    let ban = "Never poll for job files with `until` or `while` loops, `sleep`, file mtimes, quiet windows, Monitor or a task's output file.";
    assert!(skill.contains(ban));
    assert!(skill.contains(
        "`\"$RUNTIME\" wait \"$SLUG/<id>\" <artifact>...` once, with the Bash tool timeout at 600000 ms."
    ));
    assert!(skill.contains("`watch` and `wait` print those first lines."));
    let rest = skill.replace(ban, "");
    for polling in ["until [", "stat -c", "quiet"] {
        assert!(!rest.contains(polling), "{polling}");
    }
}

#[test]
fn skill_waits_on_notifications() {
    let skill = skill();
    assert!(skill.contains(
        "Never call `TaskOutput`, tail its output file or loop on `date` while it runs."
    ));
    assert!(skill.contains(
        "Run any command that loops over several jobs, or blocks on CI or a merge, with the Bash tool's `run_in_background`."
    ));
}

#[test]
fn skill_waits_on_agents_and_prs() {
    let skill = skill();
    assert!(skill.contains(
        "For a Paseo worker, add `--agent <agent-id>`, the id `agent record` took, so the watch also ends with `status: agent` once that worker stops. Then read its file, and resume or redispatch it when the file is missing. Never loop on `paseo ls`."
    ));
    assert!(skill.contains(
        "Wait for a PR with `watch \"$SLUG/<id>\" --pr`, never a loop over `gh` or `pr-state`."
    ));
}

#[test]
fn skill_has_wait_table() {
    let skill = skill();
    assert!(skill.contains("## Waiting"));
    assert!(skill.contains("| A PR | `watch \"$SLUG/<id>\" --pr` |"));
    assert!(skill.contains("run `tail -n 3 <output file>` once"));
    assert!(skill.contains("`poll-nudge` adds a reminder"));
}

#[test]
fn skill_waits_on_a_condition() {
    assert!(skill().contains("| [Any other condition](references/execution.md) | `wait \"$SLUG/<id>\" --until '<command>'` |"));
    let execution = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../skills/factory/references/execution.md"
    ))
    .unwrap();
    let execution = execution.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(execution.contains("## Waiting on a condition"));
    assert!(execution.contains("Never write a loop of `sleep` and `hold`."));
    assert!(execution.contains("Never use it to run a command that was denied."));
    assert!(execution.contains("Exit 12 means the same command timed out before for this job."));
}

#[cfg(unix)]
#[test]
fn beside_a_watch_exits_11() {
    use std::os::unix::fs::DirBuilderExt;
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("factory-beside-watch-{}", std::process::id()));
    let temp = root.join("factory-sample-043-empty");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&temp)
        .unwrap();
    // The hash is for the session id s-demo-1.
    let lock = fs::File::create(temp.join("watch-spec.md-6462fd70202e.lock")).unwrap();
    lock.lock_shared().unwrap();
    let wait = |var: &str, session: &str| {
        Command::new(env!("CARGO_BIN_EXE_factory"))
            .arg("--home")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/parity/homes/wait"
            ))
            .args(["wait", "sample/043-empty", "spec.md", "--timeout", "0"])
            .env("TMPDIR", &root)
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env_remove("FACTORY_SESSION")
            .env(var, session)
            .output()
            .unwrap()
    };
    let out = wait("CLAUDE_CODE_SESSION_ID", "s-demo-1");
    assert_eq!(out.status.code(), Some(11));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "factory: this session's running watch already covers spec.md. Stop here: do not wait again, and end your turn if no other work is ready. The watch's completion notification wakes this session.\n"
    );
    assert_eq!(wait("FACTORY_SESSION", "s-demo-1").status.code(), Some(11));
    assert_eq!(
        wait("CLAUDE_CODE_SESSION_ID", "s-demo-2").status.code(),
        Some(3)
    );
    drop(lock);
    assert_eq!(
        wait("CLAUDE_CODE_SESSION_ID", "s-demo-1").status.code(),
        Some(3)
    );
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn wait_guard_beside_a_watch() {
    use std::io::Write;
    use std::os::unix::fs::DirBuilderExt;
    use std::process::{Command, Stdio};
    let root = std::env::temp_dir().join(format!("factory-wait-guard-{}", std::process::id()));
    let temp = root.join("factory-sample-042-sample-export");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&temp)
        .unwrap();
    // The hash is for the session id s-demo-1.
    let mut lock = fs::File::create(temp.join("watch-build.md-6462fd70202e.lock")).unwrap();
    lock.write_all(b"sample/042-sample-export build.md\n")
        .unwrap();
    lock.lock_shared().unwrap();
    let guard = |command: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_factory"))
            .arg("wait-guard")
            .env("TMPDIR", &root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let event = serde_json::json!({"session_id": "s-demo-1", "tool_name": "Bash", "tool_input": {"command": command}});
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(event.to_string().as_bytes()).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8(out.stdout).unwrap()
    };
    let example = r#"timeout 50 tail --pid=$(pgrep -f "factory watch sample/042-sample-export build.md") -f /dev/null"#;
    let mut watch = Command::new("sh")
        .args(["-c", "read _"])
        .arg("factory watch sample/042-sample-export build.md")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let denied = "{\"hookSpecificOutput\":{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"factory: this session's watch on sample/042-sample-export build.md, started less than a minute ago, is still running. Do not wait on it or check its progress again. Do other ready work, or end your turn. The watch's completion notification wakes this session.\"}}\n";
    // The last two name the watch only through its command line in the process list.
    let by_pid = format!("tail --pid={} -f /dev/null", watch.id());
    for command in [example, "pidwait -f 'factory watch sample/042'", &by_pid] {
        assert_eq!(guard(command), denied, "{command}");
    }
    drop(lock);
    assert_eq!(guard(example), "");
    watch.kill().unwrap();
    watch.wait().unwrap();
    fs::remove_dir_all(&root).unwrap();
}

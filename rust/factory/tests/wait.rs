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
fn outer_timeout_exits_11() {
    use std::os::unix::fs::DirBuilderExt;
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("factory-outer-timeout-{}", std::process::id()));
    let temp = root.join("factory-sample-043-empty");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&temp)
        .unwrap();
    let lock = fs::File::create(temp.join("watch-spec.md.lock")).unwrap();
    lock.lock_shared().unwrap();
    let wait = |extra: &[&str]| {
        Command::new("timeout")
            .args(["5", env!("CARGO_BIN_EXE_factory"), "--home"])
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/parity/homes/wait"
            ))
            .args(["wait", "sample/043-empty", "spec.md"])
            .args(extra)
            .env("TMPDIR", &root)
            .output()
    };
    let out = match wait(&[]) {
        // A stock Mac has no `timeout`.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::remove_dir_all(&root).unwrap();
            return;
        }
        out => out.unwrap(),
    };
    assert_eq!(out.status.code(), Some(11));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "factory: a running watch already covers spec.md, and the outer timeout would cut this wait short. Stop here: end your turn with no other call. That watch wakes this session when it ends.\n"
    );
    drop(lock);
    let out = wait(&["--timeout", "0"]).unwrap();
    assert_eq!(out.status.code(), Some(3));
    fs::remove_dir_all(&root).unwrap();
}

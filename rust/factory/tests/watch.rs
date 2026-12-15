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
    assert!(skill.contains("Run one watch per stage, never a second while one runs."));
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

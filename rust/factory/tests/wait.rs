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

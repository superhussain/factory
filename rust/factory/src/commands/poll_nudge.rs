//! poll-nudge: a PostToolUse hook that reminds a session not to poll background task output.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use serde_json::{json, Value};

use crate::cli::Call;
use crate::commands::retro::polled_output;
use crate::shared::exit::Res;
use crate::shared::fs::{read_text, write_atomic};
use crate::shared::home::factory_home;

const POLL_NUDGE: &str = "factory: you read this background task's output again. Do not poll it. Wait for its completion notification, then read the output once. Wait for a job file with watch, a Paseo worker with watch --agent, a review round with round-wait, and a PR with watch --pr. With no job, use factory wait --pr, wait --commit or wait --agent.";
const TASK_OUTPUT_NUDGE: &str = "factory: you called TaskOutput on a background task. Do not poll it. Wait for its completion notification, then read the output once. Wait for a job file with watch, a Paseo worker with watch --agent, a review round with round-wait, and a PR with watch --pr. With no job, use factory wait --pr, wait --commit or wait --agent.";

/// Reads one hook event from stdin and prints the nudge JSON when the call polls task output. Never fails.
pub fn poll_nudge(_call: &Call) -> Res<()> {
    let mut input = Vec::new();
    if io::stdin().take(1 << 20).read_to_end(&mut input).is_ok() {
        if let Ok(home) = factory_home() {
            if let Some(text) = nudges(&home, &input) {
                let out = json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": text}});
                println!("{out}");
            }
        }
    }
    Ok(())
}

fn nudges(home: &Path, input: &[u8]) -> Option<&'static str> {
    let Ok(event) = serde_json::from_slice::<Value>(input) else {
        return None;
    };
    let session = event["session_id"].as_str()?;
    if session.is_empty()
        || session.len() > 128
        || !session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    match poll_key(&event) {
        Some(key) if key == "TaskOutput" => Some(TASK_OUTPUT_NUDGE),
        Some(key) => seen_before(home, session, &key).then_some(POLL_NUDGE),
        None => None,
    }
}

/// The task output a tool call reads, or `TaskOutput` for that tool.
fn poll_key(event: &Value) -> Option<String> {
    let text = match event["tool_name"].as_str()? {
        "TaskOutput" => return Some("TaskOutput".to_string()),
        "Bash" => event["tool_input"]["command"].as_str()?,
        "Read" => event["tool_input"]["file_path"].as_str()?,
        _ => return None,
    };
    polled_output(text)
}

/// Whether this session read key before. Records key when it did not. IO errors count as false.
fn seen_before(home: &Path, session: &str, key: &str) -> bool {
    let dir = home.join("poll-nudge");
    let path = dir.join(format!("{session}.txt"));
    let text = read_text(&path).unwrap_or_default();
    if text.lines().any(|line| line == key) {
        return true;
    }
    let _ = fs::create_dir_all(&dir)
        .and_then(|_| write_atomic(&path, format!("{text}{key}\n").as_bytes()));
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;

    fn read(tool: &str, field: &str, value: &str) -> Vec<u8> {
        json!({"session_id": "s-demo-1", "tool_name": tool, "tool_input": {field: value}})
            .to_string()
            .into_bytes()
    }

    #[test]
    fn poll_nudge_second_read_nudges() {
        let home = temp_dir("poll-nudge-second");
        let path = "/tmp/claude-1000/p/s-demo-1/tasks/b7k2.output";
        assert_eq!(nudges(&home, &read("Read", "file_path", path)), None);
        let state = read_text(&home.join("poll-nudge/s-demo-1.txt")).unwrap();
        assert_eq!(state, "/tasks/b7k2.output\n");
        assert_eq!(
            nudges(&home, &read("Bash", "command", &format!("tail {path}"))),
            Some(POLL_NUDGE)
        );
        assert_eq!(
            read_text(&home.join("poll-nudge/s-demo-1.txt")).unwrap(),
            state
        );
    }

    #[test]
    fn followed_output_is_not_a_poll() {
        let home = temp_dir("poll-nudge-followed");
        let path = "/tmp/claude-1000/p/s-demo-1/tasks/b7k2.output";
        let watch = format!("factory watch sample/042-sample-export build.md --output {path}");
        for _ in 0..2 {
            assert_eq!(nudges(&home, &read("Bash", "command", &watch)), None);
        }
        assert!(!home.join("poll-nudge").exists());
        let tail = read("Bash", "command", &format!("tail {path}"));
        assert_eq!(nudges(&home, &tail), None);
        assert_eq!(nudges(&home, &tail), Some(POLL_NUDGE));
    }

    #[test]
    fn poll_nudge_task_output_says_called() {
        let home = temp_dir("poll-nudge-task-output");
        let event = json!({"session_id": "s-demo-1", "tool_name": "TaskOutput", "tool_input": {}});
        assert_eq!(
            nudges(&home, event.to_string().as_bytes()),
            Some(TASK_OUTPUT_NUDGE)
        );
        assert!(!TASK_OUTPUT_NUDGE.contains("again"));
        assert!(!home.join("poll-nudge").exists());
    }

    #[test]
    fn poll_nudge_ignores_bad_input() {
        let home = temp_dir("poll-nudge-bad");
        let path = "/tasks/b7k2.output";
        assert_eq!(nudges(&home, b"nope"), None);
        for session in ["", "../x", "s demo", &"a".repeat(129)] {
            let event = json!({"session_id": session, "tool_name": "Read", "tool_input": {"file_path": path}});
            assert_eq!(nudges(&home, event.to_string().as_bytes()), None);
            assert_eq!(nudges(&home, event.to_string().as_bytes()), None);
        }
        assert!(!home.join("poll-nudge").exists());
        assert_eq!(
            nudges(&home, &read("Read", "file_path", "/tmp/notes.txt")),
            None
        );
        assert_eq!(
            nudges(&home, &read("Read", "file_path", "/tmp/notes.txt")),
            None
        );
    }

    #[test]
    fn poll_nudge_unwritable_home_never_nudges() {
        let home = temp_dir("poll-nudge-file").join("not-a-dir");
        fs::write(&home, "").unwrap();
        let event = read("Read", "file_path", "/tasks/b7k2.output");
        assert_eq!(nudges(&home, &event), None);
        assert_eq!(nudges(&home, &event), None);
    }
}

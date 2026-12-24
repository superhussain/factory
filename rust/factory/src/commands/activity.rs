//! The `activity:` line a wait prints at its timeout: when the agent last did something, the last
//! tool it called, and the commits its worktree gained.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use crate::shared::proc::{git, paseo_run};
use crate::shared::py::printable_line;
use crate::shared::time::{format_stamp, parse_stamp};

const TAIL_BYTES: u64 = 4 * 1024 * 1024;

/// One reading of an agent: the epoch second it was last active, and its last tool.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Agent {
    pub at: Option<i64>,
    pub tool: Option<String>,
}

/// The agent whose transcript is the file at path, or behind the link there.
pub(crate) fn output_activity(path: &Path) -> Agent {
    let Some(meta) = fs::metadata(path).ok().filter(|m| m.is_file()) else {
        return Agent::default();
    };
    let at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64);
    let tool = tail(path).ok().and_then(|text| last_output_tool(&text));
    Agent { at, tool }
}

fn tail(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL_BYTES)))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn last_output_tool(text: &str) -> Option<String> {
    text.lines().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        if entry["type"] != "assistant" {
            return None;
        }
        let blocks = entry["message"]["content"].as_array()?;
        let call = blocks.iter().rev().find(|b| b["type"] == "tool_use")?;
        Some(call["name"].as_str().and_then(tool_name))
    })?
}

/// The epoch second of `updatedAt` in a `paseo ls` row.
pub(crate) fn updated_at(row: Option<&Value>) -> Option<i64> {
    let stamp = row?["updatedAt"].as_str()?.get(..19)?;
    parse_stamp(&format!("{stamp}Z"))
}

/// The last tool this host's Paseo agent id called.
pub(crate) fn paseo_tool(id: &str) -> Option<String> {
    let (code, out) = paseo_run(&["logs", id, "--filter", "tools", "--tail", "20", "--json"]);
    (code == 0).then(|| last_paseo_tool(&out)).flatten()
}

fn last_paseo_tool(text: &str) -> Option<String> {
    let log: Value = serde_json::from_str(text).ok()?;
    let call = log["items"]
        .as_array()?
        .iter()
        .rev()
        .find(|i| i["type"] == "tool_call" && i["metadata"]["synthetic"] != true)?;
    tool_name(call["name"].as_str()?)
}

/// name when it is safe to print, so no other transcript text can stand in for it.
fn tool_name(name: &str) -> Option<String> {
    let plain = (1..=80).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'));
    plain.then(|| name.to_string())
}

/// The job's worktree and the commit it is on.
pub(crate) fn worktree_head(home: &Path, slug: &str, id: &str) -> Option<(PathBuf, String)> {
    let wt = home.join("worktrees").join(slug).join(id);
    if !wt.join(".git").exists() {
        return None;
    }
    let head = git(&wt, &["rev-parse", "HEAD"]);
    (!head.is_empty()).then_some((wt, head))
}

/// How many first-parent commits start's worktree gained, and the newest as `<sha> <subject>`.
pub(crate) fn new_commits(start: &(PathBuf, String)) -> Option<(u64, String)> {
    let (wt, head) = start;
    let range = format!("{head}..HEAD");
    let count = git(wt, &["rev-list", "--count", "--first-parent", &range])
        .parse()
        .ok()?;
    let latest = if count == 0 {
        String::new()
    } else {
        printable_line(&git(wt, &["log", "-1", "--format=%h %s"]), 100).replace('"', "'")
    };
    Some((count, latest))
}

/// The `activity:` line at epoch second now, or None with nothing to report.
pub(crate) fn activity_line(
    agent: Option<&Agent>,
    commits: Option<&(u64, String)>,
    now: i64,
) -> Option<String> {
    if agent.is_none() && commits.is_none() {
        return None;
    }
    let unknown = || "unknown".to_string();
    let mut line = "activity:".to_string();
    if let Some(Agent { at, tool }) = agent {
        line += &format!(
            " last_activity={} quiet={} last_tool={}",
            at.map_or_else(unknown, format_stamp),
            at.map_or_else(unknown, |at| format!("{}s", (now - at).max(0))),
            tool.as_deref().unwrap_or("unknown")
        );
    }
    if let Some((count, latest)) = commits {
        line += &format!(" new_commits={count}");
        if *count > 0 {
            line += &format!(" latest=\"{latest}\"");
        }
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use serde_json::json;

    fn assistant(blocks: Value) -> String {
        json!({"type": "assistant", "message": {"content": blocks}}).to_string() + "\n"
    }

    fn call(name: &str) -> Value {
        json!({"type": "tool_use", "name": name, "input": {"command": "MARKER"}})
    }

    #[test]
    fn output_activity_reads_the_last_tool() {
        let dir = temp_dir("activity-last-tool");
        let path = dir.join("a1.output");
        let user = json!({"type": "user", "message": {"content": [call("Edit")]}});
        fs::write(
            &path,
            assistant(json!([call("Read")]))
                + &assistant(
                    json!([{"type": "text", "text": "MARKER"}, call("Grep"), call("Bash")]),
                )
                + &assistant(json!([{"type": "text", "text": "MARKER"}]))
                + &format!("{user}\nMARKER not json\n{{\"type\": \"assis"),
        )
        .unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_798_120_880))
            .unwrap();
        let agent = output_activity(&path);
        assert_eq!(
            (agent.at, agent.tool.as_deref()),
            (Some(1_798_120_880), Some("Bash"))
        );
        let line = activity_line(Some(&agent), None, 1_798_120_920).unwrap();
        assert_eq!(
            line,
            "activity: last_activity=2026-12-24T14:01:20Z quiet=40s last_tool=Bash"
        );
        assert!(!line.contains("MARKER"));
        #[cfg(unix)]
        {
            let link = dir.join("link.output");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert_eq!(output_activity(&link), agent);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn output_activity_without_a_tool_is_unknown() {
        let dir = temp_dir("activity-unknown");
        for path in [dir.join("missing.output"), dir.clone()] {
            let agent = output_activity(&path);
            assert_eq!(agent, Agent::default());
            assert_eq!(
                activity_line(Some(&agent), None, 0).unwrap(),
                "activity: last_activity=unknown quiet=unknown last_tool=unknown"
            );
        }
        let path = dir.join("a1.output");
        for text in [
            String::new(),
            assistant(json!([{"type": "text", "text": "hi"}])),
            assistant(json!([call("MARKER with spaces")])),
            assistant(json!([call(&"a".repeat(81))])),
        ] {
            fs::write(&path, text).unwrap();
            let agent = output_activity(&path);
            assert!(agent.at.is_some());
            assert_eq!(agent.tool, None);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn output_activity_reads_only_the_tail() {
        let dir = temp_dir("activity-tail");
        let path = dir.join("a1.output");
        let filler = |bytes: u64| "x".repeat(bytes as usize - 1) + "\n";
        let old = assistant(json!([call("Read")]));
        fs::write(&path, old.clone() + &filler(TAIL_BYTES)).unwrap();
        assert_eq!(output_activity(&path).tool, None);
        fs::write(
            &path,
            filler(TAIL_BYTES) + &old + &filler(TAIL_BYTES - old.len() as u64),
        )
        .unwrap();
        assert_eq!(output_activity(&path).tool.as_deref(), Some("Read"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn paseo_activity_reads_updated_at() {
        let at = |v: Value| updated_at(Some(&json!({"id": "agent-1", "updatedAt": v})));
        assert_eq!(at(json!("2026-12-24T14:01:20.123Z")), Some(1_798_120_880));
        assert_eq!(at(json!("2026-12-24T14:01:20Z")), Some(1_798_120_880));
        assert_eq!(at(json!("soon")), None);
        assert_eq!(at(Value::Null), None);
        assert_eq!(updated_at(None), None);
    }

    #[test]
    fn paseo_activity_skips_synthetic_calls() {
        let log = |items: Value| json!({"agentId": "agent-1", "items": items}).to_string();
        let bash = json!({"type": "tool_call", "name": "Bash", "metadata": {}});
        let note = json!({"type": "tool_call", "name": "task_notification", "metadata": {"synthetic": true}});
        let text = json!({"type": "text", "name": "MARKER"});
        let read = json!({"type": "tool_call", "name": "Read"});
        assert_eq!(
            last_paseo_tool(&log(json!([read, bash, note, text]))).as_deref(),
            Some("Bash")
        );
        assert_eq!(last_paseo_tool(&log(json!([note]))), None);
        assert_eq!(last_paseo_tool("not json"), None);
    }

    fn commit(wt: &Path, message: &str) {
        git(wt, &["commit", "-q", "--allow-empty", "-m", message]);
    }

    #[test]
    fn new_commits_counts_first_parent_commits() {
        let home = temp_dir("activity-commits");
        let wt = home.join("worktrees/sample/042-sample-export");
        fs::create_dir_all(&wt).unwrap();
        assert_eq!(worktree_head(&home, "sample", "042-sample-export"), None);
        git(&wt, &["init", "-q", "-b", "main"]);
        git(&wt, &["config", "user.name", "Sample"]);
        git(&wt, &["config", "user.email", "sample@example.test"]);
        assert_eq!(worktree_head(&home, "sample", "042-sample-export"), None);
        commit(&wt, "Start");
        let start = worktree_head(&home, "sample", "042-sample-export").unwrap();
        let none = new_commits(&start).unwrap();
        assert_eq!(
            activity_line(None, Some(&none), 0).unwrap(),
            "activity: new_commits=0"
        );
        git(&wt, &["checkout", "-q", "-b", "side"]);
        commit(&wt, "Side one");
        commit(&wt, "Side two");
        git(&wt, &["checkout", "-q", "main"]);
        commit(&wt, "Add the export route");
        git(
            &wt,
            &["merge", "-q", "--no-ff", "-m", "Merge \"side\"", "side"],
        );
        let sha = git(&wt, &["rev-parse", "--short", "HEAD"]);
        let two = new_commits(&start).unwrap();
        assert_eq!(
            activity_line(None, Some(&two), 0).unwrap(),
            format!("activity: new_commits=2 latest=\"{sha} Merge 'side'\"")
        );
        assert_eq!(activity_line(None, None, 0), None);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn output_activity_quiet_is_never_negative() {
        let agent = Agent {
            at: Some(100),
            tool: None,
        };
        assert_eq!(
            activity_line(Some(&agent), None, 40).unwrap(),
            "activity: last_activity=1970-01-01T00:01:40Z quiet=0s last_tool=unknown"
        );
    }
}

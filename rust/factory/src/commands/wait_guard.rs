//! wait-guard: a PreToolUse hook that refuses a foreground Bash call waiting on this session's own watch.

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::cli::Call;
use crate::commands::wait::{artifact_name, watch_lock};
use crate::shared::exit::Res;
use crate::shared::fs::{is_link, temp_root};
use crate::shared::proc;
use crate::shared::project::sha;
use crate::shared::pyre::{Flags, Pattern};

static SESSION: Pattern = Pattern::new("[A-Za-z0-9-]{1,128}", Flags::NONE);
static WAIT: Pattern = Pattern::new(
    r"(?:^|[;&|(\n]|\b(?:do|then|else)\s)\s*(?:timeout\s+(?:-\S+\s+)*\S+\s+)?(?:tail\s[^;&|\n)]*--pid\b|pidwait\b)",
    Flags::NONE,
);
static LOOP: Pattern = Pattern::new(
    r"(?:^|[;&|(\n])\s*(?:while|until|for)\s(?:(?!\bdone\b)(?:.|\n))*\bdone\b",
    Flags::NONE,
);
static SLEEP: Pattern = Pattern::new(r"\bsleep\b", Flags::NONE);
static PROBE: Pattern = Pattern::new(r"\b(?:pgrep|kill\s+-0|ps\s+-p)\b", Flags::NONE);
static NAMED: Pattern = Pattern::new(
    r"(?<![\w-])(?:watch|round-wait)\s+([A-Za-z0-9][\w.-]*/[\w.-]+)",
    Flags::NONE,
);
static ANY_WATCH: Pattern = Pattern::new(
    r#"\bfactory\s+(?:watch|round-wait)\s*(?:["'\n;|&)]|$)"#,
    Flags::NONE,
);
static PID: Pattern = Pattern::new(
    r"(?:--pid[= ]|kill\s+-0\s+|ps\s+-p\s*)([0-9]+)",
    Flags::NONE,
);
static HEREDOC: Pattern = Pattern::new(
    r#"<<-?[ \t]*(?:'([^'\n]+)'|"([^"\n]+)"|\\?(!|[A-Za-z_][\w.-]*))"#,
    Flags::NONE,
);
static TARGET: Pattern = Pattern::new(r"[A-Za-z0-9][\w.-]*/[\w.-]+", Flags::ASCII);

/// Reads one PreToolUse event from stdin and prints deny JSON when the call waits on this session's own watch. Never fails.
pub fn wait_guard(_call: &Call) -> Res<()> {
    let mut input = Vec::new();
    if io::stdin().take(1 << 20).read_to_end(&mut input).is_ok() {
        let processes = || proc::run(&["ps", "-A", "-ww", "-o", "pid=", "-o", "args="]);
        if let Some(reason) = refusal(&input, SystemTime::now(), &processes) {
            let out = json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}});
            println!("{out}");
        }
    }
    Ok(())
}

/// Why the call is refused, or None to let it run. processes gives a "pid args" line per process, or "".
fn refusal(input: &[u8], now: SystemTime, processes: &dyn Fn() -> String) -> Option<String> {
    let event: Value = serde_json::from_slice(input).ok()?;
    if event["tool_name"] != "Bash"
        || event["tool_input"]["run_in_background"] == true
        || !event["agent_id"].is_null()
    {
        return None;
    }
    let session = event["session_id"]
        .as_str()
        .filter(|s| SESSION.is_full(s))?;
    let command = event["tool_input"]["command"].as_str()?;
    if !waits(&run_text(command)) {
        return None;
    }
    // A name can sit in quotes or run over a line that ends in a backslash.
    let command = &command.replace("\\\n", "");
    let named = |live: Vec<Live>, text: &str| live.into_iter().find(|w| names(text, &w.target));
    let watch = named(live_watches(session, command), command).or_else(|| {
        // A shortened name or a process id: the watch's own command line holds the full target.
        let listing = processes();
        let pid = PID.search(command).and_then(|c| c.get(1));
        let args = pid.and_then(|pid| {
            let mut lines = listing.lines();
            lines.find(|l| l.split_whitespace().next() == Some(pid.as_str()))
        });
        let text = format!("{command}\n{}", args.unwrap_or_default());
        named(live_watches(session, &listing), &text)
    })?;
    let minutes = now
        .duration_since(watch.started)
        .map_or(0, |age| age.as_secs() / 60);
    let age = match minutes {
        0 => "less than a minute ago".to_string(),
        n => format!("{n} min ago"),
    };
    Some(format!(
        "factory: this session's watch on {} {}, started {age}, is still running. Do not wait on it or check its progress again. Do other ready work, or end your turn. The watch's completion notification wakes this session.",
        watch.target,
        watch.files.join(", ")
    ))
}

/// The parts of command that this shell runs itself: no quoted text, heredoc body or comment. A
/// command substitution inside double quotes runs, so it stays. Text that never closes is dropped,
/// since doubt allows the call.
fn run_text(command: &str) -> String {
    let mut out = String::new();
    // The mark that closes each open double quote, backtick or parenthesis.
    let mut open: Vec<char> = Vec::new();
    // Whether tabs may lead the closing line, and that line.
    let mut heredocs: Vec<(bool, &str)> = Vec::new();
    let mut rest = command;
    while let Some(c) = rest.chars().next() {
        let quoted = open.last() == Some(&'"');
        let mut len = c.len_utf8();
        match c {
            '\\' => {
                len += rest[1..].chars().next().map_or(0, char::len_utf8);
                // The shell joins a line that ends in a backslash to the next one.
                if !quoted && !rest.starts_with("\\\n") {
                    out.push_str(&rest[..len]);
                }
            }
            '"' | '`' => {
                if open.last() == Some(&c) {
                    open.pop();
                } else {
                    open.push(c);
                }
                out.push(c);
            }
            '$' if quoted && rest.starts_with("$(") => {
                open.push(')');
                out.push_str("$(");
                len = 2;
            }
            _ if quoted => {}
            '\'' => {
                let escapes = out.ends_with('$');
                let mut body = rest[1..].char_indices();
                len = rest.len();
                while let Some((at, c)) = body.next() {
                    if c == '\'' {
                        len = at + 2;
                        break;
                    }
                    if escapes && c == '\\' {
                        body.next();
                    }
                }
                out.push_str("''");
            }
            '#' if !out.ends_with(|l: char| !l.is_whitespace() && !";&|(".contains(l)) => {
                len = rest.find('\n').unwrap_or(rest.len());
            }
            '<' if rest.starts_with("<<<") => {
                out.push_str("<<<");
                len = 3;
            }
            '<' if HEREDOC.match_start(rest).is_some() => {
                let m = HEREDOC.match_start(rest).unwrap();
                let name = (1..4).find_map(|i| m.get(i)).unwrap().as_str();
                heredocs.push((rest.starts_with("<<-"), name));
                len = m[0].len();
            }
            _ => {
                if c == '(' {
                    open.push(')');
                } else if c == ')' && open.last() == Some(&c) {
                    open.pop();
                }
                out.push(c);
            }
        }
        rest = &rest[len..];
        if c == '\n' && !quoted {
            for (tabs, name) in heredocs.drain(..) {
                while !rest.is_empty() {
                    let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
                    rest = after;
                    let line = if tabs {
                        line.trim_start_matches('\t')
                    } else {
                        line
                    };
                    if line == name {
                        break;
                    }
                }
            }
        }
    }
    out
}

/// Whether text, already stripped of quoted data, waits on a process. LOOP is slow on long text, so it runs last.
fn waits(text: &str) -> bool {
    let polls = |text: &str| SLEEP.search(text).is_some() && PROBE.search(text).is_some();
    WAIT.search(text).is_some() || (polls(text) && LOOP.find_iter(text).any(|m| polls(m.as_str())))
}

/// One job's live watches in this session.
struct Live {
    target: String,
    files: Vec<String>,
    started: SystemTime,
}

/// Every job whose watch text names in full and this session holds a lock for, sorted by target. It
/// never lists the temp root, which can hold too many folders to read within the hook's timeout.
fn live_watches(session: &str, text: &str) -> Vec<Live> {
    let mut locks = Vec::new();
    let Ok(root) = temp_root() else {
        return Vec::new();
    };
    let folders: BTreeSet<String> = targets(text)
        .map(|t| format!("factory-{}", t.replace('/', "-")))
        .collect();
    for folder in folders {
        let folder = root.join(folder);
        if is_link(&folder).unwrap_or(true) {
            continue;
        }
        let files = fs::read_dir(&folder).into_iter().flatten().flatten();
        locks.extend(files.filter_map(|f| live_lock(&folder, &f.path(), session)));
    }
    locks.sort();
    let mut live: Vec<Live> = Vec::new();
    for (target, artifact, started) in locks {
        let file = if artifact == "pr" {
            "PR".to_string()
        } else {
            artifact
        };
        match live.last_mut().filter(|w| w.target == target) {
            Some(watch) => {
                watch.files.push(file);
                watch.started = watch.started.min(started);
            }
            None => live.push(Live {
                target,
                files: vec![file],
                started,
            }),
        }
    }
    live
}

/// The target, artifact and start time of a held lock of session, when its line names this very file.
fn live_lock(folder: &Path, path: &Path, session: &str) -> Option<(String, String, SystemTime)> {
    let name = path.file_name()?.to_str()?;
    let hash = &sha(session.as_bytes())[..12];
    if !name.starts_with("watch-")
        || !name.ends_with(&format!("-{hash}.lock"))
        || is_link(path).unwrap_or(true)
        || !path.is_file()
    {
        return None;
    }
    let file = File::options().read(true).write(true).open(path).ok()?;
    if !matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
        return None;
    }
    let started = file.metadata().ok()?.modified().ok()?;
    let mut line = String::new();
    file.take(512).read_to_string(&mut line).ok()?;
    let (target, artifact) = line.strip_suffix('\n')?.split_once(' ')?;
    let trusted = TARGET.is_full(target)
        && (artifact == "pr" || artifact_name(artifact) == Some(artifact))
        && folder.file_name()?.to_str()? == format!("factory-{}", target.replace('/', "-"))
        && path == watch_lock(folder, session, artifact);
    trusted.then(|| (target.to_string(), artifact.to_string(), started))
}

/// The target of every watch text names.
fn targets(text: &str) -> impl Iterator<Item = &str> {
    NAMED
        .find_iter(text)
        .filter_map(|m| m.as_str().split_whitespace().last())
}

/// Whether text names target's watch.
fn names(text: &str, target: &str) -> bool {
    targets(text).any(|name| target.starts_with(name)) || ANY_WATCH.search(text).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::{temp_dir, TEMP_ROOT};
    use std::path::PathBuf;
    use std::thread;
    use std::time::{Duration, Instant};

    const TARGET_042: &str = "sample/042-sample-export";
    const EXAMPLE: &str = r#"timeout 50 tail --pid=$(pgrep -f "factory watch sample/042-sample-export build.md") -f /dev/null"#;
    const BODY: &str =
        "docs: waits\n\ntail --pid=$P the factory watch sample/042-sample-export; pidwait x";
    const WATCH_PS: &str =
        "   77 sleep 60\n 4242 /opt/factory watch sample/042-sample-export build.md\n";
    const STARTED: SystemTime = SystemTime::UNIX_EPOCH;

    fn root(name: &str) -> PathBuf {
        let root = temp_dir(name);
        TEMP_ROOT.with(|r| *r.borrow_mut() = Some(root.clone()));
        fs::create_dir(root.join("factory-sample-042-sample-export")).unwrap();
        root
    }

    fn hold_text(root: &Path, artifact: &str, text: &str) -> File {
        let folder = root.join("factory-sample-042-sample-export");
        let path = watch_lock(&folder, "s-demo-1", artifact);
        fs::write(&path, text).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(STARTED).unwrap();
        file.lock_shared().unwrap();
        file
    }

    fn hold(root: &Path, artifact: &str) -> File {
        hold_text(root, artifact, &format!("{TARGET_042} {artifact}\n"))
    }

    fn event(command: &str) -> Value {
        json!({"session_id": "s-demo-1", "tool_name": "Bash", "tool_input": {"command": command}})
    }

    fn ask(event: &Value, listing: &str) -> Option<String> {
        let now = STARTED + Duration::from_secs(12 * 60 + 5);
        refusal(event.to_string().as_bytes(), now, &|| listing.to_string())
    }

    fn reason(files: &str, age: &str) -> Option<String> {
        Some(format!("factory: this session's watch on sample/042-sample-export {files}, started {age}, is still running. Do not wait on it or check its progress again. Do other ready work, or end your turn. The watch's completion notification wakes this session."))
    }

    #[test]
    fn wait_guard_refuses_each_wait_form() {
        let root = root("wait-guard-forms");
        let _lock = hold(&root, "build.md");
        for command in [
            r#"P=$(pgrep -f "factory watch sample/042-sample-export build.md" | tail -1); [ -n "$P" ] && timeout 50 tail --pid=$P -f /dev/null"#,
            EXAMPLE,
            r#"while pgrep -f "factory watch sample/042-sample-export"; do sleep 5; done"#,
            r#"P=$(pgrep -f "factory watch sample/042-sample-export"); until ! kill -0 $P; do sleep 2; done"#,
            r#"pidwait -f "factory watch sample/042""#,
            r#"tail --pid="$(pgrep -f 'factory watch sample/042-sample-export')" -f /dev/null"#,
            r#"while [ -n "$(pgrep -f 'factory watch sample/042-sample-export')" ]; do sleep 5; done"#,
            "git commit -m \"docs: a\n\nb\"\npidwait -f 'factory watch sample/042'",
            "cat > note.md <<'EOF'\ndon't\nEOF\npidwait -f 'factory watch sample/042'",
            "# don't loop\npidwait -f 'factory watch sample/042'",
            "P=$(pgrep -f 'factory watch sample/042-sample-export'); tail -f /dev/null \\\n--pid=$P",
            "tail --pid=$(pgrep -f \"factory watch \\\nsample/042-sample-export\") -f /dev/null",
        ] {
            assert_eq!(
                ask(&event(command), WATCH_PS),
                reason("build.md", "12 min ago"),
                "{command}"
            );
        }
    }

    #[test]
    fn wait_guard_refuses_a_literal_pid() {
        let root = root("wait-guard-pid");
        let _lock = hold(&root, "build.md");
        assert_eq!(
            ask(&event("tail --pid=4242 -f /dev/null"), WATCH_PS),
            reason("build.md", "12 min ago")
        );
    }

    #[cfg(unix)]
    #[test]
    fn wait_guard_refuses_without_listing_the_temp_root() {
        use std::os::unix::fs::PermissionsExt;
        let root = root("wait-guard-listing");
        let _lock = hold(&root, "build.md");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o300)).unwrap();
        for command in [EXAMPLE, "pidwait -f 'factory watch'"] {
            let got = ask(&event(command), WATCH_PS);
            assert_eq!(got, reason("build.md", "12 min ago"), "{command}");
        }
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn wait_guard_refuses_with_job_file_and_age() {
        let root = root("wait-guard-reason");
        let input = event(EXAMPLE).to_string();
        let at = |now| refusal(input.as_bytes(), now, &|| String::new());
        let pr = hold(&root, "pr");
        assert_eq!(at(STARTED), reason("PR", "less than a minute ago"));
        drop(pr);
        fs::remove_dir_all(root.join("factory-sample-042-sample-export")).unwrap();
        fs::create_dir(root.join("factory-sample-042-sample-export")).unwrap();
        let _locks = ["ux", "code", "ui", "security"]
            .map(|r| hold(&root, &format!("round-1/review-{r}.md")));
        let files = "round-1/review-code.md, round-1/review-security.md, round-1/review-ui.md, round-1/review-ux.md";
        assert_eq!(
            at(STARTED + Duration::from_secs(59)),
            reason(files, "less than a minute ago")
        );
        assert_eq!(
            at(STARTED - Duration::from_secs(600)),
            reason(files, "less than a minute ago")
        );
        assert_eq!(
            at(STARTED + Duration::from_secs(720)),
            reason(files, "12 min ago")
        );
    }

    #[test]
    fn wait_guard_allows_other_calls() {
        let root = root("wait-guard-other");
        let _lock = hold(&root, "build.md");
        assert!(ask(&event(EXAMPLE), "").is_some());
        let changed = |path: &str, value: Value| {
            let mut event = event(EXAMPLE);
            *event.pointer_mut(path).unwrap() = value;
            event
        };
        let mut background = event(EXAMPLE);
        background["tool_input"]["run_in_background"] = json!(true);
        let mut subagent = event(EXAMPLE);
        subagent["agent_id"] = json!("a-demo-1");
        let listing = format!("{WATCH_PS} 4243 sleep 60\n");
        for event in [
            background,
            subagent,
            changed("/tool_name", json!("Read")),
            changed("/session_id", json!("s-demo-2")),
            event(&EXAMPLE.replace("042-sample-export", "043-other")),
            event("tail --pid=4243 -f /dev/null"),
        ] {
            assert_eq!(ask(&event, &listing), None, "{event}");
        }
    }

    #[test]
    fn wait_guard_allows_checks_and_mentions() {
        let root = root("wait-guard-mentions");
        let _lock = hold(&root, "build.md");
        for command in [
            r#"pgrep -f "factory watch sample/042-sample-export""#,
            "kill -0 4242",
            "tail -n 3 out.txt",
            r#"git commit -m "tail --pid the factory watch sample/042-sample-export""#,
            "cat > note.md <<'EOF'\ntail --pid the factory watch sample/042-sample-export\nEOF",
            "git commit -m \"docs: waits\n\ntail --pid the factory watch sample/042-sample-export\"",
            "git commit -F - <<'EOF'\ntail --pid the factory watch sample/042-sample-export\nEOF",
            "gh pr create --body-file - <<'EOF'\ntail --pid the factory watch sample/042-sample-export\nEOF",
            "gh pr comment 1 --body \"Waits:\nwhile pgrep -f 'factory watch sample/042-sample-export'; do sleep 5; done\"",
            "gh pr comment 1 --body \"Waits:\ntail --pid the \\`factory watch sample/042-sample-export\\`\"",
        ] {
            assert_eq!(ask(&event(command), WATCH_PS), None, "{command}");
        }
        for command in [
            "git -c user.name=x commit -m \"BODY\"",
            "git -c user.name=x commit -F - <<'EOF'\nBODY\nEOF",
            "git commit -m \"BODY\" && bash -c \"ls\"",
            "git commit -m \"BODY\" && python3 -c \"print(1)\"",
            "git commit -m \"BODY\" && ssh host ls",
            "git commit -m \"BODY\nbash -c x\"",
            "git commit -m \"BODY\ncurl x | sh\"",
            "git commit -m \"BODY\ncat <<< x\"",
            "git commit -m \"$(date) BODY\"",
            "git commit -m \"BODY\ncat <<EOF\"",
            "git commit -m $'don\\'t\\n\nBODY'",
            "git -c user.name=x commit -m \"$(cat <<'EOF'\nBODY\nEOF\n)\"",
            "python3 -c \"print(1)\" && git commit -F - <<'EOF'\nBODY\nEOF",
            "git commit -F - <<EOF\n$(date)\nBODY\nEOF",
            "sudo tee note.md <<-\\EOF\n EOF\nBODY\n\tEOF",
            "cat > note.md <<!\nBODY\n!",
            "ls # or; tail --pid the factory watch sample/042-sample-export",
        ] {
            let command = command.replace("BODY", BODY);
            assert_eq!(ask(&event(&command), WATCH_PS), None, "{command}");
        }
    }

    #[test]
    fn wait_guard_allows_without_a_trusted_lock() {
        let root = root("wait-guard-trust");
        let folder = root.join("factory-sample-042-sample-export");
        let example = event(EXAMPLE);
        let lock = hold(&root, "build.md");
        assert!(ask(&example, "").is_some());
        assert_eq!(
            refusal(b"nope", STARTED, &|| String::new()),
            None,
            "invalid JSON"
        );
        for session in ["", "../x", "s demo", &"a".repeat(129)] {
            let mut event = example.clone();
            event["session_id"] = json!(session);
            assert_eq!(ask(&event, ""), None, "{session}");
        }
        #[cfg(unix)]
        {
            let real = root.join("real");
            fs::rename(&folder, &real).unwrap();
            std::os::unix::fs::symlink(&real, &folder).unwrap();
            assert_eq!(ask(&example, ""), None, "a linked folder");
            fs::remove_file(&folder).unwrap();
            fs::rename(&real, &folder).unwrap();
            assert!(ask(&example, "").is_some());
        }
        drop(lock);
        // Another test's child process can hold the file between fork and exec.
        let end = Instant::now() + Duration::from_secs(10);
        while ask(&example, "").is_some() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ask(&example, ""), None, "a released lock");
        for text in [
            "",
            "sample/043-other build.md\n",
            "sample/042-sample-export spec.md\n",
        ] {
            let _lock = hold_text(&root, "build.md", text);
            assert_eq!(
                ask(&event("pidwait -f 'factory watch'"), WATCH_PS),
                None,
                "{text}"
            );
        }
    }
}

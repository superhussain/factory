//! wait, watch and round-wait: block until job artifacts carry a valid first line. `wait` also blocks on
//! a PR, a commit or an agent with no job, or on a shell command with `--until`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::cli::Call;
use crate::commands::activity::{
    activity_line, new_commits, output_activity, paseo_tool, updated_at, worktree_head, Agent,
};
use crate::commands::build_landed::run_gap;
use crate::commands::pipeline::{run_check, CheckExit, PRE_REVIEW_RUNNING};
use crate::commands::{checks, claims, ghpoll};
use crate::shared::board::job_base;
use crate::shared::board_client::read_job_board;
use crate::shared::conf::{fm_get, frontmatter};
use crate::shared::consts::PASEO_ID;
use crate::shared::exit::{exit, fail, Exit, Res, REPEATED, WATCHED};
use crate::shared::fs::{is_link, make_job_temp};
use crate::shared::home::factory_home;
use crate::shared::paseo::{agent_rows, paseo_ls, paseo_server, routed};
use crate::shared::project::{project_files, r2_target, sha};
use crate::shared::py::{os_error, printable_line, repr, splitlines, strip, universal_newlines};
use crate::shared::pyjson::{dumps, DEFAULT};
use crate::shared::pyre::{Flags, Pattern};
use crate::shared::pyval::{py_eq, truthy};
use crate::shared::time::{format_stamp, unix_now};

static WAIT_ARTIFACT: Pattern = Pattern::new(
    r"spec\.md|spec-evidence\.md|build\.md|decision\.md|pre-review\.md|walkthrough\.html|build\.walkthrough\.html|(spec|build|decision)\.html|round-[1-9][0-9]*/review-(security|ux|ui|code)\.(md|html)",
    Flags::NONE,
);
static SKIPPED_REVIEW: Pattern = Pattern::new(r"round-[1-9][0-9]*/review-(ux|ui)\.md", Flags::NONE);
const WAIT_NAMES: &str = "Names: spec, build, decision (each reads its .md file), spec.md, spec-evidence.md, build.md, decision.md, pre-review.md, walkthrough.html, build.walkthrough.html, spec.html, build.html, decision.html, round-<N>/review-<security|ux|ui|code>.md or .html.";
const WAIT_USAGE: &str =
    "usage: wait <project-slug>/<job-id> <artifact>... [--output <path>] [--timeout S] [--hold]";
const WATCH_USAGE: &str =
    "usage: watch <project-slug>/<job-id> [<artifact>...] [--pr] [--agent <id> [--server <server-id>]] [--output <path>] [--timeout S]";
const TARGET_WAIT_USAGE: &str = "usage: wait --pr <pull-request-url> | --commit <commit-url> [--check <name>] [--timeout S], or wait --agent <id> [--server <server-id>] [--timeout S]";
const UNTIL_WAIT_USAGE: &str =
    "usage: wait <project-slug>/<job-id> --until <command> [--timeout S]";
/// The pause between two runs of an `--until` command, and the most one run may take.
const UNTIL_SECONDS: u64 = 30;
const UNTIL_LINES: usize = 10;
const UNTIL_TAIL_BYTES: u64 = 65536;
/// How long after a repeated timeout the printed `not_before` lets the job resume.
const PARK_SECONDS: i64 = 4 * 3600;
const AGENT_CONFIRM_SECONDS: f64 = 10.0;
const WAIT_TIMEOUT: u64 = 540;
const WATCH_MAX_TIMEOUT: u64 = 7080;
const WATCH_HOLD_SECONDS: f64 = claims::CLAIM_REFRESH_MINUTES * 60.0;
const PR_STATE_INTERVAL: f64 = 30.0;
const ROUND_WAIT_USAGE: &str = "usage: round-wait <project-slug>/<job-id> <round> [--timeout S]";
const REVIEWERS: [&str; 4] = ["security", "ux", "ui", "code"];
static ROUND: Pattern = Pattern::new("[1-9][0-9]*", Flags::NONE);
const ALIVE_SECONDS: f64 = 30.0;

/// `agent_rows` as the wait loops take it: the server and agent id to the rows that can hold it.
type AgentRows<'a> = dyn Fn(Option<&str>, &str) -> Res<Option<Value>> + 'a;

/// The last tool a Paseo agent id on this host called, `paseo_tool` outside tests.
type AgentTool<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// A Paseo agent last updated at, with its last tool when it runs on this host.
fn paseo_agent(at: Option<i64>, server: Option<&str>, id: &str, tool: &AgentTool) -> Agent {
    let local = routed(server, paseo_server().as_deref()).is_none();
    Agent {
        at,
        tool: local.then(|| tool(id)).flatten(),
    }
}

/// The path after `--output`, unless one was already given.
fn output_arg<'a>(given: Option<&Path>, value: Option<&'a String>, usage: &str) -> Res<&'a Path> {
    value
        .filter(|v| given.is_none() && !v.is_empty() && !v.starts_with('-'))
        .map(Path::new)
        .ok_or_else(|| fail(format!("--output takes one path. {usage}"), 2))
}

fn bad_server(usage: &str) -> Exit {
    fail(
        format!("--server takes one Paseo server id and needs --agent. {usage}"),
        2,
    )
}

/// The stderr line for an agent that this host's Paseo does not list.
fn missing_hint(id: &str) -> String {
    format!("This host's Paseo lists no agent whose id starts with {id}. If it runs on another host, add --server <server-id>. paseo host ls lists the ids.")
}

/// Each reviewer of round n whose newest agents row is a Paseo worker on server, mapped to its agent id.
fn paseo_reviewers(job: &Value, n: usize, server: &str) -> BTreeMap<&'static str, String> {
    let mut out = BTreeMap::new();
    for row in job["agents"].as_array().into_iter().flatten() {
        let role = row["role"].as_str().and_then(|r| r.strip_prefix("review-"));
        let Some(r) = REVIEWERS.into_iter().find(|r| Some(*r) == role) else {
            continue;
        };
        if row["round"].as_u64() != Some(n as u64) {
            continue;
        }
        match row["paseo"]["agent"].as_str() {
            Some(agent) if row["via"] == "paseo" && row["paseo"]["server"] == server => {
                out.insert(r, agent.to_string());
            }
            _ => {
                out.remove(r);
            }
        }
    }
    out
}

/// The row for agent in a `paseo ls` list: the row with that id, else the one row whose id starts with
/// it. Err when several do.
fn paseo_row<'a>(agent: &str, list: &'a Value) -> Res<Option<&'a Value>> {
    let rows = || list.as_array().into_iter().flatten();
    if let Some(row) = rows().find(|a| a["id"] == agent) {
        return Ok(Some(row));
    }
    let fits: Vec<(&Value, &str)> = rows()
        .filter_map(|a| Some((a, a["id"].as_str().filter(|id| id.starts_with(agent))?)))
        .collect();
    if fits.len() > 1 {
        let ids: Vec<&str> = fits.iter().map(|(_, id)| *id).collect();
        return Err(fail(
            format!(
                "--agent {agent} fits {} agents on this host: {}. Pass one full id.",
                ids.len(),
                ids.join(", ")
            ),
            2,
        ));
    }
    Ok(fits.first().map(|(row, _)| *row))
}

/// The full id in row, else agent, so later reads stay on the agent a short id first matched.
fn full_id(agent: String, row: Option<&Value>) -> String {
    row.and_then(|a| a["id"].as_str())
        .map_or(agent, String::from)
}

/// True when an agent row is missing, or shows idle, error or closed with no background work.
fn stopped(row: Option<&Value>) -> bool {
    row.is_none_or(|a| {
        matches!(a["status"].as_str(), Some("idle" | "error" | "closed"))
            && !a["backgroundWork"]["count"].as_u64().is_some_and(|n| n > 0)
    })
}

/// The file a wait or watch argument names, or None.
pub(crate) fn artifact_name(arg: &str) -> Option<&str> {
    match arg {
        "spec" => Some("spec.md"),
        "build" => Some("build.md"),
        "decision" => Some("decision.md"),
        _ => Some(arg).filter(|a| WAIT_ARTIFACT.is_full(a)),
    }
}

/// True when line is a finished first line for artifact.
fn wait_valid(artifact: &str, line: &str) -> bool {
    if artifact.ends_with(".html") {
        return !strip(line).is_empty();
    }
    if ["spec.md", "spec-evidence.md", "build.md"].contains(&artifact) {
        return !strip(line).is_empty();
    }
    if artifact == "decision.md" {
        return ["APPROVE", "ESCALATE", "CHANGES"].contains(&line) || line.starts_with("CLOSED: ");
    }
    if artifact == "pre-review.md" {
        return ["PRE-REVIEW: PASS", "PRE-REVIEW: FAIL", "PRE-REVIEW: NONE"].contains(&line);
    }
    if line == "VERDICT: SKIPPED" {
        return SKIPPED_REVIEW.is_full(artifact);
    }
    line == "VERDICT: PASS" || line == "VERDICT: CHANGES"
}

/// One word for a job file: pending, malformed, ok, or the verdict it carries.
fn file_state<'a>(artifact: &str, line: Option<&'a str>) -> &'a str {
    let Some(line) = line.filter(|l| !strip(l).is_empty()) else {
        return "pending";
    };
    if !wait_valid(artifact, line) {
        "malformed"
    } else if artifact == "decision.md" {
        line.split(':').next().unwrap_or(line)
    } else if artifact == "pre-review.md" {
        line.strip_prefix("PRE-REVIEW: ").unwrap_or(line)
    } else {
        line.strip_prefix("VERDICT: ")
            .filter(|_| artifact.starts_with("round-") && artifact.ends_with(".md"))
            .unwrap_or("ok")
    }
}

/// The fixed last line of watch and round-wait.
pub(crate) fn status_line(event: &str, target: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = format!("status: {event} {target}");
    for (key, value) in pairs {
        out.push_str(&format!(" {key}={value}"));
    }
    out.push('\n');
    out
}

/// `read_text(errors="replace").splitlines()[0]`, or "" for an empty file or a build.md whose
/// latest run is unfinished.
fn first_line(artifact: &str, p: &Path) -> io::Result<String> {
    let text = universal_newlines(String::from_utf8_lossy(&fs::read(p)?).into_owned());
    if artifact == "build.md" && run_gap(&text).is_some() {
        return Ok(String::new());
    }
    Ok(splitlines(&text, false)
        .first()
        .map_or(String::new(), |l| l.to_string()))
}

/// Why `build.md` reads empty though it holds text, worded to follow its file name.
fn build_gap(folder: &Path, artifact: &str, line: &str) -> Option<String> {
    if artifact != "build.md" || !line.is_empty() {
        return None;
    }
    let bytes = fs::read(folder.join(artifact)).ok()?;
    run_gap(&universal_newlines(
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

/// Each present artifact's first line, refusing any linked file, parent or job folder.
fn job_file_lines(folder: &Path, artifacts: &[&str]) -> Res<BTreeMap<String, String>> {
    let mut lines = BTreeMap::new();
    for artifact in artifacts {
        let path = folder.join(artifact);
        for node in [path.as_path(), path.parent().unwrap(), folder] {
            if is_link(node).map_err(|e| fail(os_error(&e, Some(node)), 1))? {
                return Err(fail(
                    format!(
                        "{} is a symlink or junction; nothing was read through it",
                        node.display()
                    ),
                    6,
                ));
            }
        }
        if path.is_file() {
            let line =
                first_line(artifact, &path).map_err(|e| fail(os_error(&e, Some(&path)), 1))?;
            // A running pre-review has no verdict yet, so it reads as missing.
            if *artifact == "pre-review.md" && line == PRE_REVIEW_RUNNING {
                continue;
            }
            lines.insert(artifact.to_string(), line);
        }
    }
    Ok(lines)
}

/// The session a watch's completion notification wakes, or None when neither variable names one.
fn wake_session(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    ["CLAUDE_CODE_SESSION_ID", "FACTORY_SESSION"]
        .into_iter()
        .find_map(|k| var(k).filter(|v| !v.is_empty()))
}

/// The file session's running watch locks for artifact, in the job's temp folder.
pub(crate) fn watch_lock(temp: &Path, session: &str, artifact: &str) -> PathBuf {
    temp.join(format!(
        "watch-{}-{}.lock",
        artifact.replace('/', "-"),
        &sha(session.as_bytes())[..12]
    ))
}

/// The names watch's locks cover: its job files, and "pr" with --pr.
fn covered(args: &[String]) -> Vec<&str> {
    let files = args.iter().filter_map(|a| artifact_name(a));
    files
        .chain(args.iter().any(|a| a == "--pr").then_some("pr"))
        .collect()
}

/// Hold a shared lock per artifact until the files drop, skipping any that cannot be locked. Each file
/// names its target and artifact for `wait-guard`.
fn lock_files(temp: &Path, session: &str, target: &str, artifacts: &[&str]) -> Vec<File> {
    artifacts
        .iter()
        .filter_map(|a| {
            let mut file = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(watch_lock(temp, session, a))
                .ok()?;
            let _ = file.write_all(format!("{target} {a}\n").as_bytes());
            file.lock_shared().ok()?;
            Some(file)
        })
        .collect()
}

/// The locks that tell `wait` this session's watch covers these job files.
fn cover_files(slug: &str, job_id: &str, artifacts: &[&str]) -> Vec<File> {
    if artifacts.is_empty() {
        return Vec::new();
    }
    let Some(session) = wake_session(|k| std::env::var(k).ok()) else {
        return Vec::new();
    };
    let target = format!("{slug}/{job_id}");
    make_job_temp(slug, job_id).map_or(Vec::new(), |temp| {
        lock_files(&temp, &session, &target, artifacts)
    })
}

/// True when a live process holds session's watch lock of every artifact.
fn watched(temp: &Path, session: &str, artifacts: &[&str]) -> bool {
    artifacts.iter().all(|a| {
        File::options()
            .write(true)
            .open(watch_lock(temp, session, a))
            .is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
    })
}

/// A `--timeout` value of ASCII digits from min to max.
fn timeout_arg(v: Option<&String>, max: u64, min: u64) -> Option<u64> {
    let v = v?;
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse::<u64>().ok().filter(|n| (min..=max).contains(n))
}

/// How long a wait, or a watch on job files or an agent, runs for the --timeout asked: 1 to 539
/// runs as WAIT_TIMEOUT, anything else as given.
fn raised(asked: u64) -> u64 {
    if (1..WAIT_TIMEOUT).contains(&asked) {
        WAIT_TIMEOUT
    } else {
        asked
    }
}

/// How long a watch runs for the --timeout asked. A watch on job files or an agent runs at least
/// WAIT_TIMEOUT when floor is set. A watch on --pr alone runs as asked.
fn watch_limit(asked: u64, floor: bool, artifacts: &[&str], agent: Option<&str>) -> u64 {
    if floor && (!artifacts.is_empty() || agent.is_some()) {
        raised(asked)
    } else {
        asked
    }
}

/// The calls the Python tests patch: `hold`, `time.monotonic` and `time.sleep`.
struct Io<'a> {
    hold: &'a dyn Fn(&str) -> Res<()>,
    now: &'a dyn Fn() -> f64,
    sleep: &'a dyn Fn(f64),
}

/// Print each artifact's first line once all are valid, checking once a second until --timeout.
/// When covered says this session's watch holds every file, it exits WATCHED. A --timeout from 1
/// to 539 runs as WAIT_TIMEOUT, and say gets one line about it.
#[allow(clippy::too_many_arguments)]
fn wait_run(
    home: &Path,
    slug: &str,
    job_id: &str,
    target: &str,
    args: &[String],
    io: &Io,
    covered: &dyn Fn(&[&str]) -> bool,
    say: &dyn Fn(&str),
) -> Res<String> {
    let (mut artifacts, mut timeout, mut refresh) = (Vec::new(), None, false);
    let mut output = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--hold" {
            if refresh {
                return Err(fail(format!("--hold given twice. {WAIT_USAGE}"), 2));
            }
            refresh = true;
            i += 1;
        } else if args[i] == "--timeout" {
            match (timeout, timeout_arg(args.get(i + 1), 600, 0)) {
                (None, Some(t)) => timeout = Some(t),
                _ => return Err(fail("--timeout takes one value from 0 to 600 seconds", 2)),
            }
            i += 2;
        } else if args[i] == "--output" {
            output = Some(output_arg(output, args.get(i + 1), WAIT_USAGE)?);
            i += 2;
        } else if let Some(name) = artifact_name(&args[i]) {
            artifacts.push(name);
            i += 1;
        } else {
            return Err(fail(
                format!("bad artifact {}. {WAIT_NAMES} {WAIT_USAGE}", repr(&args[i])),
                2,
            ));
        }
    }
    if artifacts.is_empty() {
        return Err(fail(WAIT_USAGE, 2));
    }
    if refresh {
        (io.hold)(target)?;
    }
    let folder = home.join("jobs").join(slug).join(job_id);
    let asked = timeout.unwrap_or(WAIT_TIMEOUT);
    let timeout = raised(asked);
    let deadline = (io.now)() + timeout as f64;
    let mut said = false;
    let head = worktree_head(home, slug, job_id);
    loop {
        let lines = job_file_lines(&folder, &artifacts)?;
        let missing: Vec<&str> = artifacts
            .iter()
            .copied()
            .filter(|a| !lines.contains_key(*a))
            .collect();
        let malformed: Vec<&str> = artifacts
            .iter()
            .copied()
            .filter(|a| lines.get(*a).is_some_and(|l| !wait_valid(a, l)))
            .collect();
        if missing.is_empty() && malformed.is_empty() {
            return Ok(artifacts
                .iter()
                .map(|a| format!("{a}: {}\n", lines[*a]))
                .collect());
        }
        if covered(&artifacts) {
            return Err(fail(
                format!(
                    "factory: this session's running watch already covers {}. Stop here: do not wait again, and end your turn if no other work is ready. The watch's completion notification wakes this session.",
                    artifacts.join(", ")
                ),
                WATCHED,
            ));
        }
        if timeout > asked && !said {
            said = true;
            say(&format!(
                "factory: this wait runs up to {WAIT_TIMEOUT} s instead of {asked} s, because short waits only add turns. It ends as soon as every file is valid. Give the Bash tool a timeout of 600000 ms."
            ));
        }
        if (io.now)() >= deadline {
            let activity = activity_line(
                output.map(output_activity).as_ref(),
                head.as_ref().and_then(new_commits).as_ref(),
                unix_now(),
            )
            .map_or(String::new(), |line| format!("\n{line}"));
            if !missing.is_empty() {
                return Err(fail(
                    format!("still missing: {}{activity}", missing.join(", ")),
                    3,
                ));
            }
            let read: Vec<String> = malformed
                .iter()
                .map(|a| match build_gap(&folder, a, &lines[*a]) {
                    Some(gap) => format!("{a} {gap}"),
                    None => format!("{a} reads \"{}\"", printable_line(&lines[*a], 60)),
                })
                .collect();
            return Err(fail(
                format!("no valid first line: {}{activity}", read.join(", ")),
                5,
            ));
        }
        (io.sleep)(1.0);
    }
}

fn real_hold(target: &str) -> Res<()> {
    claims::hold_target(target, None)
}

/// A set, non-empty FACTORY_SESSION, read as raw OS bytes so a non-UTF-8 value still counts.
fn session_set(value: Option<OsString>) -> bool {
    value.is_some_and(|s| !s.is_empty())
}

#[derive(Debug)]
enum WaitTarget {
    Checks(checks::ChecksTarget, Option<String>),
    Agent(String, Option<String>), // id, server
}

/// The target and `--timeout` of `wait --pr`, `--commit` or `--agent`, in any order.
fn target_args(args: &[String]) -> Res<(WaitTarget, u64)> {
    let usage = || fail(TARGET_WAIT_USAGE, 2);
    let (mut target, mut check, mut timeout, mut server) = (None, None, None, None);
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1);
        match args[i].as_str() {
            flag @ ("--pr" | "--commit") => {
                let found = value.and_then(|v| {
                    if flag == "--pr" {
                        checks::pr_target(v)
                    } else {
                        checks::commit_target(v)
                    }
                });
                let Some(found) = found else {
                    let url = if flag == "--pr" {
                        "--pr takes one URL like https://github.com/<owner>/<repo>/pull/<number>"
                    } else {
                        "--commit takes one URL like https://github.com/<owner>/<repo>/commit/<40-character sha>"
                    };
                    return Err(fail(format!("{url}. {TARGET_WAIT_USAGE}"), 2));
                };
                if target.is_some() {
                    return Err(usage());
                }
                target = Some(WaitTarget::Checks(found, None));
            }
            "--agent" => match value {
                Some(v) if PASEO_ID.is_full(v) && !v.starts_with('-') => {
                    if target.is_some() {
                        return Err(usage());
                    }
                    target = Some(WaitTarget::Agent(v.clone(), None));
                }
                _ => {
                    return Err(fail(
                        format!("--agent takes one Paseo agent id. {TARGET_WAIT_USAGE}"),
                        2,
                    ))
                }
            },
            "--server" => match value {
                Some(v) if server.is_none() && PASEO_ID.is_full(v) && !v.starts_with('-') => {
                    server = Some(v.clone())
                }
                _ => return Err(bad_server(TARGET_WAIT_USAGE)),
            },
            "--check" => match value {
                Some(v) if check.is_none() && !v.is_empty() => check = Some(v.clone()),
                _ => return Err(usage()),
            },
            "--timeout" => match (timeout, timeout_arg(value, WATCH_MAX_TIMEOUT, 1)) {
                (None, Some(t)) => timeout = Some(t),
                _ => {
                    return Err(fail(
                        format!(
                            "--timeout takes one value from 1 to 7080 seconds. {TARGET_WAIT_USAGE}"
                        ),
                        2,
                    ))
                }
            },
            _ => return Err(usage()),
        }
        i += 2;
    }
    let timeout = timeout.unwrap_or(WATCH_MAX_TIMEOUT);
    if server.is_some() && !matches!(target, Some(WaitTarget::Agent(..))) {
        return Err(bad_server(TARGET_WAIT_USAGE));
    }
    match target {
        Some(WaitTarget::Checks(t, _)) => Ok((WaitTarget::Checks(t, check), timeout)),
        Some(WaitTarget::Agent(id, _)) if check.is_none() => {
            Ok((WaitTarget::Agent(id, server), timeout))
        }
        _ => Err(usage()),
    }
}

/// Block until the agent is stopped on two reads in a row. The text to print and the exit code.
fn agent_wait_run(
    id: &str,
    server: Option<&str>,
    timeout: u64,
    io: &Io,
    rows: &AgentRows,
    tool: &AgentTool,
) -> Res<(String, i32)> {
    let start = (io.now)();
    let (mut usable, mut was_stopped) = (false, false);
    let mut status = "unknown".to_string();
    let mut full = id.to_string();
    let mut at = None;
    loop {
        if let Some(list) = rows(server, id)? {
            let row = paseo_row(&full, &list)?;
            full = full_id(full, row);
            at = updated_at(row);
            status = row
                .map_or("missing", |a| a["status"].as_str().unwrap_or("unknown"))
                .to_string();
            let now_stopped = stopped(row);
            if now_stopped && was_stopped {
                let (event, code) = match (row, status.as_str()) {
                    (None, _) => ("missing", 4),
                    (_, "error") => ("agent", 1),
                    _ => ("agent", 0),
                };
                if event == "missing" && server.is_none() {
                    eprintln!("{}", missing_hint(&full));
                }
                return Ok((status_line(event, id, &[("agent", &status)]), code));
            }
            (usable, was_stopped) = (true, now_stopped);
        }
        let elapsed = (io.now)() - start;
        if !usable && elapsed >= checks::CHECKS_REGISTER.min(timeout) as f64 {
            let why = match routed(server, paseo_server().as_deref()) {
                Some(server) => format!("Paseo host {server} gave no reply for agent {id}. Check that Paseo runs on this host and that paseo host ls shows {server} online."),
                None => "paseo ls gave no agent list".to_string(),
            };
            return Err(fail(why, 5));
        }
        if elapsed >= timeout as f64 {
            let agent = paseo_agent(at, server, &full, tool);
            let activity = activity_line(Some(&agent), None, unix_now()).unwrap_or_default();
            let status = status_line("timeout", id, &[("agent", &status)]);
            return Ok((format!("{activity}\n{status}"), 3));
        }
        let wait = if was_stopped {
            AGENT_CONFIRM_SECONDS
        } else {
            ALIVE_SECONDS
        };
        (io.sleep)(wait.min(timeout as f64 - elapsed));
    }
}

fn target_wait_cmd(call: &Call) -> Res<()> {
    let (target, timeout) = target_args(&call.args)?;
    let (text, code) = match target {
        WaitTarget::Checks(t, name) => {
            let mut host = ghpoll::Cached::new(&factory_home()?, checks::TARGET_INTERVAL);
            checks::wait_checks(&mut host, &t, name.as_deref(), timeout)?
        }
        WaitTarget::Agent(id, server) => {
            let origin = Instant::now();
            let now = || origin.elapsed().as_secs_f64();
            let sleep = |s: f64| thread::sleep(Duration::from_secs_f64(s));
            let io = Io {
                hold: &real_hold,
                now: &now,
                sleep: &sleep,
            };
            agent_wait_run(
                &id,
                server.as_deref(),
                timeout,
                &io,
                &agent_rows,
                &paseo_tool,
            )?
        }
    };
    print!("{text}");
    if code == 0 {
        Ok(())
    } else {
        Err(exit(code))
    }
}

/// The command and `--timeout` of `wait <job> --until`, in any order.
fn until_args(args: &[String]) -> Res<(String, u64)> {
    let (mut command, mut timeout) = (None, None);
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1);
        match args[i].as_str() {
            "--until" => match value {
                Some(v) if command.is_none() && !strip(v).is_empty() => command = Some(v.clone()),
                _ => return Err(fail(UNTIL_WAIT_USAGE, 2)),
            },
            "--timeout" => match (timeout, timeout_arg(value, WATCH_MAX_TIMEOUT, 0)) {
                (None, Some(t)) => timeout = Some(t),
                _ => {
                    return Err(fail(
                        format!(
                            "--timeout takes one value from 0 to 7080 seconds. {UNTIL_WAIT_USAGE}"
                        ),
                        2,
                    ))
                }
            },
            "--hold" => {
                return Err(fail(
                    format!(
                        "--until does not take '--hold'; it always holds first. {UNTIL_WAIT_USAGE}"
                    ),
                    2,
                ))
            }
            arg => {
                return Err(fail(
                    format!("bad argument {}. {UNTIL_WAIT_USAGE}", repr(arg)),
                    2,
                ))
            }
        }
        i += 2;
    }
    let command = command.ok_or_else(|| fail(UNTIL_WAIT_USAGE, 2))?;
    Ok((command, timeout.unwrap_or(WATCH_MAX_TIMEOUT)))
}

/// Run check every UNTIL_SECONDS until it exits 0 or timeout passes, holding the claim first and
/// every WATCH_HOLD_SECONDS. The text to print and the exit code. A --timeout from 1 to 539 runs as
/// WAIT_TIMEOUT, and say gets one line about it.
fn until_run(
    target: &str,
    asked: u64,
    io: &Io,
    check: &dyn Fn() -> Res<(CheckExit, String)>,
    say: &dyn Fn(&str),
) -> Res<(String, i32)> {
    (io.hold)(target)?;
    let timeout = raised(asked);
    let mut said = false;
    let start = (io.now)();
    let mut held = start;
    loop {
        let (exit, output) = check()?;
        let now = (io.now)();
        let done = exit == CheckExit::Code(0);
        if done || now - start >= timeout as f64 {
            let (event, code) = if done { ("check", 0) } else { ("timeout", 3) };
            let line = status_line(event, target, &[("exit", &exit.text())]);
            return Ok((output + &line, code));
        }
        if timeout > asked && !said {
            said = true;
            say(&format!(
                "factory: this wait runs up to {WAIT_TIMEOUT} s instead of {asked} s, because short waits only add turns. It ends as soon as the command exits 0. Give the Bash tool a timeout of 600000 ms."
            ));
        }
        if now - held >= WATCH_HOLD_SECONDS {
            (io.hold)(target)?;
            held = (io.now)();
        }
        let left = (start + timeout as f64 - (io.now)()).max(0.0);
        (io.sleep)(left.min(UNTIL_SECONDS as f64));
    }
}

/// Run command once with `sh -c` in the caller's folder. Its exit and the last lines it printed.
fn until_check(command: &str, log: &Path, limit: u64) -> Res<(CheckExit, String)> {
    let cwd = std::env::current_dir().map_err(|e| fail(os_error(&e, None), 1))?;
    let argv = ["sh", "-c", command].map(String::from);
    let (exit, _) = run_check(&argv, &cwd, log, limit)?;
    let tail = log_tail(log);
    let _ = fs::remove_file(log);
    if exit == CheckExit::Missing {
        return Err(fail("cannot run sh, which --until needs on PATH", 1));
    }
    Ok((exit, tail.map_err(|e| fail(os_error(&e, Some(log)), 1))?))
}

/// The last UNTIL_LINES lines of a log, each safe to print, read from its last UNTIL_TAIL_BYTES.
fn log_tail(log: &Path) -> io::Result<String> {
    let mut file = fs::File::open(log)?;
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(UNTIL_TAIL_BYTES)))?;
    let mut bytes = Vec::new();
    file.take(UNTIL_TAIL_BYTES).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let lines = splitlines(&text, false);
    Ok(lines[lines.len().saturating_sub(UNTIL_LINES)..]
        .iter()
        .map(|l| printable_line(l, 300) + "\n")
        .collect())
}

/// The file that says command timed out for this job. The name holds a hash, never the command.
fn until_marker(temp: &Path, command: &str) -> PathBuf {
    temp.join(format!(
        "wait-until-{}.timeout",
        &sha(command.as_bytes())[..12]
    ))
}

/// What a session reads when a condition times out again: the board writes that park the job.
fn park_text(job_id: &str, now: i64) -> String {
    let resume = format_stamp(now + PARK_SECONDS);
    format!(
        r#"factory: this condition timed out again for {job_id}. Do not run this wait again.
Save your resume notes, park the job with one board write, then end your turn.
If it waits for an offline host:
  echo '{{"needs_host":"<host-id>","note":"waits for <host-id>"}}' | "$RUNTIME" board "$FACTORY" {job_id}
For any other condition, resume after this time:
  echo '{{"not_before":"{resume}","note":"waits for <condition>"}}' | "$RUNTIME" board "$FACTORY" {job_id}"#
    )
}

/// The exit of an `--until` wait that ended with code: a pass clears the marker, a first timeout
/// writes it, and a timeout that finds it exits REPEATED. A marker that cannot be written or
/// removed never changes the result.
fn until_exit(marker: &Path, job_id: &str, now: i64, code: i32) -> Res<()> {
    if code == 0 {
        let _ = fs::remove_file(marker);
        return Ok(());
    }
    if marker.exists() {
        return Err(fail(park_text(job_id, now), REPEATED));
    }
    let _ = fs::write(marker, "");
    Err(exit(code))
}

fn until_wait_cmd(call: &Call) -> Res<()> {
    let (command, timeout) = until_args(&call.args[1..])?;
    let (_, slug, job_id) = r2_target(&call.args[0], true)?;
    let temp = make_job_temp(&slug, &job_id)?;
    let log = temp.join(format!("wait-until-{}.log", std::process::id()));
    let origin = Instant::now();
    let io = Io {
        hold: &real_hold,
        now: &|| origin.elapsed().as_secs_f64(),
        sleep: &|s| thread::sleep(Duration::from_secs_f64(s)),
    };
    let (text, code) = until_run(
        &call.args[0],
        timeout,
        &io,
        &|| until_check(&command, &log, UNTIL_SECONDS),
        &|line| eprintln!("{line}"),
    )?;
    print!("{text}");
    until_exit(&until_marker(&temp, &command), &job_id, unix_now(), code)
}

pub fn wait_cmd(call: &Call) -> Res<()> {
    if call.args[0].starts_with("--") {
        return target_wait_cmd(call);
    }
    if call.args[1..].iter().any(|a| a == "--until") {
        return until_wait_cmd(call);
    }
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    let session = wake_session(|k| std::env::var(k).ok());
    let origin = Instant::now();
    let now = || origin.elapsed().as_secs_f64();
    let sleep = |s: f64| thread::sleep(Duration::from_secs_f64(s));
    let io = Io {
        hold: &real_hold,
        now: &now,
        sleep: &sleep,
    };
    print!(
        "{}",
        wait_run(
            &home,
            &slug,
            &job_id,
            &call.args[0],
            &call.args[1..],
            &io,
            &|files| {
                session.as_deref().is_some_and(|s| {
                    make_job_temp(&slug, &job_id).is_ok_and(|t| watched(&t, s, files))
                })
            },
            &|line| eprintln!("{line}"),
        )?
    );
    Ok(())
}

/// Run hold once when a session tag is set, then return one JSON line and the `status:` line when
/// every artifact has a valid first line, --timeout passes, or a file keeps an invalid non-empty
/// first line for two reads. A timeout puts the `activity:` line first. With floor set, watch_limit
/// raises a short --timeout, and say gets one line about it.
#[allow(clippy::too_many_arguments)]
fn watch_run(
    home: &Path,
    slug: &str,
    job_id: &str,
    target: &str,
    args: &[String],
    session: bool,
    io: &Io,
    rows: &AgentRows,
    tool: &AgentTool,
    floor: bool,
    say: &dyn Fn(&str),
) -> Res<String> {
    let (mut artifacts, mut timeout, mut watch_pr) = (Vec::new(), None, false);
    let (mut agent, mut server): (Option<&str>, Option<&str>) = (None, None);
    let mut output = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--pr" {
            if watch_pr {
                return Err(fail(format!("--pr given twice. {WATCH_USAGE}"), 2));
            }
            watch_pr = true;
            i += 1;
        } else if args[i] == "--timeout" {
            match (timeout, timeout_arg(args.get(i + 1), WATCH_MAX_TIMEOUT, 1)) {
                (None, Some(t)) => timeout = Some(t),
                _ => {
                    return Err(fail(
                        format!("--timeout takes one value from 1 to 7080 seconds. {WATCH_USAGE}"),
                        2,
                    ))
                }
            }
            i += 2;
        } else if args[i] == "--agent" {
            match (agent, args.get(i + 1)) {
                (None, Some(v)) if PASEO_ID.is_full(v) && !v.starts_with('-') => agent = Some(v),
                _ => {
                    return Err(fail(
                        format!("--agent takes one Paseo agent id. {WATCH_USAGE}"),
                        2,
                    ))
                }
            }
            i += 2;
        } else if args[i] == "--server" {
            match (server, args.get(i + 1)) {
                (None, Some(v)) if PASEO_ID.is_full(v) && !v.starts_with('-') => server = Some(v),
                _ => return Err(bad_server(WATCH_USAGE)),
            }
            i += 2;
        } else if args[i] == "--output" {
            output = Some(output_arg(output, args.get(i + 1), WATCH_USAGE)?);
            i += 2;
        } else if let Some(name) = artifact_name(&args[i]) {
            artifacts.push(name);
            i += 1;
        } else {
            return Err(fail(
                format!(
                    "bad artifact {}. {WAIT_NAMES} {WATCH_USAGE}",
                    repr(&args[i])
                ),
                2,
            ));
        }
    }
    if server.is_some() && agent.is_none() {
        return Err(bad_server(WATCH_USAGE));
    }
    if output.is_some() && agent.is_some() {
        return Err(fail(
            format!("pass --output or --agent, not both. {WATCH_USAGE}"),
            2,
        ));
    }
    if artifacts.is_empty() && !watch_pr && agent.is_none() {
        return Err(fail(WATCH_USAGE, 2));
    }
    if session {
        (io.hold)(target)?;
    } else {
        let board = read_job_board(home, job_id)?;
        let job = board["jobs"].as_array().and_then(|jobs| {
            jobs.iter()
                .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
        });
        let Some(job) = job else {
            return Err(fail(
                format!("no job {job_id} on the board. Nothing was written."),
                4,
            ));
        };
        let project = match job.get("project") {
            None | Some(Value::Null) => "None".to_string(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => dumps(other, DEFAULT),
        };
        if job.get("project").and_then(Value::as_str) != Some(slug) {
            return Err(fail(
                format!("{job_id} belongs to {project}, not {slug}"),
                2,
            ));
        }
    }
    let folder = home.join("jobs").join(slug).join(job_id);
    let mut pr_leg = if watch_pr {
        let mut host = ghpoll::Cached::new(home, PR_STATE_INTERVAL);
        let data = read_job_board(home, job_id)?;
        let pr = checks::pr_on_board(&data, home, slug, job_id, true)?;
        let md = project_files(home, slug)?.0;
        let meta = frontmatter(&md)
            .map_err(|e| fail(os_error(&e, Some(&md)), 1))?
            .0;
        let base = checks::pr_base(&mut host, &meta, &pr)?;
        let board_base = job_base(&data, job_id, &base)?;
        let handled = checks::job_handled(home, job_id)?;
        let org = fm_get(&meta, "buildkite_org").unwrap_or("").to_string();
        Some((host, pr, base, board_base, handled, org))
    } else {
        None
    };
    let start = (io.now)();
    let asked = timeout.unwrap_or(WATCH_MAX_TIMEOUT);
    let timeout = watch_limit(asked, floor, &artifacts, agent);
    let deadline = start + timeout as f64;
    let mut said = false;
    let mut bad_before: BTreeMap<String, String> = BTreeMap::new();
    let (mut reading, mut read_at, mut held_at) = (Value::Null, start, start);
    let (mut agent_status, mut agent_at, mut agent_stopped) = (Value::Null, start, false);
    let mut full = agent.unwrap_or_default().to_string();
    let mut updated = None;
    let head = worktree_head(home, slug, job_id);
    loop {
        let lines = job_file_lines(&folder, &artifacts)?;
        let bad: BTreeMap<String, String> = artifacts
            .iter()
            .filter_map(|a| {
                lines
                    .get(*a)
                    .filter(|l| !strip(l).is_empty() && !wait_valid(a, l))
                    .map(|l| (a.to_string(), l.clone()))
            })
            .collect();
        if let Some((host, pr, base, board_base, handled, org)) = &mut pr_leg {
            if (io.now)() >= read_at {
                reading = checks::pr_reading(host, home, pr, base, board_base, org, handled)?;
                read_at = (io.now)() + PR_STATE_INTERVAL;
            }
        }
        if let Some(id) = agent {
            let now = (io.now)();
            if now >= agent_at {
                if let Some(list) = rows(server, id)? {
                    let row = paseo_row(&full, &list)?;
                    full = full_id(full, row);
                    updated = updated_at(row);
                    agent_status = row.map_or(Value::from("missing"), |a| a["status"].clone());
                    agent_stopped = stopped(row);
                }
                agent_at = now + ALIVE_SECONDS;
            }
        }
        let event = if !artifacts.is_empty()
            && artifacts
                .iter()
                .all(|a| lines.get(*a).is_some_and(|l| wait_valid(a, l)))
        {
            "files"
        } else if bad.iter().any(|(a, line)| bad_before.get(a) == Some(line)) {
            "malformed"
        } else if truthy(&reading)
            && !matches!(reading["next"].as_str(), Some("wait" | "wait-base"))
        {
            "pr"
        } else if agent_stopped {
            "agent"
        } else if (io.now)() >= deadline {
            "timeout"
        } else {
            bad_before = bad;
            if timeout > asked && !said {
                said = true;
                say(&format!("factory: this watch runs up to {WAIT_TIMEOUT} s instead of {asked} s, because short waits only add turns. It still ends early when there is a result. Give the Bash tool a timeout of 600000 ms."));
            }
            let now = (io.now)();
            if session && now - held_at >= WATCH_HOLD_SECONDS {
                (io.hold)(target)?;
                held_at = now;
            }
            (io.sleep)(1.0);
            continue;
        };
        let mut files = Map::new();
        for a in &artifacts {
            files.insert(
                a.to_string(),
                lines
                    .get(*a)
                    .map_or(Value::Null, |l| Value::from(l.as_str())),
            );
        }
        let elapsed = ((io.now)() - start) as i64;
        let mut out = json!({"event": event, "files": files, "pr": reading, "elapsed": elapsed});
        if let Some(id) = agent {
            out["agent"] = json!({"id": id, "status": agent_status});
        }
        let mut pairs: Vec<(&str, &str)> = artifacts
            .iter()
            .map(|a| (*a, file_state(a, lines.get(*a).map(String::as_str))))
            .collect();
        if watch_pr {
            pairs.push(("pr", out["pr"]["next"].as_str().unwrap_or("unknown")));
        }
        if agent.is_some() {
            pairs.push((
                "agent",
                out["agent"]["status"].as_str().unwrap_or("unknown"),
            ));
        }
        if agent.is_some() && event == "agent" && agent_status == "missing" && server.is_none() {
            eprintln!("{}", missing_hint(&full));
        }
        let status = status_line(event, &format!("{slug}/{job_id}"), &pairs);
        let activity = if event == "timeout" {
            let seen = agent
                .map(|_| paseo_agent(updated, server, &full, tool))
                .or_else(|| output.map(output_activity));
            let commits = head.as_ref().and_then(new_commits);
            activity_line(seen.as_ref(), commits.as_ref(), unix_now())
                .map_or(String::new(), |line| line + "\n")
        } else {
            String::new()
        };
        return Ok(format!("{activity}{}\n{status}", dumps(&out, DEFAULT)));
    }
}

pub fn watch_cmd(call: &Call) -> Res<()> {
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    let _watching = cover_files(&slug, &job_id, &covered(&call.args[1..]));
    let session = session_set(std::env::var_os("FACTORY_SESSION"));
    let origin = Instant::now();
    let now = || origin.elapsed().as_secs_f64();
    let sleep = |s: f64| thread::sleep(Duration::from_secs_f64(s));
    let io = Io {
        hold: &real_hold,
        now: &now,
        sleep: &sleep,
    };
    // The parity harness pins the clock and needs short watches to time out.
    let floor = std::env::var_os("FACTORY_PARITY_NOW").is_none();
    print!(
        "{}",
        watch_run(
            &home,
            &slug,
            &job_id,
            &call.args[0],
            &call.args[1..],
            session,
            &io,
            &agent_rows,
            &paseo_tool,
            floor,
            &|line| eprintln!("{line}"),
        )?
    );
    Ok(())
}

/// Run hold first and every 600 seconds while waiting until all four review files of round N have a valid first line, writing the
/// board's rounds entry each time its verdicts change, and return one JSON line and the `status:` line. A file that keeps an
/// invalid non-empty first line for two reads, every pending reviewer's Paseo worker on server
/// stopping, or --timeout passing, also ends it.
/// It also calls say with one line each time a reviewer's valid verdict first appears or changes.
#[allow(clippy::too_many_arguments)]
fn round_wait_run(
    home: &Path,
    slug: &str,
    job_id: &str,
    target: &str,
    args: &[String],
    io: &Io,
    say: &dyn Fn(&str),
    server: Option<&str>,
    paseo: &dyn Fn() -> Option<Value>,
) -> Res<String> {
    if !ROUND.is_full(&args[0]) {
        return Err(fail(
            format!("bad round {}. {ROUND_WAIT_USAGE}", repr(&args[0])),
            2,
        ));
    }
    let n: usize = args[0].parse().unwrap_or(usize::MAX);
    let rest = &args[1..];
    let mut timeout = WATCH_MAX_TIMEOUT;
    if !rest.is_empty() {
        match timeout_arg(rest.get(1), WATCH_MAX_TIMEOUT, 1) {
            Some(t) if rest.len() == 2 && rest[0] == "--timeout" => timeout = t,
            _ => {
                return Err(fail(
                    format!("--timeout takes one value from 1 to 7080 seconds. {ROUND_WAIT_USAGE}"),
                    2,
                ))
            }
        }
    }
    (io.hold)(target)?;
    let board_rounds = || -> Res<Vec<Value>> {
        let board = read_job_board(home, job_id)?;
        let job = board["jobs"].as_array().and_then(|jobs| {
            jobs.iter()
                .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
        });
        match job.and_then(|j| j.get("rounds")).and_then(Value::as_array) {
            Some(rounds) if rounds.len() >= n => Ok(rounds.clone()),
            _ => Err(fail(
                format!("{job_id} has no rounds entry {n} on the board. Nothing was written."),
                4,
            )),
        }
    };
    let reviewers_of = |entry: &Value| -> Map<String, Value> {
        entry
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| REVIEWERS.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    let mut written = Value::Object(reviewers_of(&board_rounds()?[n - 1]));
    let board_job = || -> Res<Value> {
        let board = read_job_board(home, job_id)?;
        Ok(board["jobs"]
            .as_array()
            .and_then(|jobs| jobs.iter().find(|j| j["id"] == job_id))
            .cloned()
            .unwrap_or(Value::Null))
    };
    let mut agents = match server {
        Some(server) => paseo_reviewers(&board_job()?, n, server),
        None => BTreeMap::new(),
    };
    let folder = home.join("jobs").join(slug).join(job_id);
    let artifacts: Vec<String> = REVIEWERS
        .iter()
        .map(|r| format!("round-{n}/review-{r}.md"))
        .collect();
    let names: Vec<&str> = artifacts.iter().map(String::as_str).collect();
    let start = (io.now)();
    let deadline = start + timeout as f64;
    let mut held_at = start;
    let mut checked_at = start;
    let mut bad_before: BTreeMap<String, String> = BTreeMap::new();
    let mut said: BTreeMap<&str, String> = BTreeMap::new();
    loop {
        let lines = job_file_lines(&folder, &names)?;
        let valid: BTreeMap<&str, &String> = names
            .iter()
            .filter_map(|a| lines.get(*a).filter(|l| wait_valid(a, l)).map(|l| (*a, l)))
            .collect();
        let mut verdicts = Map::new();
        for (r, a) in REVIEWERS.iter().zip(&names) {
            let v = valid.get(a).map_or("pending", |l| &l["VERDICT: ".len()..]);
            verdicts.insert(r.to_string(), Value::from(v));
        }
        let verdicts = Value::Object(verdicts);
        if !py_eq(&verdicts, &written) {
            let mut rounds = board_rounds()?;
            let mut entry: Map<String, Value> = rounds[n - 1]
                .as_object()
                .into_iter()
                .flatten()
                .filter(|(k, _)| !REVIEWERS.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            entry.extend(verdicts.as_object().unwrap().clone());
            rounds[n - 1] = Value::Object(entry);
            let mut patch = Map::new();
            patch.insert("rounds".into(), Value::Array(rounds));
            let opts = claims::WriteOpts {
                show: false,
                verdict: None,
                rewrite_round: Some(n),
            };
            claims::board_write(home, job_id, patch, &opts)?;
            written = verdicts.clone();
        }
        for r in REVIEWERS {
            let v = verdicts[r].as_str().unwrap_or_default();
            if v != "pending" && said.get(r).map(String::as_str) != Some(v) {
                let secs = ((io.now)() - start) as i64;
                say(&format!("review-{r}: {v} at {secs}s\n"));
                said.insert(r, v.to_string());
            }
        }
        let bad: BTreeMap<String, String> = lines
            .iter()
            .filter(|(a, l)| !strip(l).is_empty() && !valid.contains_key(a.as_str()))
            .map(|(a, l)| (a.clone(), l.clone()))
            .collect();
        let pending: Vec<&str> = REVIEWERS
            .into_iter()
            .filter(|r| verdicts[*r] == "pending")
            .collect();
        let malformed = bad.iter().any(|(a, line)| bad_before.get(a) == Some(line));
        let mut gone = false;
        if let Some(server) = server.filter(|_| !pending.is_empty() && !malformed) {
            let now = (io.now)();
            if now - checked_at >= ALIVE_SECONDS && pending.iter().all(|r| agents.contains_key(r)) {
                checked_at = now;
                if let Some(list) = paseo() {
                    // A recorded id that fits several agents counts as still running.
                    let all_stopped = |agents: &BTreeMap<&str, String>| {
                        pending.iter().all(|r| {
                            agents
                                .get(r)
                                .is_some_and(|a| paseo_row(a, &list).is_ok_and(stopped))
                        })
                    };
                    if all_stopped(&agents) {
                        let fresh = paseo_reviewers(&board_job()?, n, server);
                        gone = pending.iter().all(|r| fresh.get(r) == agents.get(r))
                            && all_stopped(&fresh)
                            && job_file_lines(&folder, &names)? == lines;
                        agents = fresh;
                    }
                }
            }
        }
        let event = if valid.len() == names.len() {
            "round"
        } else if malformed {
            "malformed"
        } else if gone {
            "gone"
        } else if (io.now)() >= deadline {
            "timeout"
        } else {
            bad_before = bad;
            let now = (io.now)();
            if now - held_at >= WATCH_HOLD_SECONDS {
                (io.hold)(target)?;
                held_at = now;
            }
            (io.sleep)(1.0);
            continue;
        };
        let mut files = Map::new();
        for a in &names {
            files.insert(
                a.to_string(),
                lines
                    .get(*a)
                    .map_or(Value::Null, |l| Value::from(l.as_str())),
            );
        }
        let elapsed = ((io.now)() - start) as i64;
        let mut out = json!({"event": event, "round": n, "verdicts": verdicts, "files": files, "elapsed": elapsed});
        let missing: Vec<String> = pending.iter().map(|r| format!("review-{r}")).collect();
        if event == "gone" {
            say(&format!(
                "stopped without a verdict: {}\n",
                missing.join(", ")
            ));
            out["gone"] = json!(pending);
        } else if event == "timeout" {
            say(&format!("still waiting on {}\n", missing.join(", ")));
        }
        let round = n.to_string();
        let mut pairs = vec![("round", round.as_str())];
        for (r, a) in REVIEWERS.into_iter().zip(&names) {
            let state = if event == "gone" && pending.contains(&r) {
                "gone"
            } else {
                file_state(a, lines.get(*a).map(String::as_str))
            };
            pairs.push((r, state));
        }
        let status = status_line(event, &format!("{slug}/{job_id}"), &pairs);
        return Ok(format!("{}\n{status}", dumps(&out, DEFAULT)));
    }
}

pub fn round_wait_cmd(call: &Call) -> Res<()> {
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    let round = &call.args[1];
    let files = if ROUND.is_full(round) {
        REVIEWERS
            .map(|r| format!("round-{round}/review-{r}.md"))
            .to_vec()
    } else {
        Vec::new()
    };
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let _watching = cover_files(&slug, &job_id, &files);
    let origin = Instant::now();
    let now = || origin.elapsed().as_secs_f64();
    let sleep = |s: f64| thread::sleep(Duration::from_secs_f64(s));
    let io = Io {
        hold: &real_hold,
        now: &now,
        sleep: &sleep,
    };
    let say = |line: &str| {
        print!("{line}");
        let _ = io::stdout().flush();
    };
    print!(
        "{}",
        round_wait_run(
            &home,
            &slug,
            &job_id,
            &call.args[0],
            &call.args[1..],
            &io,
            &say,
            paseo_server().as_deref(),
            &|| paseo_ls(&[]),
        )?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[cfg(unix)]
    #[test]
    fn non_utf8_session_counts_as_set() {
        use std::os::unix::ffi::OsStrExt;
        assert!(session_set(Some(
            std::ffi::OsStr::from_bytes(b"\xff").to_os_string()
        )));
        assert!(!session_set(Some(OsString::new())));
        assert!(!session_set(None));
    }

    use crate::shared::exit::exit;
    use crate::shared::fs::temp_dir;
    use crate::shared::proc::git;
    use crate::shared::time::PINNED_NOW;

    /// A temp home holding `jobs/sample/<job>/round-1`, and that job folder.
    fn home(name: &str, job: &str) -> (PathBuf, PathBuf) {
        let home = temp_dir(name);
        let folder = home.join("jobs/sample").join(job);
        fs::create_dir_all(folder.join("round-1")).unwrap();
        (home, folder)
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn no_hold(_: &str) -> Res<()> {
        Ok(())
    }

    fn wait(home: &Path, args: &[&str], io: &Io) -> Res<String> {
        wait_run(
            home,
            "sample",
            "001-sample-job",
            "sample/001-sample-job",
            &strings(args),
            io,
            &|_| false,
            &|_| {},
        )
    }

    /// `wait` with a watch that covers files while covered says so, and the lines it said.
    fn wait_covered(
        home: &Path,
        args: &[&str],
        io: &Io,
        covered: &dyn Fn(&[&str]) -> bool,
    ) -> (Res<String>, Vec<String>) {
        let said = RefCell::new(Vec::new());
        let out = wait_run(
            home,
            "sample",
            "001-sample-job",
            "sample/001-sample-job",
            &strings(args),
            io,
            covered,
            &|line| said.borrow_mut().push(line.to_string()),
        );
        (out, said.into_inner())
    }

    #[test]
    fn wait_watched_ends_at_once() {
        let (home, folder) = home("wait-watched-ends", "001-sample-job");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| panic!("slept"),
        };
        for timeout in [
            &[][..],
            &["--timeout", "0"],
            &["--timeout", "14"],
            &["--timeout", "600"],
        ] {
            let args = [&["build.md", "spec.md"], timeout].concat();
            let (out, said) =
                wait_covered(&home, &args, &io, &|files| files == ["build.md", "spec.md"]);
            let e = out.unwrap_err();
            assert_eq!(
                (e.code, e.stderr.as_str(), said.len()),
                (11, "factory: this session's running watch already covers build.md, spec.md. Stop here: do not wait again, and end your turn if no other work is ready. The watch's completion notification wakes this session.\n", 0)
            );
        }
        fs::write(folder.join("build.md"), "draft\n").unwrap();
        let (out, said) = wait_covered(&home, &["build.md"], &io, &|_| true);
        assert_eq!((out.unwrap_err().code, said.len()), (11, 0));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_watched_holds_first() {
        let (home, _) = home("wait-watched-hold", "001-sample-job");
        for (held, code) in [(None, 11), (Some(6), 6)] {
            let holds = Cell::new(0);
            let hold = |_: &str| {
                holds.set(holds.get() + 1);
                held.map_or(Ok(()), |code| Err(exit(code)))
            };
            let io = Io {
                hold: &hold,
                now: &|| 0.0,
                sleep: &|_| panic!("slept"),
            };
            let (out, _) = wait_covered(&home, &["build.md", "--hold"], &io, &|_| {
                assert_eq!(holds.get(), 1);
                true
            });
            assert_eq!((out.unwrap_err().code, holds.get()), (code, 1));
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_watched_leaves_other_waits() {
        let (home, folder) = home("wait-watched-others", "001-sample-job");
        fs::write(folder.join("decision.md"), "APPROVE\n").unwrap();
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| panic!("slept"),
        };
        let (out, said) = wait_covered(&home, &["decision.md"], &io, &|_| true);
        assert_eq!(out.unwrap(), "decision.md: APPROVE\n");
        assert_eq!(said.len(), 0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_watched_sees_a_late_watch() {
        let (home, _) = home("wait-watched-late", "001-sample-job");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let (out, _) = wait_covered(&home, &["build.md"], &io, &|_| clock.get() >= 3.0);
        assert_eq!((out.unwrap_err().code, clock.get()), (11, 3.0));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_short_timeout_runs_540() {
        let (home, _) = home("wait-short-runs", "001-sample-job");
        for (timeout, end, raised) in [
            (Some("1"), 540.0, true),
            (Some("14"), 540.0, true),
            (Some("60"), 540.0, true),
            (Some("240"), 540.0, true),
            (Some("539"), 540.0, true),
            (Some("540"), 540.0, false),
            (Some("600"), 600.0, false),
            (None, 540.0, false),
            (Some("0"), 0.0, false),
        ] {
            let clock = Cell::new(0.0);
            let io = Io {
                hold: &no_hold,
                now: &|| clock.get(),
                sleep: &|s| clock.set(clock.get() + s),
            };
            let mut args = vec!["build.md"];
            args.extend(timeout.into_iter().flat_map(|t| ["--timeout", t]));
            let (out, said) = wait_covered(&home, &args, &io, &|_| false);
            assert_eq!(
                (out.unwrap_err().code, clock.get()),
                (3, end),
                "{timeout:?}"
            );
            let line = timeout.filter(|_| raised).map(|t| {
                format!("factory: this wait runs up to 540 s instead of {t} s, because short waits only add turns. It ends as soon as every file is valid. Give the Bash tool a timeout of 600000 ms.")
            });
            assert_eq!(said, Vec::from_iter(line), "{timeout:?}");
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_short_timeout_ends_when_the_file_lands() {
        let (home, folder) = home("wait-short-lands", "001-sample-job");
        let clock = Cell::new(0.0);
        let sleep = |s: f64| {
            clock.set(clock.get() + s);
            if clock.get() == 100.0 {
                fs::write(folder.join("decision.md"), "APPROVE\n").unwrap();
            }
        };
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &sleep,
        };
        let args = ["decision.md", "--timeout", "14"];
        assert_eq!(wait(&home, &args, &io).unwrap(), "decision.md: APPROVE\n");
        assert_eq!(clock.get(), 100.0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_watch_lock_is_per_session() {
        let temp = temp_dir("wait-watch-lock");
        let (own, other) = ("s-demo-1", "s-demo-2");
        let files = ["build.md", "round-1/review-code.md"];
        assert!(!watched(&temp, own, &files));
        let target = "sample/042-sample-export";
        let first = lock_files(&temp, own, target, &files);
        for file in files {
            assert_eq!(
                fs::read_to_string(watch_lock(&temp, own, file)).unwrap(),
                format!("{target} {file}\n")
            );
        }
        assert!(watched(&temp, own, &files));
        assert!(!watched(&temp, other, &files));
        assert!(!watched(
            &temp,
            own,
            &["build.md", "round-1/review-code.md", "spec.md"]
        ));
        let second = lock_files(&temp, own, target, &["build.md"]);
        drop(first);
        assert!(watched(&temp, own, &["build.md"]));
        drop(second);
        // Another test's child process can hold the file between fork and exec.
        let end = Instant::now() + Duration::from_secs(10);
        while watched(&temp, own, &["build.md"]) && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!watched(&temp, own, &["build.md"]));
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn wait_covered_names() {
        for (args, want) in [
            (&["build"][..], &["build.md"][..]),
            (&["--pr"], &["pr"]),
            (&["--pr", "spec.md", "--timeout", "60"], &["spec.md", "pr"]),
            (&["--agent", "a-demo-1"], &[]),
        ] {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            assert_eq!(covered(&args), want);
        }
        assert_eq!(artifact_name("pr"), None);
    }

    #[test]
    fn wait_watch_session_names() {
        for (claude, factory, want) in [
            (Some("s-demo-1"), Some("s-demo-2"), Some("s-demo-1")),
            (Some(""), Some("s-demo-2"), Some("s-demo-2")),
            (None, Some("s-demo-2"), Some("s-demo-2")),
            (Some("s-demo-1"), None, Some("s-demo-1")),
            (Some(""), Some(""), None),
            (None, None, None),
        ] {
            let var = |k: &str| match k {
                "CLAUDE_CODE_SESSION_ID" => claude.map(String::from),
                "FACTORY_SESSION" => factory.map(String::from),
                _ => None,
            };
            assert_eq!(wake_session(var).as_deref(), want);
        }
    }

    #[test]
    fn wait_default_timeout_is_540() {
        let (home, _) = home("wait-default", "001-sample-job");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let e = wait(&home, &["decision.md"], &io).unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (3, "still missing: decision.md\n")
        );
        assert_eq!(clock.get(), 540.0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_sees_a_file_that_lands() {
        let (home, folder) = home("wait-lands", "001-sample-job");
        let clock = Cell::new(0.0);
        let sleep = |s: f64| {
            clock.set(clock.get() + s);
            if clock.get() == 3.0 {
                fs::write(folder.join("decision.md"), "APPROVE\n").unwrap();
            }
        };
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &sleep,
        };
        assert_eq!(
            wait(&home, &["decision.md", "--timeout", "5"], &io).unwrap(),
            "decision.md: APPROVE\n"
        );
        assert_eq!(clock.get(), 3.0);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_hold_runs_once_before_reading() {
        let (home, folder) = home("wait-hold", "001-sample-job");
        let decision = folder.join("decision.md");
        fs::write(&decision, "APPROVE\n").unwrap();
        let seen = RefCell::new(Vec::new());
        let hold = |target: &str| {
            seen.borrow_mut()
                .push((target.to_string(), fs::read_to_string(&decision).unwrap()));
            fs::write(&decision, "CHANGES\n").unwrap();
            Ok(())
        };
        let io = Io {
            hold: &hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        assert_eq!(
            wait(&home, &["decision.md", "--hold", "--timeout", "0"], &io).unwrap(),
            "decision.md: CHANGES\n"
        );
        assert_eq!(
            *seen.borrow(),
            [("sample/001-sample-job".to_string(), "APPROVE\n".to_string())]
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_hold_exit_stops() {
        let (home, folder) = home("wait-hold-exit", "001-sample-job");
        fs::write(folder.join("decision.md"), "APPROVE\n").unwrap();
        let io = Io {
            hold: &|_| Err(exit(6)),
            now: &|| 0.0,
            sleep: &|_| {},
        };
        assert_eq!(
            wait(&home, &["decision.md", "--hold"], &io)
                .unwrap_err()
                .code,
            6
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn wait_linked_file_exits_6() {
        let (home, folder) = home("wait-link", "001-sample-job");
        fs::write(home.join("elsewhere.md"), "APPROVE\n").unwrap();
        std::os::unix::fs::symlink(home.join("elsewhere.md"), folder.join("decision.md")).unwrap();
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let e = wait(&home, &["decision.md", "--timeout", "0"], &io).unwrap_err();
        assert_eq!(e.code, 6);
        assert!(e.stderr.contains("symlink or junction"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_unfinished_build_says_so() {
        let (home, folder) = home("wait-unfinished", "001-sample-job");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        fs::write(folder.join("build.md"), "## Run 1\n\n### Routing\n").unwrap();
        let e = wait(&home, &["build.md", "--timeout", "0"], &io).unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (
                5,
                "no valid first line: build.md latest run section is not filled in yet\n"
            )
        );
        fs::write(folder.join("build.md"), "").unwrap();
        let e = wait(&home, &["build.md", "--timeout", "0"], &io).unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (5, "no valid first line: build.md reads \"\"\n")
        );
        fs::remove_dir_all(home).unwrap();
    }

    /// A git worktree for sample/<job> under home, with one commit.
    fn job_worktree(home: &Path, job: &str) -> PathBuf {
        let wt = home.join("worktrees/sample").join(job);
        fs::create_dir_all(&wt).unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.name", "Sample"],
            &["config", "user.email", "sample@example.test"],
            &["commit", "-q", "--allow-empty", "-m", "Start"],
        ] {
            git(&wt, args);
        }
        wt
    }

    const UNTESTED: &str = "## Run 1\n\nRouting: synthetic\n\n### Assertion ledger\n\n| 2 | Header row is present | untested | pending |\n";

    #[test]
    fn wait_timeout_prints_activity() {
        let (home, folder) = home("wait-activity", "001-sample-job");
        let wt = job_worktree(&home, "001-sample-job");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| {
                if clock.get() == 0.0 {
                    git(
                        &wt,
                        &[
                            "commit",
                            "-q",
                            "--allow-empty",
                            "-m",
                            "Add the export route",
                        ],
                    );
                }
                clock.set(clock.get() + s);
            },
        };
        let e = wait(&home, &["build.md", "--timeout", "0"], &io).unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (3, "still missing: build.md\nactivity: new_commits=0\n")
        );
        fs::write(folder.join("build.md"), UNTESTED).unwrap();
        let missing = home.join("missing.output");
        let args = [
            "build.md",
            "--output",
            missing.to_str().unwrap(),
            "--timeout",
            "5",
        ];
        let e = wait(&home, &args, &io).unwrap_err();
        let sha = git(&wt, &["rev-parse", "--short", "HEAD"]);
        assert_eq!(
            (e.code, e.stderr),
            (5, format!("no valid first line: build.md latest run still has untested rows: 2\nactivity: last_activity=unknown quiet=unknown last_tool=unknown new_commits=1 latest=\"{sha} Add the export route\"\n"))
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_timeout_prints_activity() {
        let (home, folder) = home("watch-activity", "042-sample-export");
        PINNED_NOW.with(|p| p.set(Some(1_798_120_920)));
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        fs::write(folder.join("build.md"), UNTESTED).unwrap();
        let json = "{\"event\": \"timeout\", \"files\": {\"build.md\": \"\"}, \"pr\": null, \"elapsed\": 540";
        let status = "status: timeout sample/042-sample-export build.md=pending";
        assert_eq!(
            watch(&home, &["build.md", "--timeout", "60"], &io).unwrap(),
            format!("{json}}}\n{status}\n")
        );
        let transcript = home.join("a1.output");
        fs::write(&transcript, "{\"type\": \"assistant\", \"message\": {\"content\": [{\"type\": \"tool_use\", \"name\": \"Bash\"}]}}\n").unwrap();
        let output = [
            "build.md",
            "--timeout",
            "60",
            "--output",
            transcript.to_str().unwrap(),
        ];
        let out = watch(&home, &output, &io).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "{out}");
        assert!(lines[0].starts_with("activity: last_activity=2"), "{out}");
        assert!(lines[0].ends_with("s last_tool=Bash"), "{out}");
        assert_eq!(lines[1..], [&format!("{json}}}"), status]);

        job_worktree(&home, "042-sample-export");
        let paseo = || {
            Some(
                json!([{"id": "a1b2c3d4", "status": "running", "updatedAt": "2026-12-24T14:01:20.123Z"}]),
            )
        };
        let agent = ["build.md", "--timeout", "60", "--agent", "a1b2c3"];
        assert_eq!(
            watch_paseo(&home, &agent, &io, &paseo).unwrap(),
            format!("activity: last_activity=2026-12-24T14:01:20Z quiet=40s last_tool=tool-a1b2c3d4 new_commits=0\n{json}, \"agent\": {{\"id\": \"a1b2c3\", \"status\": \"running\"}}}}\n{status} agent=running\n")
        );
        let remote = [&agent[..], &["--server", "srv_far"]].concat();
        let out = watch_paseo(&home, &remote, &io, &paseo).unwrap();
        assert!(out.contains(" quiet=40s last_tool=unknown "), "{out}");

        let idle = || Some(json!([{"id": "a1b2c3", "status": "idle"}]));
        let out = watch_paseo(&home, &agent, &io, &idle).unwrap();
        assert!(out.starts_with("{\"event\": \"agent\""), "{out}");
        fs::write(folder.join("build.md"), "## Run 1\n\nRouting: synthetic\n").unwrap();
        let out = watch(&home, &output, &io).unwrap();
        assert!(out.starts_with("{\"event\": \"files\""), "{out}");
        assert!(!out.contains("activity:"), "{out}");
        PINNED_NOW.with(|p| p.set(None));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_limit_raises_only_agent_waits() {
        let file = &["build.md"][..];
        for (asked, floor, files, agent, runs) in [
            (1, true, file, None, 540),
            (539, true, file, None, 540),
            (540, true, file, None, 540),
            (7080, true, file, None, 7080),
            (25, true, &[][..], Some("a1b2c3"), 540),
            (25, true, &[][..], None, 25),
            (25, false, file, Some("a1b2c3"), 25),
        ] {
            assert_eq!(watch_limit(asked, floor, files, agent), runs, "{asked}");
        }
    }

    #[test]
    fn watch_short_timeout_runs_540() {
        let (home, folder) = home("watch-short", "042-sample-export");
        let run = |args: &[&str], floor: bool, lands: f64, idle: f64| {
            let clock = Cell::new(0.0);
            let said = RefCell::new(Vec::new());
            let sleep = |s: f64| {
                clock.set(clock.get() + s);
                if clock.get() == lands {
                    fs::write(folder.join("decision.md"), "APPROVE\n").unwrap();
                }
            };
            let io = Io {
                hold: &no_hold,
                now: &|| clock.get(),
                sleep: &sleep,
            };
            let rows = |_: Option<&str>, _: &str| {
                let status = if clock.get() >= idle {
                    "idle"
                } else {
                    "running"
                };
                Ok(Some(json!([{"id": "a1b2c3", "status": status}])))
            };
            let out = watch_run(
                &home,
                "sample",
                "042-sample-export",
                "sample/042-sample-export",
                &strings(args),
                true,
                &io,
                &rows,
                &|_| None,
                floor,
                &|line| said.borrow_mut().push(line.to_string()),
            )
            .unwrap();
            let status = out.lines().last().unwrap().to_string();
            (status, clock.get(), said.into_inner())
        };
        let never = f64::INFINITY;
        let line = |t: &str| {
            format!("factory: this watch runs up to 540 s instead of {t} s, because short waits only add turns. It still ends early when there is a result. Give the Bash tool a timeout of 600000 ms.")
        };
        let pending = "status: timeout sample/042-sample-export decision.md=pending";
        for t in ["1", "25", "55", "539"] {
            let (status, end, said) = run(&["decision.md", "--timeout", t], true, never, never);
            assert_eq!((status.as_str(), end), (pending, 540.0), "{t}");
            assert_eq!(said, [line(t)]);
        }
        for (args, floor, end) in [
            (&["decision.md", "--timeout", "540"][..], true, 540.0),
            (&["decision.md"], true, 7080.0),
            (&["decision.md", "--timeout", "25"], false, 25.0),
        ] {
            let out = run(args, floor, never, never);
            assert_eq!(out, (pending.to_string(), end, vec![]), "{args:?}");
        }
        let agent = ["--agent", "a1b2c3", "--timeout", "25"];
        let (status, end, said) = run(&agent, true, never, 100.0);
        assert!(status.starts_with("status: agent "), "{status}");
        assert!((100.0..540.0).contains(&end), "{end}");
        assert_eq!(said, [line("25")]);
        assert_eq!(run(&agent, true, never, 0.0).2, Vec::<String>::new());

        let args = ["decision.md", "--timeout", "25"];
        let done = "status: files sample/042-sample-export decision.md=APPROVE".to_string();
        assert_eq!(
            run(&args, true, 100.0, never),
            (done.clone(), 100.0, vec![line("25")])
        );
        assert_eq!(run(&args, true, never, never), (done, 0.0, vec![]));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn output_option_usage() {
        let (home, _) = home("output-usage", "042-sample-export");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let code = |r: Res<String>| r.map_err(|e| (e.code, e.stderr)).unwrap_err();
        for args in [
            &["build.md", "--output"][..],
            &["build.md", "--output", ""],
            &["build.md", "--output", "--hold"],
            &["build.md", "--output", "a", "--output", "b"],
        ] {
            let why = |usage| (2, format!("--output takes one path. {usage}\n"));
            assert_eq!(code(wait(&home, args, &io)), why(WAIT_USAGE));
            assert_eq!(code(watch(&home, args, &io)), why(WATCH_USAGE));
        }
        assert_eq!(
            code(watch(&home, &["--output", "a", "--agent", "a1b2c3"], &io)),
            (
                2,
                format!("pass --output or --agent, not both. {WATCH_USAGE}\n")
            )
        );
        assert_eq!(
            code(watch(&home, &["--output", "a"], &io)),
            (2, format!("{WATCH_USAGE}\n"))
        );
        fs::remove_dir_all(home).unwrap();
    }

    fn watch(home: &Path, args: &[&str], io: &Io) -> Res<String> {
        watch_run(
            home,
            "sample",
            "042-sample-export",
            "sample/042-sample-export",
            &strings(args),
            true,
            io,
            &|_, _| Ok(None),
            &|_| None,
            true,
            &|_| {},
        )
    }

    fn watch_paseo(
        home: &Path,
        args: &[&str],
        io: &Io,
        paseo: &dyn Fn() -> Option<Value>,
    ) -> Res<String> {
        watch_run(
            home,
            "sample",
            "042-sample-export",
            "sample/042-sample-export",
            &strings(args),
            true,
            io,
            &|_, _| Ok(paseo()),
            &|id| Some(format!("tool-{id}")),
            true,
            &|_| {},
        )
    }

    #[test]
    fn watch_agent_idle_ends_wait() {
        let (home, _) = home("watch-agent-idle", "042-sample-export");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let paseo = || {
            let status = if clock.get() < 720.0 {
                "running"
            } else {
                "idle"
            };
            Some(json!([{"id": "a1b2c3", "status": status}]))
        };
        assert_eq!(
            watch_paseo(&home, &["build.md", "--agent", "a1b2c3", "--timeout", "7080"], &io, &paseo).unwrap(),
            "{\"event\": \"agent\", \"files\": {\"build.md\": null}, \"pr\": null, \"elapsed\": 720, \"agent\": {\"id\": \"a1b2c3\", \"status\": \"idle\"}}\nstatus: agent sample/042-sample-export build.md=pending agent=idle\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_agent_missing_ends_wait() {
        let (home, _) = home("watch-agent-missing", "042-sample-export");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        assert_eq!(
            watch_paseo(&home, &["--agent", "a1b2c3"], &io, &|| Some(json!([]))).unwrap(),
            "{\"event\": \"agent\", \"files\": {}, \"pr\": null, \"elapsed\": 0, \"agent\": {\"id\": \"a1b2c3\", \"status\": \"missing\"}}\nstatus: agent sample/042-sample-export agent=missing\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_agent_stays_on_the_first_match() {
        let (home, _) = home("watch-agent-short", "042-sample-export");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let paseo = || {
            let id = if clock.get() < 30.0 {
                "a1b2c3d4"
            } else {
                "a1b2c3ff"
            };
            Some(json!([{"id": id, "status": "running"}]))
        };
        let out = watch_paseo(&home, &["--agent", "a1b2c3"], &io, &paseo).unwrap();
        assert!(
            out.ends_with("\"elapsed\": 30, \"agent\": {\"id\": \"a1b2c3\", \"status\": \"missing\"}}\nstatus: agent sample/042-sample-export agent=missing\n"),
            "{out}"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_agent_paseo_failure_waits() {
        let (home, _) = home("watch-agent-failure", "042-sample-export");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        assert_eq!(
            watch_paseo(&home, &["--agent", "a1b2c3", "--timeout", "540"], &io, &|| None).unwrap(),
            "activity: last_activity=unknown quiet=unknown last_tool=tool-a1b2c3\n{\"event\": \"timeout\", \"files\": {}, \"pr\": null, \"elapsed\": 540, \"agent\": {\"id\": \"a1b2c3\", \"status\": null}}\nstatus: timeout sample/042-sample-export agent=unknown\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_agent_file_wins() {
        let (home, folder) = home("watch-agent-file", "042-sample-export");
        fs::write(folder.join("build.md"), "## Run 1\n\nRouting: synthetic\n").unwrap();
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let paseo = || Some(json!([{"id": "a1b2c3", "status": "idle"}]));
        assert!(
            watch_paseo(&home, &["build.md", "--agent", "a1b2c3"], &io, &paseo)
                .unwrap()
                .starts_with("{\"event\": \"files\"")
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_build_waits_for_filled_run() {
        let (home, folder) = home("watch-build-filled", "042-sample-export");
        let half = "## Run 1\n\nRouting: synthetic\n\n### Tasks and commits\n\n- Task 1\n\n### Verification\n\n### Left open\n\nNone.\n";
        let clock = Cell::new(0.0);
        let sleep = |s: f64| {
            clock.set(clock.get() + s);
            if clock.get() == 300.0 {
                fs::write(folder.join("build.md"), half).unwrap();
            }
            if clock.get() == 720.0 {
                let full = half.replace("### Verification\n", "### Verification\n\nNone.\n");
                fs::write(folder.join("build.md"), full).unwrap();
            }
        };
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &sleep,
        };
        let out = watch(&home, &["build.md", "--timeout", "7080"], &io).unwrap();
        assert!(out.starts_with("{\"event\": \"files\""), "{out}");
        assert!(out.contains("\"elapsed\": 720"), "{out}");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_agent_background_work_keeps_waiting() {
        let (home, _) = home("watch-agent-background", "042-sample-export");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let paseo = || {
            let count = if clock.get() < 720.0 { 1 } else { 0 };
            Some(json!([{"id": "a1b2c3", "status": "idle", "backgroundWork": {"count": count}}]))
        };
        assert!(watch_paseo(
            &home,
            &["--agent", "a1b2c3", "--timeout", "7080"],
            &io,
            &paseo
        )
        .unwrap()
        .starts_with("{\"event\": \"agent\", \"files\": {}, \"pr\": null, \"elapsed\": 720,"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_agent_rejects_bad_id() {
        let (home, _) = home("watch-agent-rejects", "042-sample-export");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        for args in [
            &["--agent", "-x"][..],
            &["--agent", "a b"],
            &["--agent"],
            &["--agent", "a1b2c3", "--agent", "a1b2c3"],
        ] {
            let e = watch(&home, args, &io).unwrap_err();
            assert_eq!(
                (e.code, e.stderr),
                (
                    2,
                    format!("--agent takes one Paseo agent id. {WATCH_USAGE}\n")
                )
            );
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_file_lands_at_212() {
        let (home, folder) = home("watch-lands", "042-sample-export");
        let clock = Cell::new(0.0);
        let sleep = |s: f64| {
            clock.set(clock.get() + s);
            if clock.get() == 212.0 {
                fs::write(folder.join("spec.md"), "# Spec: sample export\n").unwrap();
            }
        };
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &sleep,
        };
        assert_eq!(
            watch(&home, &["spec.md"], &io).unwrap(),
            "{\"event\": \"files\", \"files\": {\"spec.md\": \"# Spec: sample export\"}, \"pr\": null, \"elapsed\": 212}\nstatus: files sample/042-sample-export spec.md=ok\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_walkthrough_artifacts() {
        let (home, folder) = home("watch-walkthrough", "042-sample-export");
        fs::write(
            folder.join("walkthrough.html"),
            "<!doctype html>\n<title>Spec walkthrough</title>\n",
        )
        .unwrap();
        fs::write(
            folder.join("build.walkthrough.html"),
            "<!doctype html>\n<title>Build walkthrough</title>\n",
        )
        .unwrap();
        fs::write(
            folder.join("spec.html"),
            "<!doctype html>\n<title>Spec</title>\n",
        )
        .unwrap();
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        assert_eq!(
            watch(&home, &["walkthrough.html", "build.walkthrough.html", "spec.html"], &io).unwrap(),
            "{\"event\": \"files\", \"files\": {\"walkthrough.html\": \"<!doctype html>\", \"build.walkthrough.html\": \"<!doctype html>\", \"spec.html\": \"<!doctype html>\"}, \"pr\": null, \"elapsed\": 0}\nstatus: files sample/042-sample-export walkthrough.html=ok build.walkthrough.html=ok spec.html=ok\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_default_timeout_7080() {
        let (home, _) = home("watch-default", "042-sample-export");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        assert_eq!(
            watch(&home, &["decision.md"], &io).unwrap(),
            "{\"event\": \"timeout\", \"files\": {\"decision.md\": null}, \"pr\": null, \"elapsed\": 7080}\nstatus: timeout sample/042-sample-export decision.md=pending\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_malformed_fixed_in_time() {
        let (home, folder) = home("watch-fixed", "042-sample-export");
        fs::write(folder.join("decision.md"), "Looks good\n").unwrap();
        let clock = Cell::new(0.0);
        let sleep = |s: f64| {
            clock.set(clock.get() + s);
            if clock.get() == 1.0 {
                fs::write(folder.join("decision.md"), "APPROVE\n").unwrap();
            }
        };
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &sleep,
        };
        assert_eq!(
            watch(&home, &["decision.md"], &io).unwrap(),
            "{\"event\": \"files\", \"files\": {\"decision.md\": \"APPROVE\"}, \"pr\": null, \"elapsed\": 1}\nstatus: files sample/042-sample-export decision.md=APPROVE\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_hold_once_first() {
        let (home, folder) = home("watch-hold", "042-sample-export");
        let clock = Cell::new(0.0);
        let holds = RefCell::new(Vec::new());
        let hold = |target: &str| {
            holds.borrow_mut().push((
                target.to_string(),
                folder.join("spec.md").exists(),
                clock.get(),
            ));
            Ok(())
        };
        let sleep = |s: f64| {
            clock.set(clock.get() + s);
            if clock.get() == 3.0 {
                fs::write(folder.join("spec.md"), "# Spec: sample export\n").unwrap();
            }
        };
        let io = Io {
            hold: &hold,
            now: &|| clock.get(),
            sleep: &sleep,
        };
        assert!(watch(&home, &["spec.md"], &io)
            .unwrap()
            .starts_with("{\"event\": \"files\""));
        assert_eq!(
            *holds.borrow(),
            [("sample/042-sample-export".to_string(), false, 0.0)]
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_hold_exit_stops() {
        let (home, folder) = home("watch-hold-exit", "042-sample-export");
        fs::write(folder.join("spec.md"), "# Spec: sample export\n").unwrap();
        let io = Io {
            hold: &|_| Err(exit(6)),
            now: &|| 0.0,
            sleep: &|_| {},
        };
        assert_eq!(watch(&home, &["spec.md", "--pr"], &io).unwrap_err().code, 6);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_accepts_timeout_7080() {
        let (home, _) = home("watch-7080", "042-sample-export");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        assert_eq!(
            watch(&home, &["decision.md", "--timeout", "7080"], &io).unwrap(),
            "{\"event\": \"timeout\", \"files\": {\"decision.md\": null}, \"pr\": null, \"elapsed\": 7080}\nstatus: timeout sample/042-sample-export decision.md=pending\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_rejects_timeout_7081() {
        let (home, _) = home("watch-7081", "042-sample-export");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let e = watch(&home, &["decision.md", "--timeout", "7081"], &io).unwrap_err();
        assert_eq!(
            (e.code, e.stderr),
            (
                2,
                format!("--timeout takes one value from 1 to 7080 seconds. {WATCH_USAGE}\n")
            )
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_holds_every_600_seconds() {
        let (home, _) = home("watch-rehold", "042-sample-export");
        let clock = Cell::new(0.0);
        let holds = RefCell::new(Vec::new());
        let hold = |_: &str| {
            holds.borrow_mut().push(clock.get());
            Ok(())
        };
        let io = Io {
            hold: &hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        assert!(watch(&home, &["decision.md", "--timeout", "1300"], &io)
            .unwrap()
            .starts_with("{\"event\": \"timeout\""));
        assert_eq!(*holds.borrow(), [0.0, 600.0, 1200.0]);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn watch_without_session_never_holds() {
        use crate::shared::http::tests::{home_for, serve};
        let board =
            json!({"updated": "", "jobs": [{"id": "042-sample-export", "project": "sample"}]})
                .to_string();
        let board: &'static str = Box::leak(board.into_boxed_str());
        let (origin, _) = serve(vec![(200, board, vec![("ETag", "\"e1\"")])]);
        let home = home_for("watch-no-session", &origin);
        let clock = Cell::new(0.0);
        let holds = RefCell::new(Vec::new());
        let hold = |_: &str| {
            holds.borrow_mut().push(clock.get());
            Ok(())
        };
        let io = Io {
            hold: &hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        assert!(watch_run(
            &home,
            "sample",
            "042-sample-export",
            "sample/042-sample-export",
            &strings(&["decision.md", "--timeout", "1300"]),
            false,
            &io,
            &|_, _| Ok(None),
            &|_| None,
            true,
            &|_| {},
        )
        .unwrap()
        .starts_with("{\"event\": \"timeout\""));
        assert!(holds.borrow().is_empty());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn round_wait_refuses_bad_round_and_timeout() {
        let (home, _) = home("round-args", "042-sample-export");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let run = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            round_wait_run(
                &home,
                "sample",
                "042-sample-export",
                "sample/042-sample-export",
                &args,
                &io,
                &|_| {},
                None,
                &|| None,
            )
            .unwrap_err()
        };
        let e = run(&["0"]);
        assert_eq!(
            (e.code, e.stderr),
            (2, format!("bad round '0'. {ROUND_WAIT_USAGE}\n"))
        );
        for args in [
            &["1", "--timeout"][..],
            &["1", "--timeout", "0"],
            &["1", "--timeout", "7081"],
            &["1", "-t", "5"],
        ] {
            let e = run(args);
            assert_eq!(
                (e.code, e.stderr),
                (
                    2,
                    format!(
                        "--timeout takes one value from 1 to 7080 seconds. {ROUND_WAIT_USAGE}\n"
                    )
                ),
                "{args:?}"
            );
        }
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn round_wait_holds_every_600_seconds() {
        use crate::shared::http::tests::{home_for, serve};
        let board = json!({"updated": "", "jobs": [{
            "id": "042-sample-export", "project": "sample",
            "rounds": [{"security": "pending", "ux": "pending", "ui": "pending", "code": "pending"}],
        }]})
        .to_string();
        let board: &'static str = Box::leak(board.into_boxed_str());
        let (origin, _) = serve(vec![(200, board, vec![("ETag", "\"e1\"")])]);
        let home = home_for("round-wait-rehold", &origin);
        fs::create_dir_all(home.join("jobs/sample/042-sample-export/round-1")).unwrap();
        let clock = Cell::new(0.0);
        let holds = RefCell::new(Vec::new());
        let hold = |_: &str| {
            holds.borrow_mut().push(clock.get());
            Ok(())
        };
        let io = Io {
            hold: &hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let out = round_wait_run(
            &home,
            "sample",
            "042-sample-export",
            "sample/042-sample-export",
            &strings(&["1", "--timeout", "7080"]),
            &io,
            &|_| {},
            None,
            &|| None,
        )
        .unwrap();
        assert!(out.starts_with("{\"event\": \"timeout\""), "{out}");
        assert!(out.contains("\"elapsed\": 7080"), "{out}");
        assert_eq!(
            *holds.borrow(),
            (0..12).map(|k| k as f64 * 600.0).collect::<Vec<_>>()
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn round_wait_default_timeout_7080() {
        use crate::shared::http::tests::{home_for, serve};
        let board = json!({"updated": "", "jobs": [{
            "id": "042-sample-export", "project": "sample",
            "rounds": [{"security": "pending", "ux": "pending", "ui": "pending", "code": "pending"}],
        }]})
        .to_string();
        let board: &'static str = Box::leak(board.into_boxed_str());
        let (origin, _) = serve(vec![(200, board, vec![("ETag", "\"e1\"")])]);
        let home = home_for("round-wait-default", &origin);
        fs::create_dir_all(home.join("jobs/sample/042-sample-export/round-1")).unwrap();
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let out = round_wait_run(
            &home,
            "sample",
            "042-sample-export",
            "sample/042-sample-export",
            &strings(&["1"]),
            &io,
            &|_| {},
            None,
            &|| None,
        )
        .unwrap();
        assert!(out.starts_with("{\"event\": \"timeout\""), "{out}");
        assert!(out.contains("\"elapsed\": 7080"), "{out}");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn writes_as_verdicts_land() {
        use crate::shared::http::tests::{home_for, serve};
        let round = |security: &str, code: &str| json!({"security": security, "ux": "SKIPPED", "ui": "SKIPPED", "code": code});
        let round_1 = json!({"security": "PASS", "ux": "PASS", "ui": "SKIPPED", "code": "CHANGES"});
        let board = json!({"updated": "", "jobs": [{
            "id": "042-sample-export", "project": "sample", "title": "Sample export",
            "stage": "review", "round": 2, "rounds": [round_1, round("pending", "pending")],
        }]})
        .to_string();
        let board: &'static str = Box::leak(board.into_boxed_str());
        let (origin, seen) = serve(vec![(200, board, vec![("ETag", "\"e1\"")]); 24]);
        let home = home_for("round-wait-writes", &origin);
        let folder = home.join("jobs/sample/042-sample-export/round-2");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("review-ux.md"), "VERDICT: SKIPPED\n").unwrap();
        fs::write(folder.join("review-ui.md"), "VERDICT: SKIPPED\n").unwrap();
        let clock = Cell::new(0.0);
        let sleep = |s: f64| {
            clock.set(clock.get() + s);
            if clock.get() == 212.0 {
                fs::write(folder.join("review-security.md"), "VERDICT: CHANGES\n").unwrap();
            }
            if clock.get() == 305.0 {
                fs::write(folder.join("review-code.md"), "VERDICT: PASS\n").unwrap();
            }
        };
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &sleep,
        };
        let said = RefCell::new(Vec::new());
        round_wait_run(
            &home,
            "sample",
            "042-sample-export",
            "sample/042-sample-export",
            &strings(&["2"]),
            &io,
            &|line| said.borrow_mut().push(line.to_string()),
            None,
            &|| None,
        )
        .unwrap();
        assert_eq!(
            *said.borrow(),
            [
                "review-ux: SKIPPED at 0s\n",
                "review-ui: SKIPPED at 0s\n",
                "review-security: CHANGES at 212s\n",
                "review-code: PASS at 305s\n",
            ]
        );
        let puts: Vec<Value> = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == "PUT")
            .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["jobs"][0]["rounds"].clone())
            .collect();
        assert_eq!(
            puts,
            [
                json!([round_1, round("CHANGES", "pending")]),
                json!([round_1, round("CHANGES", "PASS")]),
            ]
        );
        fs::remove_dir_all(home).unwrap();
    }

    /// Round 1 of 042-sample-export with security PASS, ux and ui SKIPPED and code pending,
    /// code recorded under via and paseo as agt_code, then as later from the third board read;
    /// runs round-wait with paseo as `paseo ls` given the clock and round folder, and returns
    /// its JSON line, its say lines, and how often paseo ran.
    fn round_wait_code(
        name: &str,
        via: &str,
        timeout: &str,
        later: &str,
        paseo: &dyn Fn(f64, &Path) -> Value,
    ) -> (String, Vec<String>, usize) {
        use crate::shared::http::tests::{home_for, serve};
        let board = |agent: &str| -> &'static str {
            let board = json!({"updated": "", "jobs": [{
                "id": "042-sample-export", "project": "sample", "stage": "review", "round": 1,
                "rounds": [{"security": "PASS", "ux": "SKIPPED", "ui": "SKIPPED", "code": "pending"}],
                "agents": [{"role": "review-code", "round": 1, "via": via,
                            "paseo": {"server": "srv_here", "agent": agent}}],
            }]})
            .to_string();
            Box::leak(board.into_boxed_str())
        };
        let (first, rest) = (board("agt_code"), board(later));
        let replies = (0..12)
            .map(|i| {
                (
                    200,
                    if i < 2 { first } else { rest },
                    vec![("ETag", "\"e1\"")],
                )
            })
            .collect();
        let (origin, _) = serve(replies);
        let home = home_for(name, &origin);
        let folder = home.join("jobs/sample/042-sample-export/round-1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("review-security.md"), "VERDICT: PASS\n").unwrap();
        fs::write(folder.join("review-ux.md"), "VERDICT: SKIPPED\n").unwrap();
        fs::write(folder.join("review-ui.md"), "VERDICT: SKIPPED\n").unwrap();
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let said = RefCell::new(Vec::new());
        let calls = Cell::new(0);
        let out = round_wait_run(
            &home,
            "sample",
            "042-sample-export",
            "sample/042-sample-export",
            &strings(&["1", "--timeout", timeout]),
            &io,
            &|line| said.borrow_mut().push(line.to_string()),
            Some("srv_here"),
            &|| {
                calls.set(calls.get() + 1);
                Some(paseo(clock.get(), &folder))
            },
        )
        .unwrap();
        fs::remove_dir_all(home).unwrap();
        (out, said.into_inner(), calls.get())
    }

    #[test]
    fn round_wait_returns_gone() {
        let (out, said, _) =
            round_wait_code("round-wait-gone", "paseo", "7080", "agt_code", &|t, _| {
                let status = if t < 240.0 { "running" } else { "idle" };
                json!([{"id": "agt_code", "status": status}])
            });
        assert!(out.starts_with("{\"event\": \"gone\""), "{out}");
        assert!(
            out.ends_with("\"elapsed\": 240, \"gone\": [\"code\"]}\nstatus: gone sample/042-sample-export round=1 security=PASS ux=SKIPPED ui=SKIPPED code=gone\n"),
            "{out}"
        );
        assert_eq!(
            said.last().unwrap(),
            "stopped without a verdict: review-code\n"
        );
    }

    #[test]
    fn round_wait_keeps_waiting_when_an_id_fits_several() {
        let (out, _, _) = round_wait_code(
            "round-wait-fits",
            "paseo",
            "300",
            "agt_code",
            &|_, _| json!([{"id": "agt_code1", "status": "idle"}, {"id": "agt_code2", "status": "idle"}]),
        );
        assert!(out.starts_with("{\"event\": \"timeout\""), "{out}");
    }

    #[test]
    fn round_wait_waits_while_background_work_runs() {
        let (out, _, _) = round_wait_code(
            "round-wait-background",
            "paseo",
            "7080",
            "agt_code",
            &|t, _| {
                let count = if t < 720.0 { 1 } else { 0 };
                json!([{"id": "agt_code", "status": "idle", "backgroundWork": {"count": count}}])
            },
        );
        assert!(out.starts_with("{\"event\": \"gone\""), "{out}");
        assert!(
            out.ends_with("\"elapsed\": 720, \"gone\": [\"code\"]}\nstatus: gone sample/042-sample-export round=1 security=PASS ux=SKIPPED ui=SKIPPED code=gone\n"),
            "{out}"
        );
    }

    #[test]
    fn round_wait_reports_a_verdict_that_lands_during_the_check() {
        let (out, said, _) = round_wait_code(
            "round-wait-late-verdict",
            "paseo",
            "7080",
            "agt_code",
            &|t, folder| {
                if t < 240.0 {
                    return json!([{"id": "agt_code", "status": "running"}]);
                }
                fs::write(folder.join("review-code.md"), "VERDICT: PASS\n").unwrap();
                json!([{"id": "agt_code", "status": "idle"}])
            },
        );
        assert!(out.starts_with("{\"event\": \"round\""), "{out}");
        assert_eq!(said.last().unwrap(), "review-code: PASS at 241s\n");
    }

    #[test]
    fn round_wait_counts_a_redispatched_reviewer_as_alive() {
        let (out, _, _) = round_wait_code(
            "round-wait-redispatch",
            "paseo",
            "300",
            "agt_code_2",
            &|t, _| {
                if t <= 240.0 {
                    let status = if t < 240.0 { "running" } else { "idle" };
                    return json!([{"id": "agt_code", "status": status}]);
                }
                json!([{"id": "agt_code", "status": "idle"}, {"id": "agt_code_2", "status": "running"}])
            },
        );
        assert!(out.starts_with("{\"event\": \"timeout\""), "{out}");
    }

    #[test]
    fn round_wait_waits_while_paseo_runs() {
        let (out, said, calls) = round_wait_code(
            "round-wait-running",
            "paseo",
            "300",
            "agt_code",
            &|_, _| json!([{"id": "agt_code", "status": "running"}]),
        );
        assert!(out.starts_with("{\"event\": \"timeout\""), "{out}");
        assert!(out.ends_with("\"elapsed\": 300}\nstatus: timeout sample/042-sample-export round=1 security=PASS ux=SKIPPED ui=SKIPPED code=pending\n"), "{out}");
        assert_eq!(said.last().unwrap(), "still waiting on review-code\n");
        assert_eq!(calls, 10);
    }

    #[test]
    fn round_wait_skips_paseo_for_native() {
        let (out, _, calls) =
            round_wait_code("round-wait-native", "native", "300", "agt_code", &|_, _| {
                json!([])
            });
        assert!(out.starts_with("{\"event\": \"timeout\""), "{out}");
        assert_eq!(calls, 0);
    }

    fn last_line(out: &str) -> &str {
        out.lines().last().unwrap()
    }

    #[test]
    fn status_line_build_finished() {
        let (home, folder) = home("status-files", "042-sample-export");
        fs::write(folder.join("build.md"), "## Run 1\n\nRouting: synthetic\n").unwrap();
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        assert_eq!(
            last_line(&watch(&home, &["build.md"], &io).unwrap()),
            "status: files sample/042-sample-export build.md=ok"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn status_line_round_finished() {
        let (out, _, _) =
            round_wait_code("status-round", "paseo", "7080", "agt_code", &|_, folder| {
                fs::write(folder.join("review-code.md"), "VERDICT: CHANGES\n").unwrap();
                json!([{"id": "agt_code", "status": "running"}])
            });
        assert_eq!(
            last_line(&out),
            "status: round sample/042-sample-export round=1 security=PASS ux=SKIPPED ui=SKIPPED code=CHANGES"
        );
    }

    #[test]
    fn status_line_reviewer_stopped() {
        let (out, _, _) = round_wait_code(
            "status-gone",
            "paseo",
            "7080",
            "agt_code",
            &|_, _| json!([{"id": "agt_code", "status": "idle"}]),
        );
        assert_eq!(
            last_line(&out),
            "status: gone sample/042-sample-export round=1 security=PASS ux=SKIPPED ui=SKIPPED code=gone"
        );
    }

    #[test]
    fn status_line_deadline_passed() {
        let (home, _) = home("status-timeout", "042-sample-export");
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        assert_eq!(
            last_line(&watch(&home, &["build.md"], &io).unwrap()),
            "status: timeout sample/042-sample-export build.md=pending"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn status_line_builder_stopped() {
        let (home, _) = home("status-agent", "042-sample-export");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let paseo = || Some(json!([{"id": "a1b2c3", "status": "idle"}]));
        let out = watch_paseo(&home, &["build.md", "--agent", "a1b2c3"], &io, &paseo).unwrap();
        assert_eq!(
            last_line(&out),
            "status: agent sample/042-sample-export build.md=pending agent=idle"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn status_line_pr_ready() {
        assert_eq!(
            status_line("pr", "sample/042-sample-export", &[("pr", "merge")]),
            "status: pr sample/042-sample-export pr=merge\n"
        );
    }

    #[test]
    fn artifact_name_table() {
        let rows = [
            ("spec", Some("spec.md")),
            ("build", Some("build.md")),
            ("decision", Some("decision.md")),
            ("pre-review.md", Some("pre-review.md")),
            ("round-2/review-ui.html", Some("round-2/review-ui.html")),
            ("pre-review", None),
            ("spec-evidence", None),
            ("notes.md", None),
        ];
        for (arg, name) in rows {
            assert_eq!(artifact_name(arg), name, "{arg}");
        }
    }

    #[test]
    fn pre_review_artifact() {
        for verdict in ["PASS", "FAIL", "NONE"] {
            let line = format!("PRE-REVIEW: {verdict}");
            assert!(wait_valid("pre-review.md", &line));
            assert_eq!(file_state("pre-review.md", Some(&line)), verdict);
        }
        for line in ["", "PRE-REVIEW: DONE", "VERDICT: PASS"] {
            assert!(!wait_valid("pre-review.md", line), "{line:?}");
        }
        let (home, folder) = home("wait-pre-review", "001-sample-job");
        fs::write(
            folder.join("pre-review.md"),
            format!("{PRE_REVIEW_RUNNING}\n\nHead: abc\n"),
        )
        .unwrap();
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let e = wait(&home, &["pre-review.md", "--timeout", "0"], &io).unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (3, "still missing: pre-review.md\n")
        );
        fs::write(folder.join("pre-review.md"), "PRE-REVIEW: PASS\n").unwrap();
        assert_eq!(
            wait(&home, &["pre-review.md"], &io).unwrap(),
            "pre-review.md: PRE-REVIEW: PASS\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn file_state_table() {
        let rows = [
            ("build.md", None, "pending"),
            ("build.md", Some(""), "pending"),
            ("build.md", Some("VERDICT: PASS"), "ok"),
            ("decision.md", Some("Looks good"), "malformed"),
            ("decision.md", Some("ESCALATE"), "ESCALATE"),
            ("decision.md", Some("CLOSED: superseded"), "CLOSED"),
            ("round-1/review-ux.md", Some("VERDICT: SKIPPED"), "SKIPPED"),
            ("round-1/review-ux.html", Some("<!doctype html>"), "ok"),
        ];
        for (artifact, line, state) in rows {
            assert_eq!(file_state(artifact, line), state, "{artifact} {line:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn watch_linked_file_exits_6() {
        let (home, folder) = home("watch-link", "042-sample-export");
        fs::write(home.join("elsewhere.md"), "# Spec: elsewhere\n").unwrap();
        std::os::unix::fs::symlink(home.join("elsewhere.md"), folder.join("spec.md")).unwrap();
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        let e = watch(&home, &["spec.md"], &io).unwrap_err();
        assert_eq!(e.code, 6);
        assert!(e.stderr.contains("symlink or junction"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn wait_valid_table() {
        let rows: &[(&str, &str, bool)] = &[
            ("spec.md", "# Spec", true),
            ("spec.md", " \t", false),
            ("spec-evidence.md", "", false),
            ("build.md", "Routing", true),
            ("decision.md", "APPROVE", true),
            ("decision.md", "ESCALATE", true),
            ("decision.md", "CHANGES", true),
            ("decision.md", "CLOSED: superseded", true),
            ("decision.md", "CLOSED:", false),
            ("decision.md", "MERGE", false),
            ("round-1/review-ux.md", "VERDICT: SKIPPED", true),
            ("round-12/review-ui.md", "VERDICT: SKIPPED", true),
            ("round-1/review-security.md", "VERDICT: SKIPPED", false),
            ("round-1/review-code.md", "VERDICT: SKIPPED", false),
            ("round-1/review-code.md", "VERDICT: PASS", true),
            ("round-1/review-code.md", "VERDICT: CHANGES", true),
            ("round-1/review-code.md", "VERDICT: pass", false),
            ("spec.html", "<!doctype html>", true),
            ("round-1/review-ui.html", "<!doctype html>", true),
            ("decision.html", " ", false),
        ];
        for (artifact, line, valid) in rows {
            assert_eq!(wait_valid(artifact, line), *valid, "{artifact} {line:?}");
        }
    }

    fn target(args: &[&str]) -> Res<(WaitTarget, u64)> {
        target_args(&strings(args))
    }

    const PR_URL: &str = "https://github.com/example/sample/pull/42";

    #[test]
    fn target_args_accepts_each_form() {
        let (t, timeout) = target(&["--pr", PR_URL]).unwrap();
        assert_eq!(timeout, 7080);
        assert!(matches!(t, WaitTarget::Checks(_, None)));
        let sha = "a".repeat(40);
        let url = format!("https://github.com/example/sample/commit/{sha}");
        let (t, timeout) = target(&[
            "--timeout",
            "9",
            "--check",
            "buildkite/sample",
            "--commit",
            &url,
        ])
        .unwrap();
        assert_eq!(timeout, 9);
        assert!(matches!(t, WaitTarget::Checks(_, Some(c)) if c == "buildkite/sample"));
        let (t, timeout) = target(&["--agent", "a1b2c3", "--timeout", "7080"]).unwrap();
        assert_eq!(timeout, 7080);
        assert!(matches!(t, WaitTarget::Agent(id, None) if id == "a1b2c3"));
    }

    #[test]
    fn target_args_rejects_bad_usage() {
        let pr = format!("--pr takes one URL like https://github.com/<owner>/<repo>/pull/<number>. {TARGET_WAIT_USAGE}");
        let commit = format!("--commit takes one URL like https://github.com/<owner>/<repo>/commit/<40-character sha>. {TARGET_WAIT_USAGE}");
        let agent = format!("--agent takes one Paseo agent id. {TARGET_WAIT_USAGE}");
        let timeout =
            format!("--timeout takes one value from 1 to 7080 seconds. {TARGET_WAIT_USAGE}");
        for (args, want) in [
            (vec!["--pr"], &pr),
            (vec!["--pr", "42"], &pr),
            (vec!["--commit", PR_URL], &commit),
            (vec!["--agent"], &agent),
            (vec!["--agent", "-x"], &agent),
            (vec!["--pr", PR_URL, "--timeout", "0"], &timeout),
            (vec!["--pr", PR_URL, "--timeout", "7081"], &timeout),
            (vec!["--pr", PR_URL, "--timeout"], &timeout),
            (
                vec!["--pr", PR_URL, "--timeout", "5", "--timeout", "5"],
                &timeout,
            ),
        ] {
            let e = target(&args).unwrap_err();
            assert_eq!((e.code, e.stderr), (2, format!("{want}\n")), "{args:?}");
        }
        for args in [
            vec![],
            vec!["--timeout", "5"],
            vec!["--pr", PR_URL, "--pr", PR_URL],
            vec!["--pr", PR_URL, "--agent", "a1b2c3"],
            vec!["--pr", PR_URL, "--check", "a", "--check", "b"],
            vec!["--pr", PR_URL, "--check", ""],
            vec!["--pr", PR_URL, "--check"],
            vec!["--agent", "a1b2c3", "--check", "a"],
            vec!["--pr", PR_URL, "extra"],
        ] {
            let e = target(&args).unwrap_err();
            assert_eq!(
                (e.code, e.stderr),
                (2, format!("{TARGET_WAIT_USAGE}\n")),
                "{args:?}"
            );
        }
    }

    #[test]
    fn server_flag_wait() {
        for args in [
            &["--agent", "a1b2c3", "--server", "srv_far"][..],
            &["--server", "srv_far", "--agent", "a1b2c3"],
        ] {
            let (t, _) = target(args).unwrap();
            assert!(
                matches!(t, WaitTarget::Agent(id, Some(s)) if id == "a1b2c3" && s == "srv_far"),
                "{args:?}"
            );
        }
        for args in [
            &["--server", "srv_far"][..],
            &["--server", "srv_far", "--pr", PR_URL],
            &["--agent", "a1b2c3", "--server"],
            &["--agent", "a1b2c3", "--server", "-x"],
            &["--agent", "a1b2c3", "--server", "a b"],
            &[
                "--agent", "a1b2c3", "--server", "srv_a", "--server", "srv_b",
            ],
        ] {
            let e = target(args).unwrap_err();
            assert_eq!(
                (e.code, e.stderr),
                (2, format!("--server takes one Paseo server id and needs --agent. {TARGET_WAIT_USAGE}\n")),
                "{args:?}"
            );
        }
    }

    #[test]
    fn server_flag_watch() {
        let (home, _) = home("watch-server-flag", "042-sample-export");
        let io = Io {
            hold: &no_hold,
            now: &|| 0.0,
            sleep: &|_| {},
        };
        for args in [
            &["--server", "srv_far"][..],
            &["--pr", "--server", "srv_far"],
            &["--agent", "a1b2c3", "--server"],
            &["--agent", "a1b2c3", "--server", "-x"],
            &[
                "--agent", "a1b2c3", "--server", "srv_a", "--server", "srv_b",
            ],
        ] {
            let e = watch(&home, args, &io).unwrap_err();
            assert_eq!(
                (e.code, e.stderr),
                (
                    2,
                    format!(
                        "--server takes one Paseo server id and needs --agent. {WATCH_USAGE}\n"
                    )
                ),
                "{args:?}"
            );
        }
        fs::remove_dir_all(home).unwrap();
    }

    fn agent_wait(timeout: u64, paseo: &dyn Fn(f64) -> Option<Value>) -> (Res<(String, i32)>, f64) {
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let out = agent_wait_run(
            "a1b2c3",
            None,
            timeout,
            &io,
            &|_, _| Ok(paseo(clock.get())),
            &|id| Some(format!("tool-{id}")),
        );
        (out, clock.get())
    }

    fn row(status: &str, background: u64) -> Option<Value> {
        Some(json!([{"id": "a1b2c3", "status": status, "backgroundWork": {"count": background}}]))
    }

    #[test]
    fn agent_wait_names_a_connected_host_that_never_replies() {
        let clock = Cell::new(0.0);
        let io = Io {
            hold: &no_hold,
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let e = agent_wait_run(
            "a1b2c3",
            Some("srv_far"),
            7080,
            &io,
            &|_, _| Ok(None),
            &|_| None,
        )
        .unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (
                5,
                "Paseo host srv_far gave no reply for agent a1b2c3. Check that Paseo runs on this host and that paseo host ls shows srv_far online.\n"
            )
        );
    }

    #[test]
    fn paseo_row_takes_a_short_id() {
        let list = json!([{"id": "a1b2c3d4"}, {"id": "a1b2ffff"}, {"id": "a1b2"}, {"id": "e5f6"}]);
        let id = |agent: &str| {
            paseo_row(agent, &list)
                .map(|row| row.map(|a| a["id"].as_str().unwrap()))
                .map_err(|e| (e.code, e.stderr))
        };
        assert_eq!(id("a1b2c3"), Ok(Some("a1b2c3d4")));
        assert_eq!(id("a1b2"), Ok(Some("a1b2")));
        assert_eq!(id("b2c3"), Ok(None));
        assert_eq!(
            id("a1b"),
            Err((
                2,
                "--agent a1b fits 3 agents on this host: a1b2c3d4, a1b2ffff, a1b2. Pass one full id.\n"
                    .to_string()
            ))
        );
    }

    /// The agent a short id first matched leaves the list, and a new running agent fits the short id.
    #[test]
    fn agent_wait_stays_on_the_first_match() {
        let (out, _) = agent_wait(7080, &|t| {
            let id = if t == 0.0 { "a1b2c3d4" } else { "a1b2c3ff" };
            Some(json!([{"id": id, "status": "running"}]))
        });
        assert_eq!(
            out.unwrap(),
            ("status: missing a1b2c3 agent=missing\n".to_string(), 4)
        );
    }

    /// Runs the two first_match tests alone in a child process and reads the hints they print to stderr.
    #[test]
    fn missing_hint_names_the_agent_first_matched() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .args(["agent_wait", "watch_agent"].map(|command| {
                format!("commands::wait::tests::{command}_stays_on_the_first_match")
            }))
            .output()
            .unwrap();
        let hint = missing_hint("a1b2c3d4");
        assert_eq!(
            String::from_utf8(out.stderr).unwrap(),
            format!("{hint}\n{hint}\n")
        );
    }

    #[test]
    fn agent_wait_needs_two_stopped_reads() {
        let (out, at) = agent_wait(7080, &|t| {
            row(
                if t == 0.0 || t >= 310.0 {
                    "idle"
                } else {
                    "running"
                },
                0,
            )
        });
        assert_eq!(
            out.unwrap(),
            ("status: agent a1b2c3 agent=idle\n".to_string(), 0)
        );
        assert_eq!(at, 320.0);
    }

    #[test]
    fn agent_wait_background_work_keeps_waiting() {
        let (out, _) = agent_wait(100, &|_| row("idle", 1));
        assert_eq!(
            out.unwrap(),
            ("activity: last_activity=unknown quiet=unknown last_tool=tool-a1b2c3\nstatus: timeout a1b2c3 agent=idle\n".to_string(), 3)
        );
    }

    #[test]
    fn agent_wait_exit_codes() {
        let (out, _) = agent_wait(7080, &|_| row("error", 0));
        assert_eq!(
            out.unwrap(),
            ("status: agent a1b2c3 agent=error\n".to_string(), 1)
        );
        let (out, _) = agent_wait(7080, &|_| Some(json!([])));
        assert_eq!(
            out.unwrap(),
            ("status: missing a1b2c3 agent=missing\n".to_string(), 4)
        );
        let (out, at) = agent_wait(7080, &|_| row("running", 0));
        assert_eq!(
            out.unwrap(),
            ("activity: last_activity=unknown quiet=unknown last_tool=tool-a1b2c3\nstatus: timeout a1b2c3 agent=running\n".to_string(), 3)
        );
        assert_eq!(at, 7080.0);
        let (out, at) = agent_wait(7080, &|_| None);
        let e = out.unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (5, "paseo ls gave no agent list\n")
        );
        assert_eq!(at, 120.0);
    }

    /// until_run's result, the times hold ran, the times the check ran, and the lines it said.
    struct Until {
        out: Res<(String, i32)>,
        holds: Vec<f64>,
        runs: Vec<f64>,
        said: Vec<String>,
    }

    /// until_run with a check that passes at `pass` seconds and a hold that fails from `lost` seconds.
    fn until(timeout: u64, pass: f64, lost: f64) -> Until {
        let clock = Cell::new(0.0);
        let said = RefCell::new(Vec::new());
        let (holds, runs) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let io = Io {
            hold: &|_| {
                holds.borrow_mut().push(clock.get());
                if clock.get() >= lost {
                    Err(fail("held elsewhere", 6))
                } else {
                    Ok(())
                }
            },
            now: &|| clock.get(),
            sleep: &|s| clock.set(clock.get() + s),
        };
        let check = || {
            runs.borrow_mut().push(clock.get());
            let code = i32::from(clock.get() < pass);
            Ok((CheckExit::Code(code), "91% used\n".to_string()))
        };
        let out = until_run("sample/042-sample-export", timeout, &io, &check, &|line| {
            said.borrow_mut().push(line.to_string())
        });
        Until {
            out,
            holds: holds.into_inner(),
            runs: runs.into_inner(),
            said: said.into_inner(),
        }
    }

    #[test]
    fn until_args_take_one_command_and_a_timeout() {
        let args = |a: &[&str]| until_args(&strings(a)).map_err(|e| e.code);
        assert_eq!(
            args(&["--until", "true"]).unwrap(),
            ("true".to_string(), 7080)
        );
        assert_eq!(
            args(&["--timeout", "5", "--until", "test -f ready"]).unwrap(),
            ("test -f ready".to_string(), 5)
        );
        assert_eq!(args(&["--until", "true", "--timeout", "0"]).unwrap().1, 0);
        for bad in [
            &["--until"][..],
            &["--until", " "],
            &["--until", "true", "--until", "true"],
            &["--until", "true", "--hold"],
            &["spec.md", "--until", "true"],
            &["--until", "true", "--timeout", "7081"],
        ] {
            assert_eq!(args(bad).unwrap_err(), 2, "{bad:?}");
        }
        let message = |a: &[&str]| until_args(&strings(a)).unwrap_err().stderr;
        assert_eq!(
            message(&["--until", "true", "--hold"]),
            format!("--until does not take '--hold'; it always holds first. {UNTIL_WAIT_USAGE}\n")
        );
        assert_eq!(
            message(&["spec.md", "--until", "true"]),
            format!("bad argument 'spec.md'. {UNTIL_WAIT_USAGE}\n")
        );
    }

    #[test]
    fn until_runs_every_30_seconds_and_holds_every_600() {
        let Until {
            out, holds, runs, ..
        } = until(7080, 1230.0, f64::MAX);
        assert_eq!(
            out.unwrap(),
            (
                "91% used\nstatus: check sample/042-sample-export exit=0\n".to_string(),
                0
            )
        );
        assert_eq!(holds, [0.0, 600.0, 1200.0]);
        assert_eq!(runs.len(), 42);
        assert_eq!(runs[..3], [0.0, 30.0, 60.0]);
    }

    #[test]
    fn until_times_out_with_the_last_exit() {
        let Until { out, runs, .. } = until(555, f64::MAX, f64::MAX);
        assert_eq!(
            out.unwrap(),
            (
                "91% used\nstatus: timeout sample/042-sample-export exit=1\n".to_string(),
                3
            )
        );
        assert_eq!(runs[17..], [510.0, 540.0, 555.0]);
    }

    #[test]
    fn until_short_timeout_runs_540() {
        for (timeout, end, raised) in [
            (1, 540.0, true),
            (60, 540.0, true),
            (539, 540.0, true),
            (540, 540.0, false),
            (555, 555.0, false),
            (0, 0.0, false),
        ] {
            let Until {
                out, runs, said, ..
            } = until(timeout, f64::MAX, f64::MAX);
            assert_eq!(out.unwrap().1, 3, "{timeout}");
            assert_eq!(runs.last(), Some(&end), "{timeout}");
            let line = raised.then(|| {
                format!("factory: this wait runs up to 540 s instead of {timeout} s, because short waits only add turns. It ends as soon as the command exits 0. Give the Bash tool a timeout of 600000 ms.")
            });
            assert_eq!(said, Vec::from_iter(line), "{timeout}");
        }
    }

    #[test]
    fn until_short_timeout_ends_when_the_command_passes() {
        let late = until(60, 100.0, f64::MAX);
        assert_eq!((late.out.unwrap().1, late.runs.last()), (0, Some(&120.0)));
        let ready = until(60, 0.0, f64::MAX);
        assert_eq!((ready.out.unwrap().1, ready.said.len()), (0, 0));
    }

    #[test]
    fn until_stops_when_the_claim_is_lost() {
        let Until { out, runs, .. } = until(7080, f64::MAX, 0.0);
        assert_eq!(out.unwrap_err().code, 6);
        assert!(runs.is_empty());
        let Until { out, runs, .. } = until(7080, f64::MAX, 600.0);
        assert_eq!(out.unwrap_err().code, 6);
        assert_eq!(runs.len(), 21);
    }

    #[test]
    fn until_exit_parks_on_a_repeat() {
        let dir = crate::shared::fs::temp_dir("wait-until-exit");
        let marker = until_marker(&dir, "test -f ready");
        assert_eq!(marker, dir.join("wait-until-19826dbd3a7e.timeout"));
        let end = |marker: &Path, code| until_exit(marker, "042-sample-export", 0, code);
        let first = end(&marker, 3).unwrap_err();
        assert_eq!((first.code, first.stderr.as_str()), (3, ""));
        let again = end(&marker, 3).unwrap_err();
        assert_eq!(again.code, 12);
        for part in ["1970-01-01T04:00:00Z", "needs_host", "042-sample-export"] {
            assert!(again.stderr.contains(part), "{part}: {}", again.stderr);
        }
        let other = until_marker(&dir, "test -f other");
        assert_eq!(end(&other, 3).unwrap_err().code, 3);
        assert!(end(&marker, 0).is_ok());
        assert!(!marker.exists());
        assert_eq!(end(&marker, 3).unwrap_err().code, 3);
    }

    #[cfg(unix)]
    #[test]
    fn until_check_runs_sh_and_keeps_ten_lines() {
        let dir = crate::shared::fs::temp_dir("wait-until");
        let log = dir.join("wait-until.log");
        let (exit, out) = until_check("seq 1 12; printf 'a\\tb\\n' >&2; exit 4", &log, 30).unwrap();
        assert_eq!(exit, CheckExit::Code(4));
        assert_eq!(out, "4\n5\n6\n7\n8\n9\n10\n11\n12\na b\n");
        assert!(!log.exists());
        let (exit, out) = until_check("echo busy; exec sleep 20", &log, 5).unwrap();
        assert_eq!(exit, CheckExit::Timeout);
        assert_eq!(out, "busy\n");
    }
}

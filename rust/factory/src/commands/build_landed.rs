//! The build-landed command: hold the job, read the latest build.md run line, push the branch
//! and the job folder.

use std::path::Path;

use serde_json::Value;

use crate::cli::Call;
use crate::commands::build_scaffold::SCAFFOLD_ROUTING;
use crate::commands::claims::hold_target;
use crate::commands::sync::push_target;
use crate::commands::worktree::project_base;
use crate::shared::board::{on_job_branch, own_branch, read_board};
use crate::shared::exit::{fail, Res};
use crate::shared::fs::{is_link, read_text};
use crate::shared::home::device_name;
use crate::shared::http::api;
use crate::shared::proc::{git, origin_git};
use crate::shared::project::{r2_target, safe_job_folder};
use crate::shared::py::printable_line;
use crate::shared::pyjson::loads;

pub fn build_landed(call: &Call) -> Res<()> {
    let target = call.args[0].as_str();
    let (home, slug, id) = r2_target(target, true)?;
    println!("== hold");
    hold_target(target, None)?;
    println!("== build.md");
    let path = safe_job_folder(&home, &slug, &id)?.join("build.md");
    let no_run = || {
        fail(
            format!(
                "no run section with a first line in {}; nothing was pushed",
                path.display()
            ),
            4,
        )
    };
    if is_link(&path).unwrap_or(true) {
        return Err(no_run());
    }
    let text = read_text(&path).map_err(|_| no_run())?;
    let (run, line) = latest_run_line(&text).ok_or_else(no_run)?;
    println!("{run}: {line}");
    println!("== git push");
    let wt = home.join("worktrees").join(&slug).join(&id);
    if !wt.is_dir() {
        return Err(fail(
            format!("no worktree at {}; nothing was pushed", wt.display()),
            4,
        ));
    }
    let data = read_board(&home)?;
    let project_base = project_base(&home, &slug)?;
    let branch = own_branch(&data, &id, &project_base, "nothing was pushed")?;
    on_job_branch(&wt, &id, &branch)?;
    let head = git(
        &wt,
        &["rev-parse", "--short", &format!("refs/heads/{branch}")],
    );
    if head.is_empty() {
        return Err(fail(
            format!("no branch {branch} in {}; nothing was pushed", wt.display()),
            4,
        ));
    }
    origin_git(
        &wt,
        &[
            "push",
            "-q",
            "origin",
            &format!("refs/heads/{branch}:refs/heads/{branch}"),
        ],
    )?;
    println!("pushed {branch} {head}");
    println!("== push");
    push_target(target)?;
    println!("== next");
    if line.starts_with("BLOCKED:") {
        println!("blocked: act on the {run} line as feature.md step 3 and execution.md say; start no pre-review");
    } else if line.starts_with("BLOCKED-ENV:") {
        let (kind, name) = env_block(&line).unwrap();
        let block = format!("{kind}: {name}");
        if kind != "tool" && kind != "service" {
            println!(
                "blocked: act on the {run} line as feature.md step 3 says; start no pre-review"
            );
        } else {
            let handoff = safe_job_folder(&home, &slug, &id)?.join("handoff.md");
            let handoff_text = if is_link(&handoff).unwrap_or(true) {
                String::new()
            } else {
                read_text(&handoff).unwrap_or_default()
            };
            let moved = moved_blocks(&handoff_text);
            let device = device_name(&home);
            let read = pickup_hosts(&home, &slug)
                .inspect_err(|why| eprintln!("env route: could not read pickup hosts: {why}"))
                .ok();
            match env_route(&block, &moved, &device, read.as_ref().map(|(p, h)| (p.as_slice(), h))) {
                EnvRoute::Move(host) => println!("move: hand off to {host} for {block} as feature.md step 3 says; start no pre-review"),
                EnvRoute::Moved => println!("needs-human: {block} already moved hosts once; act as feature.md step 3 says"),
                EnvRoute::NoHost => println!("needs-human: no other pickup host is online for {block}; act as feature.md step 3 says"),
                EnvRoute::Unread => println!("needs-human: could not read pickup hosts for {block}; act as feature.md step 3 says"),
            }
        }
    } else {
        println!("run pre-review {target} in the background");
    }
    Ok(())
}

/// ("Run N", the trimmed non-empty lines of the section under the last `## Run N` heading, which
/// may go on after a space, up to the next `## ` line).
fn latest_run_section(text: &str) -> Option<(String, Vec<&str>)> {
    let lines: Vec<&str> = text.lines().collect();
    let (at, run) = lines.iter().enumerate().rev().find_map(|(i, line)| {
        let rest = line.strip_prefix("## Run ")?;
        let (n, after) = rest.split_at(rest.bytes().take_while(u8::is_ascii_digit).count());
        (!n.is_empty() && after.chars().next().is_none_or(char::is_whitespace))
            .then(|| (i, format!("Run {n}")))
    })?;
    let section = lines[at + 1..]
        .iter()
        .take_while(|l| !l.starts_with("## "))
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    Some((run, section))
}

fn blocked_line(line: &str) -> bool {
    line.starts_with("BLOCKED:") || line.starts_with("BLOCKED-ENV:")
}

/// Why build.md is unfinished, worded to follow its file name. None when it is finished or blank.
/// A blocked run counts as finished.
pub(crate) fn run_gap(text: &str) -> Option<String> {
    let Some((_, section)) = latest_run_section(text) else {
        let finished = text.trim().is_empty() || text.lines().any(|l| blocked_line(l.trim()));
        return (!finished).then(|| "has no \"## Run <N>\" section yet".to_string());
    };
    let unfilled = || Some("latest run section is not filled in yet".to_string());
    if section.first().is_none_or(|l| *l == SCAFFOLD_ROUTING) {
        return unfilled();
    }
    if section.iter().any(|l| blocked_line(l)) {
        return None;
    }
    if section.iter().enumerate().any(|(i, l)| {
        l.starts_with("### ") && section.get(i + 1).is_none_or(|n| n.starts_with("### "))
    }) {
        return unfilled();
    }
    let rows = untested_rows(&section);
    if rows.is_empty() {
        return None;
    }
    let more = match rows.len().saturating_sub(10) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    Some(format!(
        "latest run still has untested rows: {}{more}",
        rows[..rows.len().min(10)].join(", ")
    ))
}

/// The first cell of each assertion ledger row marked `untested` with no reason beside it.
fn untested_rows(section: &[&str]) -> Vec<String> {
    let plain = |cell: &str| {
        cell.trim_matches(|c: char| c.is_whitespace() || matches!(c, '`' | '*'))
            .to_lowercase()
    };
    let placeholder = |cell: &str| {
        let text = plain(cell);
        let text = text.strip_suffix('.').unwrap_or(&text);
        matches!(text, "" | "-" | "pending" | "not run")
            || (text.starts_with("not run") && text.ends_with("yet"))
    };
    section
        .iter()
        .skip_while(|l| **l != "### Assertion ledger")
        .skip(1)
        .take_while(|l| !l.starts_with("### "))
        .filter_map(|l| {
            let cells = row_cells(l.strip_prefix('|')?);
            let open = cells.iter().enumerate().any(|(i, cell)| {
                plain(cell) == "untested" && cells.get(i + 1).is_none_or(|e| placeholder(e))
            });
            let label = printable_line(cells[0], 20);
            open.then(|| if label.is_empty() { "?".into() } else { label })
        })
        .collect()
}

/// The cells of a table row, split on each `|` with no `\` before it.
fn row_cells(row: &str) -> Vec<&str> {
    let mut cells = Vec::new();
    let mut start = 0;
    for (i, _) in row.match_indices('|') {
        if !row[..i].ends_with('\\') {
            cells.push(&row[start..i]);
            start = i + 1;
        }
    }
    cells.push(&row[start..]);
    cells
}

/// ("Run N", a line of the latest run section): its first line that starts `BLOCKED:` or
/// `BLOCKED-ENV:`, else its first non-empty line. None when that first line is still the
/// scaffold's routing placeholder.
pub(crate) fn latest_run_line(text: &str) -> Option<(String, String)> {
    let (run, section) = latest_run_section(text)?;
    if section.first() == Some(&SCAFFOLD_ROUTING) {
        return None;
    }
    let line = section
        .iter()
        .find(|l| blocked_line(l))
        .or(section.first())?;
    Some((run, line.to_string()))
}

const ENV_KINDS: [&str; 4] = ["secret", "tool", "network", "service"];

/// (kind, name) of a `BLOCKED-ENV:` line, or None for any other line. The kind is `unknown`
/// unless it is in `ENV_KINDS`. The name is `unnamed` unless it looks like a plain identifier.
pub(crate) fn env_block(line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("BLOCKED-ENV:")?;
    let (kind, tail) = match rest.split_once(':') {
        Some((k, t)) if ENV_KINDS.contains(&k.trim()) => (k.trim(), t),
        Some((_, t)) => ("unknown", t),
        None => ("unknown", rest),
    };
    let word: String = tail
        .split_whitespace()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !matches!(c, '`' | '\'' | '"'))
        .collect();
    let name = word.split('=').next().unwrap_or("");
    let plain = (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    let mixed_run = name
        .as_bytes()
        .split(|b| !b.is_ascii_alphanumeric())
        .any(|run| {
            run.len() >= 16
                && run.iter().any(u8::is_ascii_alphabetic)
                && run.iter().any(u8::is_ascii_digit)
        });
    let name = if plain && !mixed_run { name } else { "unnamed" };
    Some((kind.to_string(), name.to_string()))
}

/// The `<kind>: <name>` of each `Env move:` line in handoff.md.
pub(crate) fn moved_blocks(handoff: &str) -> Vec<String> {
    handoff
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Env move: "))
        .map(|rest| rest.split(';').next().unwrap_or("").trim().to_string())
        .collect()
}

#[derive(Debug, PartialEq)]
pub(crate) enum EnvRoute {
    Move(String),
    Moved,
    NoHost,
    Unread,
}

/// Where a `tool` or `service` block goes: another online pickup host, unless it already moved.
/// `read` is (pickup host ids, the host registry); None, a failed read, routes `Unread`.
pub(crate) fn env_route(
    block: &str,
    moved: &[String],
    device: &str,
    read: Option<(&[String], &Value)>,
) -> EnvRoute {
    if moved.iter().any(|m| m == block) {
        return EnvRoute::Moved;
    }
    let Some((pickup, hosts)) = read else {
        return EnvRoute::Unread;
    };
    hosts
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|h| {
            let id = h.get("id")?.as_str()?;
            (pickup.iter().any(|p| p == id)
                && id != device
                && h.get("state").and_then(Value::as_str) == Some("active")
                && h.get("offline") == Some(&Value::Bool(false)))
            .then(|| id.to_string())
        })
        .map_or(EnvRoute::NoHost, EnvRoute::Move)
}

/// (pickup host ids, the host registry) for slug, or why they cannot be read.
fn pickup_hosts(home: &Path, slug: &str) -> Result<(Vec<String>, Value), String> {
    let (enabled, listed) =
        crate::commands::intake::pickup_config(home, slug).map_err(|e| e.stderr)??;
    let pickup = if enabled {
        listed
            .iter()
            .filter_map(|h| h.as_str().map(String::from))
            .collect()
    } else {
        Vec::new()
    };
    let text = api(home, "GET", "/api/hosts", None, &[200], &[])
        .and_then(|r| r.text())
        .map_err(|e| e.stderr)?;
    let hosts = loads(&text).map_err(|e| e.to_string())?;
    Ok((pickup, hosts))
}

#[cfg(test)]
mod tests {
    use super::{env_block, env_route, latest_run_line, moved_blocks, run_gap, EnvRoute};
    use crate::commands::build_scaffold::SCAFFOLD_ROUTING;
    use serde_json::{json, Value};

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn host(id: &str, state: &str, offline: bool) -> Value {
        json!({"id": id, "state": state, "offline": offline})
    }

    #[test]
    fn env_block_reduces_the_line() {
        let got = |l| env_block(l);
        let pair = |k: &str, n: &str| Some((k.to_string(), n.to_string()));
        assert_eq!(
            got("BLOCKED-ENV: tool: `workerd` (glibc 2.31)"),
            pair("tool", "workerd")
        );
        assert_eq!(
            got("BLOCKED-ENV: secret: API_KEY=abc"),
            pair("secret", "API_KEY")
        );
        assert_eq!(got("BLOCKED-ENV: disk: x"), pair("unknown", "x"));
        assert_eq!(
            got("BLOCKED-ENV: tool: aB3dE5fG7hJ9kL1mN"),
            pair("tool", "unnamed")
        );
        assert_eq!(got("Routing: one."), None);
    }

    #[test]
    fn moved_blocks_reads_env_move_lines() {
        assert_eq!(
            moved_blocks("# Handoff\n\nEnv move: tool: workerd; left wsl-1 after Run 1\n"),
            names(&["tool: workerd"])
        );
    }

    #[test]
    fn env_route_moves_to_an_online_pickup_host() {
        let hosts = json!([
            host("wsl-1", "active", false),
            host("mac-1", "active", false)
        ]);
        assert_eq!(
            env_route(
                "tool: workerd",
                &[],
                "wsl-1",
                Some((&names(&["wsl-1", "mac-1"]), &hosts))
            ),
            EnvRoute::Move("mac-1".to_string())
        );
    }

    #[test]
    fn env_route_skips_offline_unlisted_and_inactive_hosts() {
        let hosts = json!([
            host("mac-1", "active", true),
            host("mac-2", "active", false),
            host("mac-3", "retired", false),
            host("wsl-1", "active", false)
        ]);
        assert_eq!(
            env_route(
                "tool: workerd",
                &[],
                "wsl-1",
                Some((&names(&["wsl-1", "mac-1", "mac-3"]), &hosts))
            ),
            EnvRoute::NoHost
        );
    }

    #[test]
    fn env_route_stops_a_block_that_already_moved() {
        let hosts = json!([host("mac-1", "active", false)]);
        assert_eq!(
            env_route(
                "tool: workerd",
                &names(&["tool: workerd"]),
                "wsl-1",
                Some((&names(&["mac-1"]), &hosts))
            ),
            EnvRoute::Moved
        );
    }

    #[test]
    fn env_route_moves_a_new_block_after_a_move() {
        let hosts = json!([host("wsl-1", "active", false)]);
        assert_eq!(
            env_route(
                "service: docker",
                &names(&["tool: workerd"]),
                "mac-1",
                Some((&names(&["wsl-1", "mac-1"]), &hosts))
            ),
            EnvRoute::Move("wsl-1".to_string())
        );
    }

    #[test]
    fn env_route_reports_an_unread_host_list() {
        assert_eq!(
            env_route("tool: workerd", &[], "wsl-1", None),
            EnvRoute::Unread
        );
    }

    #[test]
    fn env_route_keeps_moved_when_the_read_failed() {
        assert_eq!(
            env_route("tool: workerd", &names(&["tool: workerd"]), "wsl-1", None),
            EnvRoute::Moved
        );
    }

    #[test]
    fn scaffold_only_run_has_no_line() {
        let text = format!("## Run 1\n\nRouting: one.\n\n## Run 2\n\n{SCAFFOLD_ROUTING}\n\n### Tasks and commits\n");
        assert_eq!(latest_run_line(&text), None);
    }

    #[test]
    fn run_gap_table() {
        let unfilled = Some("latest run section is not filled in yet");
        let ledger = |rows: &str| {
            format!("## Run 1\n\nRouting: one.\n\n### Assertion ledger\n\n| # | Criterion | Result | Evidence |\n| --- | --- | --- | --- |\n{rows}\n### Left open\n\n| 9 | later table | untested | pending |\n")
        };
        let two = Some("latest run still has untested rows: 2");
        let many: String = (1..=12)
            .map(|n| format!("| {n} | x | untested | pending |\n"))
            .collect();
        let rows = [
            (String::new(), None),
            (" \n\n".to_string(), None),
            ("# Build\n\n  BLOCKED: task 1: unclear.\n".to_string(), None),
            ("BLOCKED-ENV: tool: workerd\n".to_string(), None),
            (ledger("| 1 | a | passed | 4 tests |\n"), None),
            (ledger("| 2 | a | untested | pending |\n"), two),
            (ledger("| 2 | a | **Untested** | `Pending.` |\n"), two),
            (ledger("| 2 | a | `untested` | not run on the commit yet. |\n"), two),
            (ledger("| 2 | a | untested | not run |\n"), two),
            (ledger("| 2 | a | untested | - |\n"), two),
            (ledger("| 2 | a | untested |  |\n"), two),
            (ledger("| 2 | a | untested |\n"), two),
            (ledger("| 2 | a | untested\n"), two),
            (ledger("| 2 | a \\| untested | passed | pending |\n"), None),
            (ledger("| 2 | a | untested | needs device: no test phone |\n"), None),
            (ledger("| 2 | a | untested | not run: blocked at task 3 |\n"), None),
            (
                ledger("|  | a | untested | pending |\n| a very long label for one row | a | untested | - |\n"),
                Some("latest run still has untested rows: ?, a very long label fo"),
            ),
            (
                ledger(&many),
                Some("latest run still has untested rows: 1, 2, 3, 4, 5, 6, 7, 8, 9, 10 and 2 more"),
            ),
            (
                ledger("| 2 | a | untested | pending |\n").replace("one.\n", "one.\nBLOCKED: task 2: unclear.\n"),
                None,
            ),
            (
                ledger("| 2 | a | untested | pending |\n") + "\n## Run 2\n\nRouting: two.\n",
                None,
            ),
            ("# Build\n\n### Empty\n".to_string(), Some("has no \"## Run <N>\" section yet")),
            ("## Run 1\n\n".to_string(), unfilled),
            (format!("## Run 1\n\n{SCAFFOLD_ROUTING}\n"), unfilled),
            (
                "## Run 1\n\nRouting: one.\nBLOCKED: task 2: unclear.\n\n### Verification\n"
                    .to_string(),
                None,
            ),
            (
                "## Run 1\n\nRouting: one.\nBLOCKED-ENV: tool: workerd\n\n### Verification\n"
                    .to_string(),
                None,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n### Verification\n\n### Left open\n\nNone.\n"
                    .to_string(),
                unfilled,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n### Left open\n\n## Screenshots\n".to_string(),
                unfilled,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n### Left open\n\nNone.\n".to_string(),
                None,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n## Run 2\n\n".to_string(),
                unfilled,
            ),
        ];
        for (text, gap) in rows {
            assert_eq!(run_gap(&text).as_deref(), gap, "{text:?}");
        }
    }

    #[test]
    fn build_landed_picks_the_last_run() {
        let text = "# Build\n\n## Run 1\n\nRouting: one.\n\n## Run 2\n\nRouting: two.\nmore\n";
        assert_eq!(
            latest_run_line(text),
            Some(("Run 2".to_string(), "Routing: two.".to_string()))
        );
    }

    #[test]
    fn build_landed_accepts_text_after_the_number() {
        assert_eq!(
            latest_run_line("## Run 1 (2026-12-03)\n\nRouting: one.\n"),
            Some(("Run 1".to_string(), "Routing: one.".to_string()))
        );
        assert_eq!(latest_run_line("## Run 1x\n\nRouting: one.\n"), None);
    }

    #[test]
    fn build_landed_needs_a_run_heading() {
        assert_eq!(latest_run_line("# Build\n\nRouting: one.\n"), None);
    }

    #[test]
    fn build_landed_needs_a_line_after_the_heading() {
        assert_eq!(
            latest_run_line("## Run 1\n\nfirst\n\n## Run 2\n\n  \n"),
            None
        );
    }

    #[test]
    fn build_landed_finds_a_block_after_the_routing_line() {
        let text = "## Run 1\n\nRouting: one.\n\n## Run 2\n\nRouting: two.\nBLOCKED-ENV: tool: cargo-clippy\n\n## Screenshots\n\nBLOCKED: later\n";
        assert_eq!(
            latest_run_line(text),
            Some((
                "Run 2".to_string(),
                "BLOCKED-ENV: tool: cargo-clippy".to_string()
            ))
        );
    }

    #[test]
    fn build_landed_ignores_a_block_in_an_earlier_run() {
        let text = "## Run 1\n\nBLOCKED: task 2: unclear.\n\n## Run 2\n\nRouting: two.\n";
        assert_eq!(
            latest_run_line(text),
            Some(("Run 2".to_string(), "Routing: two.".to_string()))
        );
    }

    #[test]
    fn build_landed_ignores_a_quoted_block() {
        let text = "## Run 2\n\nRouting: two.\n- Fixed `BLOCKED: task 2: unclear.` from run 1.\n";
        assert_eq!(
            latest_run_line(text),
            Some(("Run 2".to_string(), "Routing: two.".to_string()))
        );
    }
}

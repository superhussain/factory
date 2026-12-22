//! The build-landed command: hold the job, read the latest build.md run line, push the branch
//! and the job folder.

use std::path::Path;

use serde_json::Value;

use crate::cli::Call;
use crate::commands::build_scaffold::SCAFFOLD_ROUTING;
use crate::commands::claims::hold_target;
use crate::commands::sync::push_target;
use crate::commands::worktree::project_base;
use crate::shared::board::{job_base, job_branch, on_job_branch, read_board};
use crate::shared::exit::{fail, Res};
use crate::shared::fs::{is_link, read_text};
use crate::shared::home::device_name;
use crate::shared::http::api;
use crate::shared::proc::{git, origin_git};
use crate::shared::project::{r2_target, safe_job_folder};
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
    let branch = job_branch(&data, &id)?;
    let base = job_base(&data, &id, &project_base)?;
    if [project_base.as_str(), &base, "main", "master"].contains(&branch.as_str()) {
        return Err(fail(
            format!("branch {branch} on the board is a base branch; nothing was pushed"),
            4,
        ));
    }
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

/// True while the last `## Run N` section is empty, still has the scaffold's routing placeholder,
/// or has a `### ` heading with nothing under it. A blocked run counts as finished.
pub(crate) fn run_unfinished(text: &str) -> bool {
    let Some((_, section)) = latest_run_section(text) else {
        return false;
    };
    if section.first().is_none_or(|l| *l == SCAFFOLD_ROUTING) {
        return true;
    }
    !section.iter().any(|l| blocked_line(l))
        && section.iter().enumerate().any(|(i, l)| {
            l.starts_with("### ") && section.get(i + 1).is_none_or(|n| n.starts_with("### "))
        })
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
    use super::{env_block, env_route, latest_run_line, moved_blocks, run_unfinished, EnvRoute};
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
    fn run_unfinished_table() {
        let rows = [
            ("# Build\n\n### Empty\n".to_string(), false),
            ("## Run 1\n\n".to_string(), true),
            (format!("## Run 1\n\n{SCAFFOLD_ROUTING}\n"), true),
            (
                "## Run 1\n\nRouting: one.\nBLOCKED: task 2: unclear.\n\n### Verification\n"
                    .to_string(),
                false,
            ),
            (
                "## Run 1\n\nRouting: one.\nBLOCKED-ENV: tool: workerd\n\n### Verification\n"
                    .to_string(),
                false,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n### Verification\n\n### Left open\n\nNone.\n"
                    .to_string(),
                true,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n### Left open\n\n## Screenshots\n".to_string(),
                true,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n### Left open\n\nNone.\n".to_string(),
                false,
            ),
            (
                "## Run 1\n\nRouting: one.\n\n## Run 2\n\n".to_string(),
                true,
            ),
        ];
        for (text, unfinished) in rows {
            assert_eq!(run_unfinished(&text), unfinished, "{text:?}");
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

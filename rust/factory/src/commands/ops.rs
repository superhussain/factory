//! The ops commands: stop, clean, orphans, archive-workspace, archive-finish and pr-handled.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::cli::Call;
use crate::commands::activity::updated_at;
use crate::commands::pickup::{awaits_permission, close_out_due};
use crate::commands::pipeline::waiting_until;
use crate::commands::sync::{sync_problems, sync_state};
use crate::commands::{checks, claims, worktree};
use crate::shared::board::{branch_owner, branch_patterns, dump_board, load_board, read_board};
use crate::shared::conf::{fm_get, frontmatter};
use crate::shared::consts::{PASEO_ID, TERMINAL};
use crate::shared::exit::{exit, fail, Exit, Res, CONFLICT};
use crate::shared::fs::{
    create_dir_private, io_fail, is_link, make_job_temp, normpath, read_text, resolve, temp_root,
};
use crate::shared::home::{device_name, factory_home, holder};
use crate::shared::http::{self, cas};
use crate::shared::needs_host::{needs_host, HostWatch};
use crate::shared::paseo::{paseo_ls, paseo_server, paseo_session, paseo_workspace};
use crate::shared::proc::{
    capture, git, git_guard, paseo_bin, paseo_out, paseo_run, touches_files, which,
};
use crate::shared::project::{project_files, r2_target, read_paths, valid_job_target};
use crate::shared::py::{os_error, splitlines};
use crate::shared::pyjson::{dumps, loads, DEFAULT, INDENT2};
use crate::shared::pyre::{Flags, Pattern};
use crate::shared::pyval::{py_str, truthy};
use crate::shared::time::{now, unix_now};

const USAGE_CLEAN: &str =
    "usage: clean <project-slug>/<job-id> node_modules | scratch <name> | temp";
static SCRATCH_NAME: Pattern = Pattern::new(r"[A-Za-z0-9][A-Za-z0-9._-]{0,99}", Flags::NONE);
const PR_HANDLED_USAGE: &str = "usage: pr-handled <project-slug>/<job-id> [--rearm] <sig>...";
const HANDLED_KEEP: usize = 32;
static HANDLED_SIG: Pattern =
    Pattern::new(r"(review|thread|check|conflict):[0-9a-f]{16}", Flags::NONE);
static TRAILING_NUM: Pattern = Pattern::new(r"-\d+$", Flags::NONE);
static CREATED: Pattern = Pattern::new("[0-9a-f]{40,64} branch: Created from .*", Flags::NONE);
const ORPHAN_KINDS: &[&str] = &["branch", "pr", "worktree", "workspace"];
const GIT_TIMEOUT: Duration = Duration::from_secs(20);

#[cfg(test)]
thread_local! {
    /// A shorter GIT_TIMEOUT for this test thread, so a timeout test need not wait 20 s.
    static TEST_GIT_TIMEOUT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn git_timeout() -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_GIT_TIMEOUT.with(std::cell::Cell::get) {
        return limit;
    }
    GIT_TIMEOUT
}

/// Print the PIDs still running in the worktree after SIGTERM and exit 1, or exit CONFLICT when
/// stop_pids refused to check it.
pub fn stop(call: &Call) -> Res<()> {
    let Some(alive) = worktree::stop_pids(Path::new(&call.args[0])) else {
        return Err(exit(CONFLICT));
    };
    for pid in &alive {
        println!("{pid}");
    }
    if alive.is_empty() {
        Ok(())
    } else {
        Err(exit(1))
    }
}

/// Add 1 to the handled count of each signature and stamp its time, or with --rearm drop them, keeping the
/// newest HANDLED_KEEP entries, in one CAS write that keeps the claim.
pub fn pr_handled_cmd(call: &Call) -> Res<()> {
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    let args = &call.args[1..];
    let rearm = args[0] == "--rearm";
    let sigs = if rearm { &args[1..] } else { args };
    if !(1..=HANDLED_KEEP).contains(&sigs.len()) || !sigs.iter().all(|s| HANDLED_SIG.is_full(s)) {
        return Err(fail(
            format!(
                "give 1 to {HANDLED_KEEP} signatures like check:0123456789abcdef. {PR_HANDLED_USAGE}"
            ),
            2,
        ));
    }
    let (device, session, minutes) = holder(&home)?;
    let result = cas(&home, "/api/board", |text| {
        let mut data = load_board(text)?;
        let i = data["jobs"].as_array().and_then(|jobs| {
            jobs.iter()
                .position(|j| j.get("id").and_then(Value::as_str) == Some(&job_id))
        });
        let Some(i) = i else {
            return Err(fail(
                format!("no job {job_id} on the board. Nothing was written."),
                4,
            ));
        };
        let j = &data["jobs"][i];
        if j.get("project").and_then(Value::as_str) != Some(&slug) {
            return Err(fail(
                format!(
                    "{job_id} belongs to {}, not {slug}. Nothing was written.",
                    py_str(j.get("project"))
                ),
                2,
            ));
        }
        if let Some(held) = claims::blocking(Some(j), &device, &session, minutes)? {
            return Err(fail(
                format!("{}. Nothing was written.", claims::held_by(&job_id, &held)),
                6,
            ));
        }
        let mut handled = checks::valid_handled(j.get("handled"));
        let stamp = now();
        for sig in sigs {
            if rearm {
                handled.shift_remove(sig);
            } else {
                let count = handled
                    .get(sig)
                    .and_then(|e| e["count"].as_u64())
                    .unwrap_or(0)
                    + 1;
                handled.insert(sig.clone(), json!({"count": count, "at": stamp}));
            }
        }
        let mut entries: Vec<(String, Value)> = handled.into_iter().collect();
        entries.sort_by(|a, b| b.1["at"].as_str().cmp(&a.1["at"].as_str()));
        entries.truncate(HANDLED_KEEP);
        let kept: serde_json::Map<String, Value> = entries.into_iter().collect();
        let job = &mut data["jobs"][i];
        job["handled"] = Value::Object(kept.clone());
        job["updated"] = json!(stamp);
        data["updated"] = json!(stamp);
        Ok((
            Some(dump_board(&data)),
            json!({"id": job_id, "handled": kept}),
        ))
    })?;
    println!("{}", dumps(&result, DEFAULT));
    Ok(())
}

/// The last part of a path normpath gave.
fn basename(p: &str) -> &str {
    let sep = if cfg!(windows) { '\\' } else { '/' };
    p.rsplit(sep).next().unwrap_or(p)
}

/// `exc.strerror or str(exc)`.
fn strerror(e: &io::Error) -> String {
    let text = e.to_string();
    match e.raw_os_error() {
        Some(n) => text
            .strip_suffix(&format!(" (os error {n})"))
            .unwrap_or(&text)
            .to_string(),
        None => text,
    }
}

/// `is_link`, where Python lets an lstat error other than a missing path escape.
fn link(p: &Path) -> Res<bool> {
    is_link(p).map_err(|e| fail(os_error(&e, Some(p)), 1))
}

/// Remove one folder, or say why it stays.
fn remove(path: &Path, removed: &mut Vec<String>, left: &mut Vec<String>) {
    match fs::remove_dir_all(path) {
        Ok(()) => removed.push(path.display().to_string()),
        Err(e) => left.push(format!("{}: {}", path.display(), strerror(&e))),
    }
}

pub(crate) fn clean_temp(path: &Path) -> Res<(Vec<String>, Vec<String>)> {
    let (mut removed, mut left) = (Vec::new(), Vec::new());
    if link(path)? {
        left.push(format!(
            "{}: a symlink or junction, left in place",
            path.display()
        ));
    } else if fs::symlink_metadata(path).is_ok() && !path.is_dir() {
        left.push(format!("{}: not a folder, left in place", path.display()));
    } else if path.is_dir() {
        remove(path, &mut removed, &mut left);
    }
    Ok((removed, left))
}

fn clean_worktree(wt: &Path, what: &str, name: Option<&str>) -> Res<(Vec<String>, Vec<String>)> {
    let parent = wt.parent().unwrap();
    for path in [parent.parent().unwrap(), parent, wt] {
        if link(path)? {
            return Err(fail(
                format!(
                    "{} is a symlink or junction; nothing was removed",
                    path.display()
                ),
                6,
            ));
        }
    }
    if !wt.is_dir() {
        return Err(fail(
            format!("no worktree {}; nothing was removed", wt.display()),
            4,
        ));
    }
    let wt_text = wt.to_string_lossy();
    let (mut removed, mut left) = (Vec::new(), Vec::new());
    let targets: Vec<String> = if what == "node_modules" {
        let guard = git_guard(&wt_text, Some(git_timeout())).map_err(|reason| {
            fail(
                format!(
                    "git could not list ignored folders in {}: {reason}; nothing was removed",
                    wt.display()
                ),
                1,
            )
        })?;
        let argv: Vec<&str> = ["git", "-C", &wt_text]
            .into_iter()
            .chain(guard.iter().map(String::as_str))
            .chain([
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
            ])
            .collect();
        let listed = capture(&argv, None, &[], Some(git_timeout()));
        let out = match listed {
            Ok(o) if o.code == 0 => o.stdout,
            _ => {
                return Err(fail(
                    format!(
                        "git could not list ignored folders in {}; nothing was removed",
                        wt.display()
                    ),
                    1,
                ))
            }
        };
        let mut targets: Vec<String> = out
            .split('\0')
            .filter(|entry| {
                !entry.is_empty()
                    && Path::new(entry.trim_end_matches('/')).file_name()
                        == Some("node_modules".as_ref())
            })
            .map(|entry| entry.trim_end_matches('/').to_string())
            .collect();
        targets.sort();
        targets
    } else {
        let name = name.unwrap();
        let rel = format!(".context/{name}");
        let path = wt.join(".context").join(name);
        if fs::symlink_metadata(&path).is_ok() {
            let ignored = capture(
                &["git", "-C", &wt_text, "check-ignore", "-q", &rel],
                None,
                &[],
                Some(git_timeout()),
            )
            .is_ok_and(|o| o.code == 0);
            if ignored {
                vec![rel]
            } else {
                left.push(format!(
                    "{}: not ignored by git, left in place",
                    path.display()
                ));
                Vec::new()
            }
        } else {
            Vec::new()
        }
    };
    for rel in &targets {
        let parts: Vec<&std::ffi::OsStr> = Path::new(rel).iter().collect();
        let path = wt.join(parts.iter().collect::<PathBuf>());
        let mut linked = false;
        for i in 1..=parts.len() {
            if link(&wt.join(parts[..i].iter().collect::<PathBuf>()))? {
                linked = true;
                break;
            }
        }
        if linked {
            left.push(format!(
                "{}: a symlink or junction, left in place",
                path.display()
            ));
        } else if !path.is_dir() {
            left.push(format!("{}: not a folder, left in place", path.display()));
        } else {
            remove(&path, &mut removed, &mut left);
        }
    }
    Ok((removed, left))
}

fn print_lists(removed: Vec<String>, left: Vec<String>) -> Res<()> {
    let failed = !left.is_empty();
    println!(
        "{}",
        dumps(&json!({"removed": removed, "left": left}), INDENT2)
    );
    if failed {
        return Err(exit(1));
    }
    Ok(())
}

pub fn clean_cmd(call: &Call) -> Res<()> {
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    let what = call.args[1].as_str();
    let rest = &call.args[2..];
    let usable = match what {
        "node_modules" | "temp" => rest.is_empty(),
        "scratch" => rest.len() == 1 && SCRATCH_NAME.is_full(&rest[0]),
        _ => false,
    };
    if !usable {
        return Err(fail(USAGE_CLEAN, 2));
    }
    let (removed, left) = if what == "temp" {
        clean_temp(&temp_root()?.join(format!("factory-{slug}-{job_id}")))?
    } else {
        let wt = home.join("worktrees").join(&slug).join(&job_id);
        clean_worktree(&wt, what, rest.first().map(String::as_str))?
    };
    print_lists(removed, left)
}

/// Make the lowest free scratch-<n> folder under temp. An existing name is skipped, never reused.
fn new_scratch(temp: &Path) -> Res<PathBuf> {
    let mut n = 1;
    loop {
        let path = temp.join(format!("scratch-{n}"));
        match create_dir_private(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(io_fail(e, &path)),
        }
    }
}

/// Print a new empty folder under the job's temp folder.
pub fn scratch_cmd(call: &Call) -> Res<()> {
    let (_, slug, job_id) = r2_target(&call.args[0], true)?;
    let path = new_scratch(&make_job_temp(&slug, &job_id)?)?;
    println!("{}", path.display());
    Ok(())
}

/// (exit code as text, stdout) of gh <args>: ("1", "") when it cannot start, ("timeout", "") past 60 seconds.
fn gh_cli(gh: &Path, args: &[&str]) -> (String, String) {
    let gh = gh.to_string_lossy();
    let argv: Vec<&str> = std::iter::once(gh.as_ref())
        .chain(args.iter().copied())
        .collect();
    match capture(&argv, None, &[], Some(Duration::from_secs(60))) {
        Ok(o) => (o.code.to_string(), o.stdout),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => ("timeout".into(), String::new()),
        Err(_) => ("1".into(), String::new()),
    }
}

/// Why no open board job owns job_id's leftovers, or None when one does.
fn orphan_reason(jobs: &[Value], job_id: &str) -> Option<&'static str> {
    let Some(job) = jobs
        .iter()
        .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
    else {
        return Some("no job on the board");
    };
    let stage = job.get("stage").and_then(Value::as_str);
    if !stage.is_some_and(|s| TERMINAL.contains(&s)) {
        return None;
    }
    Some(if stage == Some("merged") {
        "job merged"
    } else {
        "job closed"
    })
}

/// The paths.md slug whose checkout shares cwd's git common dir, first by slug, else None.
fn workspace_project(cwd: &str, paths: &[(String, String)]) -> Option<String> {
    let common = |path: &str| {
        let out = git(Path::new(path), &["rev-parse", "--git-common-dir"]);
        (!out.is_empty()).then(|| resolve(&Path::new(path).join(&out)).ok())?
    };
    let target = common(cwd)?;
    let mut sorted = paths.to_vec();
    sorted.sort();
    sorted
        .into_iter()
        .find(|(_, path)| common(path).as_ref() == Some(&target))
        .map(|(slug, _)| slug)
}

/// A `factory-<id>` or `factory-<id>-<n>` folder's name without `factory-`, the job id in it and
/// that job's board row.
fn folder_job<'a>(jobs: &'a [Value], cwd: &str) -> Option<(String, String, Option<&'a Value>)> {
    let normal = normpath(cwd);
    let rest = basename(&normal).strip_prefix("factory-")?;
    let row = |id: &str| {
        jobs.iter()
            .find(|j| j.get("id").and_then(Value::as_str) == Some(id))
    };
    if let Some(job) = row(rest) {
        return Some((rest.to_string(), rest.to_string(), Some(job)));
    }
    let job_id = TRAILING_NUM.replace_all(rest, |_| String::new());
    let job = row(&job_id);
    Some((rest.to_string(), job_id, job))
}

/// (orphans, skipped): job branches on origin, open job PRs, job worktrees and factory-<id>
/// Paseo workspaces that no open board job owns. Only reads.
pub(crate) fn orphan_scan(home: &Path) -> Res<(Vec<Value>, Vec<String>)> {
    let board = read_board(home)?;
    let jobs = board_jobs(&board)?;
    let paths = read_paths(home)?;
    let gh = which("gh");
    scan(home, jobs, &paths, gh.as_deref(), paseo_bin().is_some())
}

/// The board's jobs, refusing anything but a list of objects, where Python would raise.
pub(crate) fn board_jobs(board: &Value) -> Res<&[Value]> {
    match board.get("jobs") {
        Some(Value::Array(jobs)) if jobs.iter().all(Value::is_object) => Ok(jobs),
        _ => Err(fail("the board's jobs is not a list of objects", 1)),
    }
}

fn scan(
    home: &Path,
    jobs: &[Value],
    paths: &[(String, String)],
    gh: Option<&Path>,
    paseo: bool,
) -> Res<(Vec<Value>, Vec<String>)> {
    let mut orphans: Vec<Value> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut add = |kind: &str, project: Value, job_id: &str, name: Value| {
        if let Some(reason) = orphan_reason(jobs, job_id) {
            orphans.push(
                json!({"kind": kind, "project": project, "job": job_id, "name": name, "reason": reason}),
            );
        }
    };

    let mut gh_missing = false;
    for (slug, path) in paths {
        if !Path::new(path).is_dir() {
            continue;
        }
        let base = worktree::project_base(home, slug).unwrap_or_else(|_| "main".into());
        let mut argv = vec!["git", "-C", path, "ls-remote", "--heads", "origin"];
        argv.extend(branch_patterns(jobs, slug));
        let listed = capture(
            &argv,
            None,
            &[("GIT_TERMINAL_PROMPT", "0")],
            Some(git_timeout()),
        );
        match listed {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => skipped.push(format!(
                "branches {slug}: git ls-remote timed out after {} s",
                git_timeout().as_secs()
            )),
            Err(_) => skipped.push(format!("branches {slug}: could not run git")),
            Ok(o) if o.code != 0 => skipped.push(format!(
                "branches {slug}: git ls-remote failed (exit {})",
                o.code
            )),
            Ok(o) => {
                for line in splitlines(&o.stdout, false) {
                    let reference = line.split_once('\t').map_or(line, |(_, r)| r);
                    if let Some(name) = reference.strip_prefix("refs/heads/") {
                        if let Some(job_id) = branch_owner(jobs, slug, &base, name) {
                            add("branch", json!(slug), &job_id, json!(name));
                        }
                    }
                }
            }
        }
        if gh_missing {
            continue;
        }
        let md = project_files(home, slug)?.0;
        let repo = if md.exists() {
            let meta = frontmatter(&md).map(|(m, _)| m).unwrap_or_default();
            fm_get(&meta, "repo").unwrap_or("").to_string()
        } else {
            String::new()
        };
        if repo.is_empty() {
            skipped.push(format!("prs {slug}: the project file names no repo"));
            continue;
        }
        let Some(gh) = gh else {
            gh_missing = true;
            skipped.push("prs: gh is not on PATH".into());
            continue;
        };
        let (code, out) = gh_cli(
            gh,
            &[
                "pr",
                "list",
                "-R",
                &repo,
                "--state",
                "open",
                "--json",
                "number,headRefName,url",
                "--limit",
                "500",
            ],
        );
        let prs = if code == "0" { loads(&out).ok() } else { None };
        let Some(Value::Array(prs)) = prs else {
            skipped.push(format!("prs {slug}: gh pr list failed (exit {code})"));
            continue;
        };
        for pr in &prs {
            let head = pr.get("headRefName").and_then(Value::as_str);
            if let Some(job_id) = head.and_then(|h| branch_owner(jobs, slug, &base, h)) {
                add(
                    "pr",
                    json!(slug),
                    &job_id,
                    pr.get("url").cloned().unwrap_or(Value::Null),
                );
            }
        }
    }

    let root = home.join("worktrees");
    let mut worktrees = |skipped: &mut Vec<String>| -> Result<(), PathBuf> {
        let list = |dir: &Path| -> Result<Vec<PathBuf>, PathBuf> {
            let mut found = fs::read_dir(dir)
                .and_then(|entries| {
                    entries
                        .map(|e| e.map(|e| e.path()))
                        .collect::<io::Result<Vec<_>>>()
                })
                .map_err(|_| dir.to_path_buf())?;
            found.sort();
            Ok(found)
        };
        let linked = |p: &Path| is_link(p).map_err(|_| p.to_path_buf());
        let projects = if linked(&root)? {
            vec![root.clone()]
        } else if root.is_dir() {
            list(&root)?
        } else {
            Vec::new()
        };
        for project in projects {
            if linked(&project)? {
                skipped.push(format!(
                    "worktrees: {} is a symlink or junction",
                    project.display()
                ));
                continue;
            }
            let folders = if project.is_dir() {
                list(&project)?
            } else {
                Vec::new()
            };
            let project_name = project
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            for folder in folders {
                if linked(&folder)? {
                    skipped.push(format!(
                        "worktrees: {} is a symlink or junction",
                        folder.display()
                    ));
                } else if folder.is_dir() {
                    let name = folder.file_name().unwrap().to_string_lossy();
                    add(
                        "worktree",
                        json!(project_name),
                        &name,
                        json!(folder.display().to_string()),
                    );
                }
            }
        }
        Ok(())
    };
    if let Err(path) = worktrees(&mut skipped) {
        skipped.push(format!("worktrees: could not read {}", path.display()));
    }

    if !paseo {
        skipped.push("workspaces: paseo is not on PATH".into());
    } else {
        let (code, out) = paseo_run(&["workspace", "ls", "--json"]);
        let spaces = if code == 0 { loads(&out).ok() } else { None };
        let spaces = match spaces {
            Some(Value::Array(spaces)) => spaces,
            _ => {
                skipped.push(format!(
                    "workspaces: paseo workspace ls failed (exit {code})"
                ));
                Vec::new()
            }
        };
        for space in &spaces {
            let Some(cwd) = space.get("cwd").and_then(Value::as_str) else {
                continue;
            };
            let Some((_, job_id, job)) = folder_job(jobs, cwd) else {
                continue;
            };
            let project = job.and_then(|j| j.get("project"));
            let project = if truthy(project) {
                project.cloned().unwrap()
            } else {
                json!(workspace_project(cwd, paths))
            };
            add("workspace", project, &job_id, json!(cwd));
        }
    }

    let key = |o: &Value| {
        let kind = o["kind"].as_str().unwrap_or_default();
        let index = ORPHAN_KINDS.iter().position(|k| *k == kind).unwrap_or(0);
        (index, o["name"].as_str().unwrap_or_default().to_string())
    };
    orphans.sort_by_key(key);
    Ok((orphans, skipped))
}

pub fn orphans_cmd(_call: &Call) -> Res<()> {
    let (orphans, skipped) = orphan_scan(&factory_home()?)?;
    println!(
        "{}",
        dumps(&json!({"orphans": orphans, "skipped": skipped}), INDENT2)
    );
    Ok(())
}

/// Why archive-workspace stops before reading the board, if it does.
fn early_reason(session: bool, paseo: Option<&Path>) -> Option<&'static str> {
    if !session {
        Some("not a Paseo session")
    } else if paseo.is_none() {
        Some("paseo is not on PATH")
    } else {
        None
    }
}

const SCRATCH: &str = ".context/";

/// Whether a porcelain line is untracked scratch under the worktree's .context/ folder.
pub(crate) fn is_context_scratch(line: &str) -> bool {
    line.strip_prefix("?? ")
        .is_some_and(|path| path.strip_prefix('"').unwrap_or(path).starts_with(SCRATCH))
}

/// What a workspace holds that no remote, other local branch or the branch's creation point keeps.
fn workspace_leftovers(cwd: &str) -> Vec<String> {
    let guard = git_guard(cwd, Some(git_timeout()));
    let git = |verb: &str, args: &[&str]| -> Result<Vec<String>, String> {
        let pairs: &[String] = match &guard {
            _ if !touches_files(&[verb]) => &[],
            Ok(pairs) => pairs,
            Err(reason) => return Err(format!("git {verb} failed: {reason}")),
        };
        let argv: Vec<&str> = ["git", "-C", cwd]
            .into_iter()
            .chain(pairs.iter().map(String::as_str))
            .chain([verb])
            .chain(args.iter().copied())
            .collect();
        match capture(&argv, None, &[], Some(git_timeout())) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                let secs = git_timeout().as_secs();
                Err(format!("git {verb} failed: timed out after {secs} s"))
            }
            Err(_) => Err(format!("git {verb} failed: could not run git")),
            Ok(o) if o.code != 0 => Err(format!("git {verb} failed: exit {}", o.code)),
            Ok(o) => Ok(splitlines(&o.stdout, false)
                .into_iter()
                .map(String::from)
                .collect()),
        }
    };
    let mut found: Vec<String> = match git("status", &["--porcelain"]) {
        Err(failed) => vec![failed],
        Ok(lines) => lines
            .iter()
            .filter(|l| !is_context_scratch(l))
            .map(|l| format!("uncommitted: {l}"))
            .collect(),
    };
    match git("branch", &["--show-current"]) {
        Err(failed) => found.push(failed),
        Ok(branch) => {
            let mut args: Vec<String> = ["--format=%h %s", "HEAD", "--not", "--remotes"]
                .map(String::from)
                .to_vec();
            if let Some(name) = branch.first() {
                args.push(format!("--exclude={name}"));
            }
            args.push("--branches".into());
            if let Some(name) = branch.first() {
                let reference = format!("refs/heads/{name}");
                match git("reflog", &["show", "--format=%H %gs", &reference]) {
                    Err(failed) => found.push(failed),
                    Ok(lines) => {
                        if let Some(last) = lines.last().filter(|l| CREATED.is_full(l)) {
                            args.push(last.split(' ').next().unwrap().to_string());
                        }
                    }
                }
            }
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match git("log", &args) {
                Err(failed) => found.push(failed),
                Ok(lines) => found.extend(lines.iter().map(|l| format!("commit: {l}"))),
            }
        }
    }
    found
}

/// The first 20 leftover lines, plus an `and <n> more` line when there are more.
fn cap_leftovers(mut found: Vec<String>) -> Vec<String> {
    let more = found.len().saturating_sub(20);
    found.truncate(20);
    if more > 0 {
        found.push(format!("and {more} more"));
    }
    found
}

/// Why the workspace stays: the first failed git call, else its unpushed commit count.
fn keep_reason(lines: &[String]) -> Option<String> {
    if let Some(failed) = lines.iter().find(|l| l.starts_with("git ")) {
        return Some(failed.clone());
    }
    match lines.iter().filter(|l| l.starts_with("commit: ")).count() {
        0 => None,
        1 => Some("1 unpushed commit".into()),
        n => Some(format!("{n} unpushed commits")),
    }
}

/// True for an unclaimed open job that needs nothing from a person.
fn unattended(j: &Value) -> bool {
    j.get("stage")
        .and_then(Value::as_str)
        .is_some_and(|s| !TERMINAL.contains(&s) && s != "needs-human")
        && !truthy(j.get("needs"))
        && !truthy(j.get("claim"))
}

/// True when the session's own job waits for a time or for a host other than this `device`.
fn parked(j: &Value, device: &str) -> bool {
    unattended(j) && (waiting_until(j).is_some() || needs_host(j).is_some_and(|h| h != device))
}

/// True when another job in the workspace waits. Pickup may start it on any host once its needs_host
/// is back, so that counts only while the host is offline, and an unread registry leaves the job open.
fn neighbor_parked(j: &Value, hosts: &HostWatch) -> bool {
    unattended(j) && (waiting_until(j).is_some() || hosts.holds(j).is_ok_and(|held| held.is_some()))
}

/// True when the job's agent is `agent`, or another one in workspace wks, on this Paseo server.
fn linked(j: &Value, wks: &str, server: &str, agent: &str, agents: &[Value]) -> bool {
    let link = |k| j.get("paseo")?.get(k)?.as_str();
    link("server") == Some(server)
        && link("agent").is_some_and(|a| {
            a == agent
                || agents.iter().any(|m| {
                    m.get("workspaceId").and_then(Value::as_str) == Some(wks)
                        && m.get("id").and_then(Value::as_str) == Some(a)
                })
        })
}

/// Why workspace wks is still in use, or None once no other agent in it is running and every other
/// job its agents ran is merged, closed or parked. The caller has checked `job_id` itself.
fn in_use_reason(
    jobs: &[Value],
    job_id: &str,
    wks: &str,
    server: &str,
    agent: &str,
    agents: &[Value],
    hosts: &HostWatch,
) -> Option<String> {
    let other = agents.iter().find(|a| {
        a.get("workspaceId").and_then(Value::as_str) == Some(wks)
            && a.get("id").and_then(Value::as_str) != Some(agent)
            && a.get("status").and_then(Value::as_str) == Some("running")
    });
    if let Some(other) = other {
        return Some(format!(
            "workspace {wks} has another running agent {}",
            py_str(&other["id"])
        ));
    }
    let open: Vec<String> = jobs
        .iter()
        .filter(|j| {
            linked(j, wks, server, agent, agents)
                && j.get("id").and_then(Value::as_str) != Some(job_id)
                && !j
                    .get("stage")
                    .and_then(Value::as_str)
                    .is_some_and(|s| TERMINAL.contains(&s))
                && !neighbor_parked(j, hosts)
        })
        .map(|j| py_str(&j["id"]))
        .collect();
    (!open.is_empty()).then(|| format!("workspace {wks} still has open jobs: {}", open.join(", ")))
}

/// path as Paseo folders are compared. os.path.normcase: Windows compares paths without case.
pub(crate) fn norm_folder(path: &str) -> String {
    let path = normpath(path);
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path
    }
}

/// This host's open Paseo workspaces.
fn workspaces() -> Res<Vec<Value>> {
    let (code, out) = paseo_run(&["workspace", "ls", "--json"]);
    match loads(&out) {
        Ok(Value::Array(spaces)) if code == 0 => Ok(spaces),
        _ => Err(fail(format!("paseo workspace ls failed: exit {code}"), 1)),
    }
}

/// The id of a worktree workspace, when it is safe to pass as an argument.
fn worktree_id(space: &Value) -> Option<&str> {
    let id = space.get("workspaceId")?.as_str()?;
    (space.get("isolation").and_then(Value::as_str) == Some("worktree")
        && PASEO_ID.is_full(id)
        && !id.starts_with('-'))
    .then_some(id)
}

/// The persistent or poc label on Paseo's workspace record, as stored; Err when its labels value is
/// not an array.
fn protected_label(workspace: &Value) -> Result<Option<String>, String> {
    let labels = match workspace.get("labels") {
        None => return Ok(None),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("labels is not an array".into()),
    };
    Ok(labels
        .iter()
        .filter_map(Value::as_str)
        .find(|l| matches!(l.trim().to_lowercase().as_str(), "persistent" | "poc"))
        .map(String::from))
}

/// How long the detached child first waits, so the session records exit 0 before its workspace goes.
const ARCHIVE_DELAY: Duration = Duration::from_secs(3);
/// The longest sleep between two tries.
const ARCHIVE_DELAY_MAX: Duration = Duration::from_secs(30);
/// How long the detached child sleeps in all before it gives up.
const ARCHIVE_WAIT: Duration = Duration::from_secs(30 * 60);
/// How long one Paseo archive call may take. Deleting a worktree can be slow.
const ARCHIVE_LIMIT: Duration = Duration::from_secs(120);
/// How long an agent must be quiet before the sweep archives its workspace.
const QUIET_MINUTES: i64 = 30;
/// The archive log moves to `archive-workspace.log.1` once it reaches this size.
const ARCHIVE_LOG_MAX: u64 = 1 << 20;

fn archive_log(home: &Path) -> io::Result<fs::File> {
    let dir = home.join("logs");
    fs::create_dir_all(&dir)?;
    let path = dir.join("archive-workspace.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() >= ARCHIVE_LOG_MAX) {
        let _ = fs::rename(&path, dir.join("archive-workspace.log.1"));
    }
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Start `archive-finish` in its own session, with its output in the archive log.
fn start_archive(home: &Path, wks: &str, agent: &str, job: &str) -> io::Result<()> {
    let log = archive_log(home)?;
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.arg("--home")
        .arg(home)
        .args(["archive-finish", wks, agent, job])
        // The worktree stays free to delete.
        .current_dir(home)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    crate::commands::pickup::detach(&mut cmd);
    cmd.spawn()?;
    Ok(())
}

pub fn archive_workspace(call: &Call) -> Res<()> {
    let flags = &call.args[1..];
    let check = flags == ["--check"];
    let all = call.args[0] == "--all";
    if !flags.is_empty() && (all || !check) {
        return Err(fail(
            "usage: archive-workspace <project-slug>/<job-id> [--check] | --all",
            2,
        ));
    }
    if all {
        let (mut archived, mut kept) = (Vec::new(), Vec::new());
        for s in sweep_workspaces(&factory_home()?)? {
            let job = s
                .project
                .map_or(s.job.clone(), |p| format!("{p}/{}", s.job));
            match s.outcome {
                Ok(saved) => archived.push(json!({"job": job, "workspace": s.wks, "saved": saved})),
                Err(reason) => kept.push(json!({"job": job, "workspace": s.wks, "reason": reason})),
            }
        }
        println!(
            "{}",
            dumps(&json!({"archived": archived, "kept": kept}), INDENT2)
        );
        return Ok(());
    }
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    archive_run(&home, &slug, &job_id, check, &|line| println!("{line}"))
}

/// Archive this session's workspace for a merged, closed or parked job, or with `check` only report
/// what would happen. `say` prints each JSON line.
fn archive_run(home: &Path, slug: &str, job_id: &str, check: bool, say: &dyn Fn(&str)) -> Res<()> {
    let session = paseo_session();
    let paseo = paseo_bin();
    if let Some(reason) = early_reason(session.is_some(), paseo.as_deref().map(Path::new)) {
        say(&dumps(
            &json!({"archived": null, "reason": reason}),
            DEFAULT,
        ));
        return Ok(());
    }
    let Some(session) = session else {
        return Err(fail("archive-workspace: no Paseo session", 1));
    };
    let agent = py_str(&session["agent"]);
    let server = py_str(&session["server"]);
    let board = read_board(home)?;
    let jobs = board_jobs(&board)?;
    let found = jobs
        .iter()
        .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id));
    let Some(found) = found else {
        return Err(fail(
            format!("no job {job_id} on the board. Nothing was written."),
            4,
        ));
    };
    let stage = found.get("stage");
    let device = device_name(home);
    let waiting = parked(found, &device);
    let hosts = HostWatch::new(home, &device, http::api);
    if !waiting
        && !stage
            .and_then(Value::as_str)
            .is_some_and(|s| s == "merged" || s == "closed")
    {
        return Err(fail(
            format!(
                "{job_id} is at {}, not merged, closed or parked",
                py_str(stage)
            ),
            2,
        ));
    }
    if waiting {
        let (folder, manifest, remote) = sync_state(home, slug, job_id)?;
        if let Some(problem) = sync_problems(&folder, &manifest, &remote)?.first() {
            let reason = format!("job files not pushed: {problem}");
            say(&dumps(
                &json!({"archived": null, "reason": reason}),
                DEFAULT,
            ));
            return Ok(());
        }
    }
    let (code, out) = paseo_run(&["inspect", &agent, "--json"]);
    let cwd = if code == 0 {
        loads(&out)
            .ok()
            .and_then(|v| v.get("Cwd")?.as_str().map(String::from))
    } else {
        None
    };
    let Some(cwd) = cwd else {
        return Err(fail(format!("paseo inspect failed: exit {code}"), 1));
    };
    let spaces = workspaces()?;
    let here = norm_folder(&cwd);
    let space = spaces.iter().find(|w| {
        w.get("cwd")
            .and_then(Value::as_str)
            .is_some_and(|c| norm_folder(c) == here)
    });
    let Some(space) = space else {
        let reason = format!("no Paseo workspace at {cwd}");
        say(&dumps(
            &json!({"archived": null, "reason": reason}),
            DEFAULT,
        ));
        return Ok(());
    };
    let wks = space.get("workspaceId");
    let id = worktree_id(space);
    let ours = basename(&here)
        .strip_prefix(&format!("factory-{job_id}"))
        .is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix('-')
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        });
    let Some(wks) = id else {
        let reason = format!(
            "workspace {} is not this job's worktree workspace",
            py_str(wks)
        );
        say(&dumps(
            &json!({"archived": null, "reason": reason}),
            DEFAULT,
        ));
        return Ok(());
    };
    let Some(Value::Array(agents)) = paseo_ls(&[]) else {
        return Err(fail("paseo ls failed", 1));
    };
    // The folder name already ties a merged or closed job to its own workspace.
    let reason = if (!ours || waiting) && !linked(found, wks, &server, &agent, &agents) {
        Some(format!("{job_id} was not run from workspace {wks}"))
    } else {
        in_use_reason(jobs, job_id, wks, &server, &agent, &agents, &hosts)
    };
    if let Some(reason) = reason {
        say(&dumps(
            &json!({"archived": null, "reason": reason}),
            DEFAULT,
        ));
        return Ok(());
    }
    if let Some(reason) = label_reason(wks) {
        say(&dumps(
            &json!({"archived": null, "reason": reason}),
            DEFAULT,
        ));
        return Ok(());
    }
    let all = workspace_leftovers(&cwd);
    let keep = keep_reason(&all);
    let uncommitted = all.iter().any(|l| l.starts_with("uncommitted: "));
    let leftovers = cap_leftovers(all);
    if check {
        let save_to = uncommitted.then(|| {
            format!(
                "{}/",
                home.join("backups").join(slug).join(job_id).display()
            )
        });
        say(&dumps(
            &json!({"archived": null, "would_archive": wks, "leftovers": leftovers,
                    "save_to": save_to, "keep": keep}),
            DEFAULT,
        ));
        return Ok(());
    }
    let kept = |why: &str| {
        let reason = format!("workspace {wks} kept: {why}");
        say(&dumps(
            &json!({"archived": null, "reason": reason}),
            DEFAULT,
        ));
    };
    if let Some(keep) = keep {
        kept(&keep);
        return Ok(());
    }
    let saved = if uncommitted {
        match worktree::save_patch(home, slug, job_id, Path::new(&cwd)) {
            Ok(saved) => saved,
            Err(e) => {
                kept(&format!("leftovers not saved: {e}"));
                return Ok(());
            }
        }
    } else {
        None
    };
    say(&dumps(
        &json!({"archived": wks, "leftovers": leftovers, "saved": saved}),
        DEFAULT,
    ));
    let _ = io::stdout().flush();
    let job = format!("{slug}/{job_id}");
    if let Err(e) = start_archive(home, wks, &agent, &job) {
        return Err(fail(
            format!(
                "could not start the workspace archive: {}",
                os_error(&e, None)
            ),
            1,
        ));
    }
    drop_markers(
        home, jobs, job_id, wks, &server, &agent, &agents, &device, &hosts,
    );
    Ok(())
}

/// Archive this session's workspace after it parked its own `job`. Prints to stderr and never fails,
/// so the board write that parked the job keeps its own output and exit code.
pub(crate) fn archive_parked(home: &Path, job: &Value) {
    if !parked(job, &device_name(home)) || paseo_session().is_none_or(|p| p != job["paseo"]) {
        return;
    }
    let target = format!("{}/{}", py_str(&job["project"]), py_str(&job["id"]));
    let done = r2_target(&target, true).and_then(|(home, slug, job_id)| {
        archive_run(&home, &slug, &job_id, false, &|line| {
            eprintln!("archive-workspace: {line}")
        })
    });
    if let Err(e) = done {
        eprintln!(
            "archive-workspace: job parked, archive failed: {}",
            e.stderr.trim_end()
        );
    }
}

const NO_SERVER: &str = "no Paseo server on this host";
const USAGE_ARCHIVE_FINISH: &str =
    "usage: archive-finish <workspace-id> <agent-id> <project-slug>/<job-id>";

/// The detached half of archive-workspace: archive the workspace once its agents are done, then the
/// session's agent if Paseo has not.
pub fn archive_finish(call: &Call) -> Res<()> {
    let [wks, agent, job] = &call.args[..] else {
        return Err(fail(USAGE_ARCHIVE_FINISH, 2));
    };
    let target = job
        .split_once('/')
        .filter(|(slug, job_id)| valid_job_target(slug, job_id));
    let Some((slug, job_id)) = target.filter(|_| {
        [wks, agent]
            .iter()
            .all(|id| PASEO_ID.is_full(id) && !id.starts_with('-'))
    }) else {
        return Err(fail(USAGE_ARCHIVE_FINISH, 2));
    };
    let home = factory_home()?;
    let attempt = || {
        let tried = archive_once(&home, slug, job_id, wks, Some(agent));
        let saved = match &tried {
            Ok(saved) => saved,
            Err(hold) => &hold.saved,
        };
        if let Some(entry) = saved {
            println!("{} {job} saved {entry}", now());
        }
        tried
    };
    retry_archive(wks, attempt, std::thread::sleep)
        .and_then(|_| match paseo_archive(&["archive", agent]) {
            Err(e) if !e.contains("already archived") && !e.contains("Agent not found") => Err(
                format!("workspace {wks} archived, but agent {agent} was not: {e}"),
            ),
            _ => Ok(()),
        })
        .map_err(|msg| fail(format!("{} {job} {msg}", now()), 1))
}

/// Why one archive attempt kept the workspace, whether a later try can pass, and where it had
/// already saved the leftovers.
struct Hold {
    reason: String,
    retry: bool,
    saved: Option<String>,
}

/// Run `paseo <args>`, or say how it failed in Paseo's own words.
fn paseo_archive(args: &[&str]) -> Result<(), String> {
    let bin = paseo_bin().ok_or("paseo is not on PATH")?;
    let command = format!("paseo {}", args.join(" "));
    let out = match paseo_out(&bin, args, ARCHIVE_LIMIT) {
        Ok(out) if out.code == 0 => return Ok(()),
        Ok(out) => out,
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            let secs = ARCHIVE_LIMIT.as_secs();
            return Err(format!("{command} timed out after {secs} s"));
        }
        Err(e) => return Err(format!("{command} failed: {}", os_error(&e, None))),
    };
    let text = [&out.stderr, &out.stdout]
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .into_iter()
        .find(|t| !t.is_empty())
        .map(|t| format!(": {}", t.chars().take(300).collect::<String>()));
    Err(format!(
        "{command} exit {}{}",
        out.code,
        text.unwrap_or_default()
    ))
}

fn in_workspace(a: &Value, wks: &str) -> bool {
    a.get("workspaceId").and_then(Value::as_str) == Some(wks)
}

/// Why an agent in workspace wks, or the session's own `agent`, is not done: it is working, or it
/// waits for an answer.
fn busy_reason(wks: &str, agent: Option<&str>, agents: &[Value]) -> Option<String> {
    let ours: Vec<&Value> = agents
        .iter()
        .filter(|a| {
            in_workspace(a, wks) || agent.is_some() && a.get("id").and_then(Value::as_str) == agent
        })
        .collect();
    let working = ours.iter().find_map(|a| {
        let status = py_str(a.get("status"));
        (!matches!(status.as_str(), "idle" | "closed" | "error"))
            .then(|| format!("agent {} is {status}", py_str(&a["id"])))
    });
    working.or_else(|| {
        ours.iter().find_map(|a| {
            let id = py_str(&a["id"]);
            match awaits_permission(&id) {
                Some(false) => None,
                Some(true) => Some(format!("agent {id} waits for an answer")),
                None => Some(format!("agent {id} permission state unknown")),
            }
        })
    })
}

/// Why workspace wks's labels keep it, if they do.
fn label_reason(wks: &str) -> Option<String> {
    match paseo_workspace(wks).and_then(|w| protected_label(&w)) {
        Ok(None) => None,
        Ok(Some(label)) => Some(format!("workspace {wks} is labeled {label}")),
        Err(cause) => Some(format!("workspace {wks} labels unknown: {cause}")),
    }
}

/// Why a merged or closed job's workspace still has work, which the sweep cannot ask a session about.
fn left_open_reason(home: &Path, job: &Value, wks: &str, agents: &[Value]) -> Option<String> {
    let id = py_str(&job["id"]);
    if truthy(job.get("needs")) {
        return Some(format!("{id} needs a person"));
    }
    if close_out_due(job) {
        return Some(format!("{id} still owes its close-out"));
    }
    let folder = home.join("jobs").join(py_str(&job["project"])).join(&id);
    match read_text(&folder.join("decision.md")) {
        Ok(text) => {
            let owed = text
                .lines()
                .skip_while(|l| l.trim_end() != "## Rollout")
                .skip(1)
                .take_while(|l| !l.starts_with("## "))
                .any(|l| {
                    l.trim_start().starts_with('|')
                        && l.contains("for a person")
                        && !l.contains("declined")
                });
            if owed {
                return Some(format!("{id} has a rollout step for a person"));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Some("cannot read decision.md".into()),
    }
    let ours = || agents.iter().filter(|a| in_workspace(a, wks));
    let waiting = ours().find_map(|a| {
        let count = a
            .get("waitingOn")
            .and_then(Value::as_u64)
            .or_else(|| a.get("backgroundWork")?.get("count")?.as_u64())
            .unwrap_or(0);
        let open = a.get("status").and_then(Value::as_str) != Some("closed");
        (open && count > 0).then(|| {
            let tasks = if count == 1 { "task" } else { "tasks" };
            format!("agent {} waits on {count} {tasks}", py_str(&a["id"]))
        })
    });
    waiting.or_else(|| {
        ours().find_map(|a| {
            let agent = py_str(&a["id"]);
            let Some(at) = updated_at(Some(a)) else {
                return Some(format!("agent {agent} last activity unknown"));
            };
            let minutes = (unix_now() - at).max(0) / 60;
            (minutes < QUIET_MINUTES).then(|| {
                let unit = if minutes == 1 { "minute" } else { "minutes" };
                format!("agent {agent} was active {minutes} {unit} ago")
            })
        })
    })
}

/// Remove the claim markers of the jobs that waited in an archived workspace. Pickup messages a
/// linked agent only while its marker exists.
#[allow(clippy::too_many_arguments)]
fn drop_markers(
    home: &Path,
    jobs: &[Value],
    job_id: &str,
    wks: &str,
    server: &str,
    agent: &str,
    agents: &[Value],
    device: &str,
    hosts: &HostWatch,
) {
    for j in jobs {
        let id = j.get("id").and_then(Value::as_str).unwrap_or_default();
        if linked(j, wks, server, agent, agents)
            && (id == job_id && parked(j, device) || neighbor_parked(j, hosts))
        {
            let theirs = py_str(&j["paseo"]["agent"]);
            if let Some(marker) = claims::paseo_claim_path(home, id, &theirs) {
                let _ = fs::remove_file(marker);
            }
        }
    }
}

/// Check every guard against Paseo and the board as they are now, save and clear the leftovers, and
/// archive workspace wks without --force. `agent` is the session's own, or None for the sweep.
/// Returns where the leftovers were saved.
fn archive_once(
    home: &Path,
    slug: &str,
    job_id: &str,
    wks: &str,
    agent: Option<&str>,
) -> Result<Option<String>, Hold> {
    let hold = |retry: bool, reason: String| Hold {
        reason,
        retry,
        saved: None,
    };
    let wait = |reason: String| hold(true, reason);
    let keep = |reason: String| hold(false, reason);
    let Some(Value::Array(agents)) = paseo_ls(&[]) else {
        return Err(wait("paseo ls failed".into()));
    };
    if let Some(reason) = busy_reason(wks, agent, &agents) {
        return Err(wait(reason));
    }
    let unread = |e: Exit| wait(format!("board unreadable: {}", e.stderr.trim_end()));
    let board = read_board(home).map_err(unread)?;
    let jobs = board_jobs(&board).map_err(unread)?;
    let text = |j: &Value, key: &str| j.get(key).and_then(Value::as_str).map(String::from);
    let found = jobs
        .iter()
        .find(|j| {
            text(j, "id").as_deref() == Some(job_id) && text(j, "project").as_deref() == Some(slug)
        })
        .ok_or_else(|| keep(format!("no job {job_id} on the board")))?;
    let device = device_name(home);
    let done = text(found, "stage").is_some_and(|s| TERMINAL.contains(&s.as_str()));
    if !done && !(agent.is_some() && parked(found, &device)) {
        return Err(keep(format!(
            "{job_id} is at {}",
            py_str(found.get("stage"))
        )));
    }
    let server = paseo_server().ok_or_else(|| keep(NO_SERVER.into()))?;
    let hosts = HostWatch::new(home, &device, http::api);
    let own = agent.unwrap_or_default();
    if let Some(reason) = in_use_reason(jobs, job_id, wks, &server, own, &agents, &hosts) {
        return Err(keep(reason));
    }
    if agent.is_none() {
        if let Some(reason) = left_open_reason(home, found, wks, &agents) {
            return Err(keep(reason));
        }
    }
    let spaces = workspaces().map_err(|_| keep("paseo workspace ls failed".into()))?;
    let Some(space) = spaces.iter().find(|w| in_workspace(w, wks)) else {
        return Ok(None);
    };
    let cwd = text(space, "cwd")
        .map(|c| normpath(&c))
        .ok_or_else(|| keep("paseo workspace ls failed".into()))?;
    let here = norm_folder(&cwd);
    let shared = spaces
        .iter()
        .find(|w| !in_workspace(w, wks) && text(w, "cwd").is_some_and(|c| norm_folder(&c) == here));
    if let Some(other) = shared {
        let other = py_str(other.get("workspaceId"));
        return Err(keep(format!("shares its folder with {other}")));
    }
    if let Some(reason) = label_reason(wks) {
        return Err(keep(reason));
    }
    let wt = Path::new(&cwd);
    if !worktree::is_worktree_root(wt) {
        return Err(keep("not the root of its own worktree".into()));
    }
    if let Some(reason) = keep_reason(&workspace_leftovers(&cwd)) {
        return Err(keep(reason));
    }
    let scratch = worktree::save_context(home, slug, job_id, wt)
        .map_err(|e| keep(format!("leftovers not saved: {e}")))?;
    let (patch, error) = worktree::save_and_reset(home, slug, job_id, wt);
    if let Some(why) = error
        .as_deref()
        .and_then(|e| e.strip_prefix("changes not saved: "))
    {
        // Nothing was cleared, and every later sweep would add another copy.
        if let Some(copy) = scratch {
            let _ = fs::remove_dir_all(copy);
        }
        return Err(keep(format!("leftovers not saved: {why}")));
    }
    // A folder git cannot clear comes back every sweep, so name its first backup again.
    let (patch, scratch) = if error.is_some() {
        let patch = patch.map(|entry| match entry.rsplit_once(" applies to ") {
            Some((file, head)) => {
                let file = worktree::drop_repeat(file.into());
                format!("{} applies to {head}", file.display())
            }
            None => entry,
        });
        (patch, scratch.map(worktree::drop_repeat))
    } else {
        (patch, scratch)
    };
    let scratch = scratch.map(|copy| format!("scratch copied to {}", copy.display()));
    let saved: Vec<String> = patch.into_iter().chain(scratch).collect();
    let saved = (!saved.is_empty()).then(|| saved.join(", "));
    if let Some(reason) = error {
        return Err(Hold {
            saved,
            ..keep(reason)
        });
    }
    if let Err(reason) = paseo_archive(&["workspace", "archive", wks]) {
        return Err(Hold {
            retry: reason.contains("still running"),
            reason,
            saved,
        });
    }
    drop_markers(
        home, jobs, job_id, wks, &server, own, &agents, &device, &hosts,
    );
    Ok(saved)
}

/// What the sweep did with one `factory-<id>` workspace: where it saved the leftovers, or why it kept it.
pub(crate) struct Swept {
    pub project: Option<String>,
    pub job: String,
    pub wks: String,
    /// Whether the job is merged or closed.
    pub finished: bool,
    pub outcome: Result<Option<String>, String>,
}

/// Archive this host's `factory-<id>` and `factory-<id>-<n>` workspaces whose job is merged or
/// closed, one guarded attempt each.
pub(crate) fn sweep_workspaces(home: &Path) -> Res<Vec<Swept>> {
    if paseo_bin().is_none() {
        return Err(fail("paseo is not on PATH", 1));
    }
    if paseo_server().is_none() {
        return Err(fail(NO_SERVER, 1));
    }
    let spaces = workspaces()?;
    let board = read_board(home)?;
    let jobs = board_jobs(&board)?;
    let mut swept = Vec::new();
    for space in &spaces {
        let cwd = space.get("cwd").and_then(Value::as_str);
        let Some((folder, job_id, row)) = cwd.and_then(|cwd| folder_job(jobs, cwd)) else {
            continue;
        };
        let text = |key| row.and_then(|j| j.get(key)?.as_str());
        let project = text("project").map(String::from);
        let slug = project.as_deref().unwrap_or_default();
        let finished = text("stage").is_some_and(|s| TERMINAL.contains(&s));
        let outcome = match (row, worktree_id(space)) {
            (None, _) => Err("no job on the board".into()),
            (_, None) => Err("not a worktree workspace".into()),
            _ if !valid_job_target(slug, &job_id) => Err("not a valid job target".into()),
            (Some(row), _) if !finished => {
                Err(format!("{job_id} is at {}", py_str(row.get("stage"))))
            }
            (_, Some(wks)) => {
                archive_once(home, slug, &job_id, wks, None).map_err(|hold| match hold.saved {
                    Some(entry) => format!("{}; leftovers saved: {entry}", hold.reason),
                    None => hold.reason,
                })
            }
        };
        swept.push(Swept {
            job: if row.is_some() { job_id } else { folder },
            project,
            wks: py_str(space.get("workspaceId")),
            finished,
            outcome,
        });
    }
    Ok(swept)
}

/// Run `attempt` after growing sleeps until it archives the workspace, hits a reason that waiting
/// cannot change, or ARCHIVE_WAIT of sleep has passed.
fn retry_archive(
    wks: &str,
    mut attempt: impl FnMut() -> Result<Option<String>, Hold>,
    mut sleep: impl FnMut(Duration),
) -> Result<Option<String>, String> {
    let (mut delay, mut slept) = (ARCHIVE_DELAY, Duration::ZERO);
    loop {
        sleep(delay);
        slept += delay;
        let Hold { reason, retry, .. } = match attempt() {
            Ok(saved) => return Ok(saved),
            Err(hold) => hold,
        };
        if !retry {
            return Err(format!("workspace {wks} kept: {reason}"));
        }
        if slept >= ARCHIVE_WAIT {
            let minutes = ARCHIVE_WAIT.as_secs() / 60;
            return Err(format!(
                "workspace {wks} kept after {minutes} minutes: {reason}"
            ));
        }
        delay = (delay * 2).min(ARCHIVE_DELAY_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;

    fn run_git(wt: &Path, args: &[&str]) {
        let wt = wt.to_string_lossy();
        let base = [
            "git",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-C",
            &wt,
        ];
        let argv: Vec<&str> = base.iter().chain(args).copied().collect();
        assert_eq!(capture(&argv, None, &[], None).unwrap().code, 0, "{args:?}");
    }

    /// A worktree at <home>/worktrees/sample/001-test that ignores node_modules and .context.
    fn worktree(name: &str) -> (PathBuf, PathBuf) {
        let home = temp_dir(name);
        let wt = home.join("worktrees/sample/001-test");
        fs::create_dir_all(wt.join("sub")).unwrap();
        run_git(&wt, &["init", "-q"]);
        fs::write(
            wt.join(".gitignore"),
            "/node_modules/\n/sub/node_modules/\n/.context/\n",
        )
        .unwrap();
        fs::write(wt.join("sub/tracked.txt"), "tracked\n").unwrap();
        run_git(&wt, &["add", "."]);
        run_git(&wt, &["commit", "-q", "-m", "base"]);
        (home, wt)
    }

    fn folder(wt: &Path, rel: &str) -> PathBuf {
        let path = wt.join(rel);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("file.js"), "x\n").unwrap();
        path
    }

    fn text(p: &Path) -> String {
        p.display().to_string()
    }

    #[test]
    fn clean_node_modules_removes_ignored_folders() {
        let (home, wt) = worktree("clean-modules");
        let (top, sub) = (folder(&wt, "node_modules"), folder(&wt, "sub/node_modules"));
        folder(&wt, ".context/capture-1");
        let got = clean_worktree(&wt, "node_modules", None).unwrap();
        assert_eq!(got, (vec![text(&top), text(&sub)], vec![]));
        assert!(!top.exists() && !sub.exists());
        assert!(wt.join("sub/tracked.txt").is_file() && wt.join(".gitignore").is_file());
        assert!(wt.join(".context/capture-1/file.js").is_file());
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn clean_node_modules_ignores_fsmonitor() {
        let (home, wt) = worktree("clean-fsmonitor");
        let fsm_ran = home.join("fsmonitor-ran");
        let fsm = home.join("fsm.sh");
        crate::shared::build::tests::script(
            &fsm,
            &format!("echo ran >> '{}'\nexit 1\n", fsm_ran.display()),
        );
        run_git(&wt, &["config", "core.fsmonitor", &text(&fsm)]);
        let modules = folder(&wt, "node_modules");
        let got = clean_worktree(&wt, "node_modules", None).unwrap();
        assert_eq!(got, (vec![text(&modules)], vec![]));
        assert!(!modules.exists());
        assert!(!fsm_ran.exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn clean_scratch_removes_one_folder() {
        let (home, wt) = worktree("clean-scratch");
        let (one, other) = (
            folder(&wt, ".context/capture-1"),
            folder(&wt, ".context/capture-2"),
        );
        let modules = folder(&wt, "node_modules");
        let got = clean_worktree(&wt, "scratch", Some("capture-1")).unwrap();
        assert_eq!(got, (vec![text(&one)], vec![]));
        assert!(!one.exists() && other.is_dir() && modules.is_dir());
        let none = clean_worktree(&wt, "scratch", Some("absent")).unwrap();
        assert_eq!(none, (vec![], vec![]));
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn clean_links_are_left_in_place() {
        use std::os::unix::fs::symlink;
        let (home, wt) = worktree("clean-links");
        let outside = home.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep\n").unwrap();
        symlink(&outside, wt.join("node_modules")).unwrap();
        fs::write(wt.join(".gitignore"), "/node_modules\n/.context/\n").unwrap();
        fs::create_dir(wt.join(".context")).unwrap();
        symlink(&outside, wt.join(".context/capture-1")).unwrap();
        let got = clean_worktree(&wt, "node_modules", None).unwrap();
        let left = format!(
            "{}: a symlink or junction, left in place",
            text(&wt.join("node_modules"))
        );
        assert_eq!(got, (vec![], vec![left]));
        let got = clean_worktree(&wt, "scratch", Some("capture-1")).unwrap();
        let left = format!(
            "{}: a symlink or junction, left in place",
            text(&wt.join(".context/capture-1"))
        );
        assert_eq!(got, (vec![], vec![left]));
        assert!(outside.join("keep.txt").is_file());
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn clean_temp_link_is_left() {
        let home = temp_dir("clean-temp-link");
        let path = home.join("factory-sample-009-x");
        assert_eq!(clean_temp(&path).unwrap(), (vec![], vec![]));
        fs::write(&path, "x\n").unwrap();
        let left = format!("{}: not a folder, left in place", text(&path));
        assert_eq!(clean_temp(&path).unwrap(), (vec![], vec![left]));
        fs::remove_file(&path).unwrap();
        let outside = home.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep\n").unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        let left = format!("{}: a symlink or junction, left in place", text(&path));
        assert_eq!(clean_temp(&path).unwrap(), (vec![], vec![left]));
        assert!(outside.join("keep.txt").is_file());
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn clean_worktree_link_exits_6() {
        let (home, wt) = worktree("clean-wt-link");
        let link = home.join("worktrees/sample/003-link");
        std::os::unix::fs::symlink(&wt, &link).unwrap();
        let modules = folder(&wt, "node_modules");
        let e = clean_worktree(&link, "node_modules", None).unwrap_err();
        assert_eq!(e.code, 6);
        assert_eq!(
            e.stderr,
            format!(
                "{} is a symlink or junction; nothing was removed\n",
                text(&link)
            )
        );
        assert!(modules.is_dir());
        let missing = home.join("worktrees/sample/002-absent");
        let e = clean_worktree(&missing, "node_modules", None).unwrap_err();
        assert_eq!(e.code, 4);
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn clean_reports_the_os_error() {
        use std::os::unix::fs::PermissionsExt;
        let (home, wt) = worktree("clean-os-error");
        let path = folder(&wt, ".context/capture-1");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555)).unwrap();
        let root = fs::write(path.join("probe"), "x").is_ok();
        let got = (!root).then(|| clean_worktree(&wt, "scratch", Some("capture-1")).unwrap());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(home).unwrap();
        if let Some(got) = got {
            let left = format!("{}: Permission denied", text(&path));
            assert_eq!(got, (vec![], vec![left]));
        }
    }

    #[test]
    fn orphans_skip_missing_tools() {
        let home = temp_dir("orphans-tools");
        let bare = home.join("bare");
        fs::create_dir_all(home.join("projects")).unwrap();
        fs::create_dir(&bare).unwrap();
        for slug in ["a", "b"] {
            fs::write(
                home.join(format!("projects/{slug}.md")),
                "---\nrepo: example/a\n---\n",
            )
            .unwrap();
        }
        let bare = text(&bare);
        let paths = vec![("a".to_string(), bare.clone()), ("b".to_string(), bare)];
        let (orphans, skipped) = scan(&home, &[], &paths, None, false).unwrap();
        assert!(orphans.is_empty());
        assert_eq!(
            skipped,
            [
                "branches a: git ls-remote failed (exit 128)",
                "prs: gh is not on PATH",
                "branches b: git ls-remote failed (exit 128)",
                "workspaces: paseo is not on PATH",
            ]
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn orphans_skip_unreadable_worktrees() {
        use std::os::unix::fs::PermissionsExt;
        let home = temp_dir("orphans-unreadable");
        let project = home.join("worktrees/factory");
        fs::create_dir_all(project.join("2031-stale")).unwrap();
        fs::set_permissions(&project, fs::Permissions::from_mode(0o000)).unwrap();
        let root = fs::read_dir(&project).is_ok();
        let got = (!root).then(|| scan(&home, &[], &[], None, false).unwrap());
        fs::set_permissions(&project, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&home).unwrap();
        if let Some((orphans, skipped)) = got {
            assert!(orphans.is_empty());
            assert_eq!(
                skipped,
                [
                    format!("worktrees: could not read {}", text(&project)),
                    "workspaces: paseo is not on PATH".to_string(),
                ]
            );
        }
    }

    #[test]
    fn archive_early_reasons() {
        let paseo = Some(Path::new("/bin/paseo"));
        assert_eq!(early_reason(false, paseo), Some("not a Paseo session"));
        assert_eq!(early_reason(true, None), Some("paseo is not on PATH"));
        assert_eq!(early_reason(true, paseo), None);
    }

    #[test]
    fn archive_in_use_reasons() {
        let job = |id: &str, stage: &str, server: &str, agent: &str| json!({"id": id, "stage": stage, "paseo": {"server": server, "agent": agent}});
        let jobs = [
            job("042-dark-mode", "merged", "srv_1", "agent-1"),
            job("043-other", "building", "srv_1", "agent-9"),
            job("045-closed", "closed", "srv_1", "agent-2"),
        ];
        let agents = [
            json!({"id": "agent-1", "status": "running", "workspaceId": "wks_0a1b"}),
            json!({"id": "agent-2", "status": "idle", "workspaceId": "wks_0a1b"}),
            json!({"id": "agent-9", "status": "running", "workspaceId": "wks_9z"}),
        ];
        // HostWatch hands its home to the api, so here the home is the registry's reply.
        fn api(
            home: &Path,
            _: &str,
            _: &str,
            _: Option<&[u8]>,
            _: &[u16],
            _: &[(&str, &str)],
        ) -> Res<http::Response> {
            Ok(http::Response {
                status: 200,
                headers: Vec::new(),
                body: home.to_str().unwrap().into(),
            })
        }
        let host_b = |offline: bool| {
            json!([{"id": "host-b", "state": "active", "status": {"scheduler": "cron"}, "offline": offline}])
                .to_string()
        };
        let reason_with = |registry: &str, jobs: &[Value], agents: &[Value]| {
            in_use_reason(
                jobs,
                "042-dark-mode",
                "wks_0a1b",
                "srv_1",
                "agent-1",
                agents,
                &HostWatch::new(Path::new(registry), "host-a", api),
            )
        };
        let offline = host_b(true);
        let reason = |jobs: &[Value], agents: &[Value]| reason_with(&offline, jobs, agents);
        assert_eq!(reason(&jobs, &agents), None);
        let ran = |j: &Value| linked(j, "wks_0a1b", "srv_1", "agent-1", &agents);
        assert!(ran(&jobs[0]));
        assert!(!ran(&job("042-dark-mode", "merged", "srv_1", "agent-9")));
        assert!(!ran(&job("042-dark-mode", "merged", "srv_2", "agent-1")));
        let mut running = agents.clone();
        running[1]["status"] = json!("running");
        assert_eq!(
            reason(&jobs, &running).as_deref(),
            Some("workspace wks_0a1b has another running agent agent-2")
        );
        let mut open = jobs.clone();
        open[1]["paseo"]["agent"] = json!("agent-1");
        assert_eq!(
            reason(&open, &agents).as_deref(),
            Some("workspace wks_0a1b still has open jobs: 043-other")
        );
        open[1]["needs_host"] = json!("host-b");
        assert_eq!(reason(&open, &agents), None);
        open[1]["needs_host"] = json!("host-a");
        assert_eq!(
            reason(&open, &agents).as_deref(),
            Some("workspace wks_0a1b still has open jobs: 043-other"),
            "a wait for this host is over"
        );
        open[1]["needs_host"] = json!("host-b");
        for registry in [&host_b(false), "not json"] {
            assert_eq!(
                reason_with(registry, &open, &agents).as_deref(),
                Some("workspace wks_0a1b still has open jobs: 043-other"),
                "{registry}"
            );
            let mut later = open.clone();
            later[1]["not_before"] = json!("2999-01-01T00:00:00Z");
            assert_eq!(reason_with(registry, &later, &agents), None, "{registry}");
        }
    }

    #[test]
    fn archive_parked_rows() {
        let row = |patch: Value| {
            let mut j = json!({"id": "042-dark-mode", "stage": "build", "needs_host": "host-b"});
            for (key, value) in patch.as_object().unwrap() {
                j[key] = value.clone();
            }
            j
        };
        for yes in [
            json!({}),
            json!({"needs_host": null, "not_before": "2999-01-01T00:00:00Z"}),
            json!({"needs": null, "claim": null}),
            json!({"needs_host": "host-a", "not_before": "2999-01-01T00:00:00Z"}),
        ] {
            assert!(parked(&row(yes.clone()), "host-a"), "{yes}");
        }
        for no in [
            json!({"claim": {"device": "test", "session": "abc123"}}),
            json!({"needs": "pick a color"}),
            json!({"stage": "needs-human"}),
            json!({"stage": "merged"}),
            json!({"stage": "closed"}),
            json!({"stage": null}),
            json!({"needs_host": null}),
            json!({"needs_host": "host-a"}),
            json!({"needs_host": null, "not_before": "2020-01-01T00:00:00Z"}),
        ] {
            assert!(!parked(&row(no.clone()), "host-a"), "{no}");
        }
    }

    #[test]
    fn archive_protected_labels() {
        let label = |labels: Value| protected_label(&json!({ "labels": labels }));
        assert_eq!(label(json!(["Persistent"])), Ok(Some("Persistent".into())));
        assert_eq!(label(json!(["Blue", " POC "])), Ok(Some(" POC ".into())));
        assert_eq!(label(json!(["Blue"])), Ok(None));
        assert_eq!(label(json!([])), Ok(None));
        for bad in [json!("persistent"), json!(null), json!({"0": "poc"})] {
            assert_eq!(label(bad), Err("labels is not an array".into()));
        }
        assert_eq!(protected_label(&json!({})), Ok(None));
    }

    #[test]
    fn archive_retry() {
        let hold = |reason: &str, retry: bool| Hold {
            reason: reason.into(),
            retry,
            saved: None,
        };
        let run = |replies: Vec<Result<Option<String>, Hold>>, last: fn() -> Hold| {
            let mut replies = replies.into_iter();
            let mut naps: Vec<u64> = Vec::new();
            let result = retry_archive(
                "wks_0a1b",
                || replies.next().unwrap_or_else(|| Err(last())),
                |nap| naps.push(nap.as_secs()),
            );
            (result, naps)
        };
        let busy = || Hold {
            reason: "agent agent-1 is running".into(),
            retry: true,
            saved: None,
        };
        let replies = vec![
            Err(hold("agent agent-1 is running", true)),
            Ok(Some("entry".into())),
        ];
        assert_eq!(run(replies, busy), (Ok(Some("entry".into())), vec![3, 6]));
        assert_eq!(
            run(vec![Err(hold("1 unpushed commit", false))], busy),
            (
                Err("workspace wks_0a1b kept: 1 unpushed commit".into()),
                vec![3]
            )
        );
        let (result, naps) = run(Vec::new(), busy);
        assert_eq!(
            result,
            Err("workspace wks_0a1b kept after 30 minutes: agent agent-1 is running".into())
        );
        assert_eq!(naps[..6], [3, 6, 12, 24, 30, 30]);
        let slept: u64 = naps.iter().sum();
        assert!((1800..1830).contains(&slept), "{slept}");
    }

    #[cfg(unix)]
    #[test]
    fn archive_retry_waits_for_an_unreadable_board() {
        let _lock = crate::shared::test_env_lock();
        let home = temp_dir("archive-board-unread");
        let bin = home.join("bin");
        fs::create_dir(&bin).unwrap();
        crate::shared::build::tests::script(&bin.join("paseo"), "echo '[]'\n");
        let path = std::env::var_os("PATH");
        let mut dirs = vec![bin];
        dirs.extend(std::env::split_paths(path.as_deref().unwrap_or_default()));
        std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
        let tried = archive_once(
            &home,
            "sample",
            "042-dark-mode",
            "wks_0a1b",
            Some("agent-1"),
        );
        match path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        let hold = tried.err().unwrap();
        assert!(hold.retry, "{}", hold.reason);
        assert!(
            hold.reason.starts_with("board unreadable: "),
            "{}",
            hold.reason
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn git_timeout_is_20s() {
        assert_eq!(GIT_TIMEOUT, Duration::from_secs(20));
        assert_eq!(git_timeout(), GIT_TIMEOUT);
    }

    #[cfg(unix)]
    #[test]
    fn archive_git_times_out() {
        let _lock = crate::shared::test_env_lock();
        TEST_GIT_TIMEOUT.with(|t| t.set(Some(Duration::from_secs(1))));
        let home = temp_dir("archive-git-times-out");
        let hung = home.join("hung");
        fs::create_dir_all(&hung).unwrap();
        let bin = home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        // Hangs only for the hung folder, so a concurrent test's git still runs.
        crate::shared::build::tests::script(
            &bin.join("git"),
            &format!(
                "if [ \"$2\" = \"{}\" ]; then sleep 60; fi\nexec /usr/bin/git \"$@\"\n",
                hung.display()
            ),
        );
        let path = std::env::var_os("PATH");
        let mut dirs = vec![bin];
        dirs.extend(std::env::split_paths(path.as_deref().unwrap_or_default()));
        std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
        let started = std::time::Instant::now();
        let found = workspace_leftovers(&hung.to_string_lossy());
        let waited = started.elapsed();
        match path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        assert!(waited >= Duration::from_secs(2), "waited {waited:?}");
        assert_eq!(
            found,
            [
                "git status failed: git config timed out after 1 s",
                "git branch failed: timed out after 1 s"
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn archive_leftovers_skip_context_scratch() {
        let _lock = crate::shared::test_env_lock();
        let home = temp_dir("archive-context-scratch");
        let global = home.join("gitconfig");
        fs::write(&global, "").unwrap();
        let xdg = home.join("xdg");
        fs::create_dir_all(&xdg).unwrap();
        let keys = [
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_NOSYSTEM",
            "XDG_CONFIG_HOME",
        ];
        let saved: Vec<_> = keys.iter().map(std::env::var_os).collect();
        std::env::set_var("GIT_CONFIG_GLOBAL", &global);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        std::env::set_var("XDG_CONFIG_HOME", &xdg);
        let wt = home.join("repo");
        fs::create_dir_all(wt.join(".context")).unwrap();
        let wts = wt.to_string_lossy();
        let git = |args: &[&str]| {
            let base = [
                "git",
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
            ];
            let argv: Vec<&str> = base
                .iter()
                .chain(["-C", &*wts].iter())
                .chain(args)
                .copied()
                .collect();
            assert_eq!(capture(&argv, None, &[], None).unwrap().code, 0, "{args:?}");
        };
        git(&["init", "-q"]);
        fs::write(wt.join("a.txt"), "a\n").unwrap();
        fs::write(wt.join(".context/pr-body.md"), "b\n").unwrap();
        git(&["add", "a.txt", ".context/pr-body.md"]);
        git(&["commit", "-qm", "init"]);
        fs::write(wt.join("a.txt"), "a\nmore\n").unwrap();
        fs::write(wt.join(".context/pr-body.md"), "b\nmore\n").unwrap();
        fs::write(wt.join(".context/a b.md"), "c\n").unwrap();
        fs::write(wt.join("notes.txt"), "d\n").unwrap();
        let found: Vec<String> = workspace_leftovers(&wts)
            .into_iter()
            .filter(|l| l.starts_with("uncommitted: "))
            .collect();
        for (key, value) in keys.iter().zip(saved) {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        assert_eq!(
            found,
            [
                "uncommitted:  M .context/pr-body.md",
                "uncommitted:  M a.txt",
                "uncommitted: ?? notes.txt"
            ]
        );
        assert!(is_context_scratch("?? .context/"));
        assert!(is_context_scratch("?? \".context/a\\\"b.md\""));
        assert!(!is_context_scratch("?? notes.txt"));
        assert!(!is_context_scratch(" M .context/x"));
        assert!(!is_context_scratch("?? rust/.context/"));
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn keep_reason_counts_commits_and_failures() {
        let lines = |l: &[&str]| -> Vec<String> { l.iter().map(|s| s.to_string()).collect() };
        let dirty = lines(&["uncommitted:  M src/export.js", "uncommitted: ?? notes.txt"]);
        assert_eq!(keep_reason(&dirty), None);
        assert_eq!(keep_reason(&[]), None);
        let one = lines(&["uncommitted: ?? notes.txt", "commit: abc1234 add export"]);
        assert_eq!(keep_reason(&one).as_deref(), Some("1 unpushed commit"));
        let two = lines(&["commit: abc1234 add export", "commit: def5678 fix export"]);
        assert_eq!(keep_reason(&two).as_deref(), Some("2 unpushed commits"));
        let failed = lines(&[
            "commit: abc1234 add export",
            "git status failed: exit 128",
            "git log failed: exit 128",
        ]);
        assert_eq!(
            keep_reason(&failed).as_deref(),
            Some("git status failed: exit 128")
        );
    }

    #[test]
    fn cap_leftovers_keeps_twenty() {
        let all: Vec<String> = (0..23).map(|n| format!("commit: {n:07} c")).collect();
        let capped = cap_leftovers(all.clone());
        assert_eq!(capped.len(), 21);
        assert_eq!(capped[..20], all[..20]);
        assert_eq!(capped[20], "and 3 more");
        assert_eq!(cap_leftovers(all[..20].to_vec()), all[..20]);
    }

    #[test]
    fn orphans_and_archive_refuse_a_malformed_board() {
        let merged = json!({"id": "042-dark-mode", "project": "sample", "stage": "merged"});
        for board in [
            json!({}),
            json!([1]),
            json!({"jobs": {}}),
            json!({"jobs": ["x"]}),
            json!({"jobs": [5, merged]}),
        ] {
            let e = board_jobs(&board).unwrap_err();
            assert_eq!(e.code, 1, "{board}");
            assert_eq!(e.stderr, "the board's jobs is not a list of objects\n");
        }
        let board = json!({"jobs": [merged]});
        assert_eq!(board_jobs(&board).unwrap(), &[merged]);
    }

    #[cfg(unix)]
    #[test]
    fn archive_normpath_matches_python() {
        let rows = [
            ("/a//b/./c/../d", "/a/b/d"),
            ("//x/y", "//x/y"),
            ("///x", "/x"),
            ("/..", "/"),
            ("a/../..", ".."),
            (
                "/work/factory-042-dark-mode/",
                "/work/factory-042-dark-mode",
            ),
            ("", "."),
        ];
        for (given, want) in rows {
            assert_eq!(normpath(given), want, "{given}");
        }
        assert_eq!(basename(&normpath("/work/factory-1/")), "factory-1");
    }

    #[test]
    fn archive_py_str_formats_like_python() {
        assert_eq!(py_str(None), "None");
        assert_eq!(py_str(Some(&Value::Null)), "None");
        assert_eq!(py_str(Some(&json!("-rf"))), "-rf");
        assert_eq!(py_str(Some(&json!(true))), "True");
        assert_eq!(py_str(Some(&json!(7))), "7");
    }

    #[test]
    fn archive_log_rotates() {
        let home = temp_dir("archive-log-rotates");
        let log = home.join("logs/archive-workspace.log");
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, vec![b'x'; ARCHIVE_LOG_MAX as usize]).unwrap();
        archive_log(&home).unwrap();
        let old = home.join("logs/archive-workspace.log.1");
        assert_eq!(fs::metadata(&old).unwrap().len(), ARCHIVE_LOG_MAX);
        assert_eq!(fs::metadata(&log).unwrap().len(), 0);
        fs::write(&log, "0123456789").unwrap();
        archive_log(&home).unwrap();
        assert_eq!(fs::metadata(&log).unwrap().len(), 10);
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn scratch_hands_out_the_next_folder() {
        use std::os::unix::fs::PermissionsExt;
        let temp = temp_dir("scratch-skips-taken");
        let first = new_scratch(&temp).unwrap();
        assert_eq!(first, temp.join("scratch-1"));
        fs::write(first.join("kept.txt"), "kept\n").unwrap();
        fs::write(temp.join("scratch-2"), "").unwrap();
        std::os::unix::fs::symlink(temp.join("absent"), temp.join("scratch-3")).unwrap();
        let next = new_scratch(&temp).unwrap();
        assert_eq!(next, temp.join("scratch-4"));
        assert_eq!(
            fs::read_to_string(first.join("kept.txt")).unwrap(),
            "kept\n"
        );
        for folder in [&first, &next] {
            let mode = fs::metadata(folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        fs::remove_dir_all(temp).unwrap();

        let temp = temp_dir("scratch-counts-up");
        for name in ["scratch-1", "scratch-2"] {
            assert_eq!(new_scratch(&temp).unwrap(), temp.join(name));
        }
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn scratch_name_refuses_paths() {
        for n in [
            "", ".", "..", "../x", "a/b", "a/../b", "/etc", "a\\b", "C:x", ".hidden",
        ] {
            assert!(!SCRATCH_NAME.is_full(n), "{n:?}");
        }
        for n in ["capture-1", "a..b"] {
            assert!(SCRATCH_NAME.is_full(n), "{n:?}");
        }
    }
}

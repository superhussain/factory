//! The worktree and cleanup commands, plus the checkout, prebuild and stop helpers pickup and ops share.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cli::Call;
use crate::commands::dev_port::release_port;
use crate::commands::disk;
use crate::commands::ops::{clean_temp, norm_folder};
use crate::shared::board::{job_branch, on_job_branch, own_branch, read_board, NOT_REMOVED};
use crate::shared::board_client;
use crate::shared::conf::{fm_get, frontmatter};
use crate::shared::consts::{PROJECT_SLUG, TERMINAL};
use crate::shared::exit::{exit, fail, Res};
use crate::shared::fs::{contained, create_dir_private, is_link, resolve, temp_root};
use crate::shared::home::{device_name, factory_home};
use crate::shared::proc::{
    capture, capture_input, git, git_guard, git_ok, origin_git, touches_files, which,
};
use crate::shared::project::{project_files, r2_target, read_paths, valid_job_target};
use crate::shared::py::{is_space, os_error, repr, strip};
use crate::shared::pyjson::{dumps, loads, INDENT2};
use crate::shared::pyre::{Flags, Pattern};
use crate::shared::pyval::py_str;
use crate::shared::time::{format_stamp, unix_now};

static REPO_PATH: Pattern = Pattern::new(r"[A-Za-z0-9_./-]{1,200}", Flags::ASCII);
static COMMIT: Pattern = Pattern::new(r"[0-9a-f]{40}", Flags::ASCII);
static GH_PR_PARTS: Pattern = Pattern::new(
    r"https://github\.com/([\w.-]+)/([\w.-]+)/pull/(\d{1,9})",
    Flags::ASCII,
);
static USE_FLAG: Pattern = Pattern::new(r", use --\w+ to .*", Flags::NONE);
static PREBUILD_DIR: Pattern = Pattern::new(r"[A-Za-z0-9._-]+(/[A-Za-z0-9._-]+)*", Flags::NONE);
// Checked at the worktree root, every folder between it and a listed folder, and the listed folder itself. The
// *mise* globs cover every mise config, rc, lock and conf.d name, such as .miserc.toml and .config/miserc.toml.
const PREBUILD_CONFIG_FILES: &[&str] = &[
    ":(glob)*mise*",
    ":(glob)*mise*/**",
    ":(glob).config/*mise*",
    ":(glob).config/*mise*/**",
    ".tool-versions",
    ".npmrc",
    "pnpm-workspace.yaml",
];
const PREBUILD_DIR_FILES: &[&str] = &[
    "pnpm-lock.yaml",
    "package.json",
    ".pnpmfile.cjs",
    ".pnpmfile.mjs",
];
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const PREBUILD_TIMEOUT: Duration = Duration::from_secs(600);
const LSOF_FALLBACKS: &[&str] = &["/usr/sbin/lsof", "/usr/bin/lsof"];
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
const GH_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_WAIT: Duration = Duration::from_secs(5);
const STOP_POLL: Duration = Duration::from_millis(500);

#[cfg(test)]
thread_local! {
    /// FETCH_TIMEOUT and GIT_TIMEOUT for this test thread: shorter so a timeout test need not wait
    /// them out, or longer for a test whose git is slow on a loaded host.
    static TEST_FETCH_TIMEOUT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    static TEST_GIT_TIMEOUT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

fn fetch_timeout() -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_FETCH_TIMEOUT.with(std::cell::Cell::get) {
        return limit;
    }
    FETCH_TIMEOUT
}

fn git_timeout() -> Duration {
    #[cfg(test)]
    if let Some(limit) = TEST_GIT_TIMEOUT.with(std::cell::Cell::get) {
        return limit;
    }
    GIT_TIMEOUT
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(is_space).filter(|w| !w.is_empty())
}

fn os_fail(e: &io::Error, path: &Path) -> crate::shared::exit::Exit {
    fail(os_error(e, Some(path)), 1)
}

/// `check_path(name) or name.startswith("-")`.
fn unsafe_branch(name: &str) -> bool {
    !REPO_PATH.is_full(name)
        || name.starts_with('/')
        || name.split('/').any(|p| p == "..")
        || name.starts_with('-')
}

/// The project file's base branch, or main.
pub(crate) fn project_base(home: &Path, slug: &str) -> Res<String> {
    let folder = home.join("projects");
    if PROJECT_SLUG.is_full(slug)
        && matches!(fs::symlink_metadata(&folder), Err(e) if e.kind() == io::ErrorKind::NotFound)
    {
        return Ok("main".to_string());
    }
    let project = project_files(home, slug)?.0;
    if !project.exists() {
        return Ok("main".to_string());
    }
    let meta = frontmatter(&project).map_err(|e| os_fail(&e, &project))?.0;
    Ok(fm_get(&meta, "base").unwrap_or("main").to_string())
}

/// Why repo's local base branch, or the given job branch, holds history origin's base does not descend from, as an
/// "unsafe checkout:" line, or None. It fetches origin's base first, so a stale origin/<base> cannot vouch for itself.
pub(crate) fn checkout_problem(
    home: &Path,
    slug: &str,
    repo: &str,
    branch: Option<&str>,
) -> Res<Option<String>> {
    let base = project_base(home, slug)?;
    if unsafe_branch(&base) {
        return Ok(Some(format!(
            "unsafe checkout: {slug} base {base} is not a safe branch name"
        )));
    }
    // git's stderr can carry origin's URL, credentials included, so neither fetch line includes it.
    let refspec = format!("+refs/heads/{base}:refs/remotes/origin/{base}");
    let argv = ["git", "-C", repo, "fetch", "-q", "origin", &refspec];
    match capture(
        &argv,
        None,
        &[("GIT_TERMINAL_PROMPT", "0")],
        Some(fetch_timeout()),
    ) {
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            let secs = fetch_timeout().as_secs();
            return Ok(Some(format!(
                "unsafe checkout: git fetch origin {base} timed out after {secs} s in {repo}"
            )));
        }
        Err(e) => return Err(fail(os_error(&e, None), 1)),
        Ok(r) if r.code != 0 => {
            let code = r.code;
            return Ok(Some(format!(
                "unsafe checkout: git fetch origin {base} failed in {repo} (exit {code})"
            )));
        }
        Ok(_) => {}
    }
    let repo_path = Path::new(repo);
    let roots_out = git(
        repo_path,
        &[
            "rev-list",
            "--max-parents=0",
            &format!("refs/remotes/origin/{base}"),
        ],
    );
    let roots: Vec<&str> = words(&roots_out).collect();
    if roots.is_empty() {
        return Ok(Some(format!(
            "unsafe checkout: origin/{base} has no root commit in {repo}"
        )));
    }
    if git(
        repo_path,
        &["rev-parse", "--verify", "-q", &format!("refs/heads/{base}")],
    )
    .is_empty()
    {
        return Ok(Some(format!(
            "unsafe checkout: {repo} has no local {base} branch; run git -C {repo} branch {base} origin/{base}"
        )));
    }
    let mut refs = vec![base.as_str()];
    if let Some(branch) = branch.filter(|b| !b.is_empty()) {
        if !git(
            repo_path,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_empty()
        {
            refs.push(branch);
        }
    }
    for r in refs {
        let out = git(
            repo_path,
            &["rev-list", "--max-parents=0", &format!("refs/heads/{r}")],
        );
        let mut foreign: Vec<&str> = words(&out).filter(|c| !roots.contains(c)).collect();
        foreign.sort_unstable();
        foreign.dedup();
        if let Some(first) = foreign.first() {
            let short: String = first.chars().take(12).collect();
            return Ok(Some(format!(
                "unsafe checkout: {repo} {r} has root {short}, which origin/{base} lacks, so it holds archive \
                 history; repoint it as docs/public-cutover.md \"Other hosts\" says"
            )));
        }
    }
    Ok(None)
}

/// This device's checkout of slug, from paths.md, failing 4 without one.
fn checkout_of(home: &Path, slug: &str) -> Res<String> {
    let paths = read_paths(home)?;
    match fm_get(&paths, slug).filter(|r| !r.is_empty()) {
        Some(repo) => Ok(repo.to_string()),
        None => Err(fail(
            format!(
                "{} has no entry for {slug}: run /factory init in this device's checkout of it",
                home.join("paths.md").display()
            ),
            4,
        )),
    }
}

/// Create or fast-forward a job's worktree from its branch on origin, then return its path.
fn worktree_in(home: &Path, slug: &str, job_id: &str, branch: &str) -> Res<PathBuf> {
    let repo = checkout_of(home, slug)?;
    if let Some(problem) = checkout_problem(home, slug, &repo, Some(branch))? {
        return Err(fail(problem, 6));
    }
    let wt = home.join("worktrees").join(slug).join(job_id);
    let wt_text = wt.to_string_lossy().into_owned();
    let repo = Path::new(&repo);
    // ls-remote prints nothing when origin lacks the branch.
    if !origin_git(
        repo,
        &["ls-remote", "origin", &format!("refs/heads/{branch}")],
    )?
    .is_empty()
    {
        origin_git(
            repo,
            &[
                "fetch",
                "origin",
                &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}"),
            ],
        )?;
    }
    let origin = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/remotes/origin/{branch}"),
        ],
    );
    if !wt.exists() {
        if !git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_empty()
        {
            git_ok(repo, &["worktree", "add", &wt_text, branch])?;
        } else if !origin.is_empty() {
            git_ok(
                repo,
                &[
                    "worktree",
                    "add",
                    "-b",
                    branch,
                    &wt_text,
                    &format!("origin/{branch}"),
                ],
            )?;
        } else {
            return Err(fail(format!("no {branch} branch here or on origin"), 4));
        }
    } else {
        on_job_branch(&wt, job_id, branch).map_err(|mut e| {
            e.code = 6;
            e
        })?;
    }
    if !origin.is_empty() {
        let counts = git_ok(
            &wt,
            &[
                "rev-list",
                "--left-right",
                "--count",
                &format!("HEAD...origin/{branch}"),
            ],
        )?;
        let mut counts = words(&counts);
        let (ahead, behind) = (counts.next().unwrap_or(""), counts.next().unwrap_or(""));
        if behind != "0" {
            if ahead != "0" || !git_ok(&wt, &["status", "--porcelain"])?.is_empty() {
                let dirty = if ahead != "0" {
                    ""
                } else {
                    " with uncommitted changes"
                };
                return Err(fail(
                    format!("{wt_text} is {ahead} ahead and {behind} behind origin/{branch}{dirty}. Nothing was changed"),
                    6,
                ));
            }
            git_ok(&wt, &["merge", "--ff-only", &format!("origin/{branch}")])?;
        }
    }
    prebuild(home, slug, job_id, &wt, repo)?;
    Ok(wt)
}

/// Create a new job's worktree on a new factory/<id> branch from the freshly fetched origin/<base>,
/// or from the freshly fetched origin/<stack_on> when it stacks on another job's branch.
pub(crate) fn new_job_worktree(
    home: &Path,
    slug: &str,
    job_id: &str,
    stack_on: Option<&str>,
) -> Res<PathBuf> {
    let repo = checkout_of(home, slug)?;
    let branch = format!("factory/{job_id}");
    if let Some(problem) = checkout_problem(home, slug, &repo, Some(&branch))? {
        return Err(fail(problem, 6));
    }
    let wt = home.join("worktrees").join(slug).join(job_id);
    let wt_text = wt.to_string_lossy().into_owned();
    if wt.exists() {
        return Err(fail(
            format!("{wt_text} already exists. Nothing was changed"),
            6,
        ));
    }
    let base = match stack_on {
        Some(b) => {
            origin_git(
                Path::new(&repo),
                &[
                    "fetch",
                    "origin",
                    &format!("+refs/heads/{b}:refs/remotes/origin/{b}"),
                ],
            )?;
            format!("origin/{b}")
        }
        None => format!("origin/{}", project_base(home, slug)?),
    };
    git_ok(
        Path::new(&repo),
        &["worktree", "add", "-b", &branch, &wt_text, &base],
    )?;
    copy_local_files(Path::new(&repo), &wt, &prebuild_config(home, slug).1);
    Ok(wt)
}

pub fn worktree(call: &Call) -> Res<()> {
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    disk::require_space(&home)?;
    let branch = job_branch(&read_board(&home)?, &job_id)?;
    let wt = worktree_in(&home, &slug, &job_id, &branch)?;
    println!("{}", wt.display());
    Ok(())
}

/// `data["version"] == 1`, which True and 1.0 also pass.
fn is_one(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() == Some(1.0),
        _ => false,
    }
}

/// The folders and the files <home>/prebuild.json lists for slug. A path that could leave the worktree is skipped.
fn prebuild_config(home: &Path, slug: &str) -> (Vec<String>, Vec<String>) {
    let path = home.join("prebuild.json");
    let bytes = match fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (Vec::new(), Vec::new()),
        other => other,
    };
    let lists = bytes
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|text| {
            let data = loads(&text).ok()?;
            let data = data.as_object()?;
            if !is_one(data.get("version")?) {
                return None;
            }
            let list = |key: &str| -> Option<Vec<String>> {
                let Some(map) = data.get(key) else {
                    return Some(Vec::new());
                };
                let Some(items) = map.as_object()?.get(slug) else {
                    return Some(Vec::new());
                };
                items
                    .as_array()?
                    .iter()
                    .map(|d| d.as_str().map(String::from))
                    .collect::<Option<Vec<String>>>()
            };
            Some((list("prebuild")?, list("copy")?))
        });
    let Some((dirs, files)) = lists else {
        eprintln!(
            "cannot read {}: use {{\"version\": 1, \"prebuild\": {{\"<project>\": [\"<dir>\", ...]}}, \"copy\": {{\"<project>\": [\"<file>\", ...]}}}}",
            path.display()
        );
        return (Vec::new(), Vec::new());
    };
    let inside = |list: Vec<String>, what: &str| -> Vec<String> {
        let ok: Vec<String> = list
            .iter()
            .filter(|d| PREBUILD_DIR.is_full(d) && !d.split('/').any(|p| p == ".."))
            .cloned()
            .collect();
        for d in &list {
            if !ok.contains(d) {
                eprintln!("{what} skips {d}: not inside the worktree");
            }
        }
        ok
    };
    (inside(dirs, "prebuild"), inside(files, "copy"))
}

/// Copy each listed gitignored file from checkout into wt, never over an existing path.
fn copy_local_files(checkout: &Path, wt: &Path, files: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    for f in files {
        let line = match copy_local_file(checkout, wt, f) {
            Ok(()) => format!("copied {f} from the checkout"),
            Err(line) => line,
        };
        eprintln!("{line}");
        lines.push(line);
    }
    lines
}

fn copy_local_file(checkout: &Path, wt: &Path, f: &str) -> Result<(), String> {
    let skip = |why: &str| format!("copy skips {f}: {why}");
    let (src, dest) = (checkout.join(f), wt.join(f));
    let within = |root: &Path, p: &Path| match (resolve(root), resolve(p)) {
        (Ok(root), Ok(inner)) => inner != root && contained(&root, &inner),
        _ => false,
    };
    if !within(wt, &dest) {
        return Err(skip("not inside the worktree"));
    }
    let meta = match fs::symlink_metadata(&src) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(skip("not in the checkout"));
        }
        Err(_) => return Err(skip("not a regular file in the checkout")),
    };
    if !meta.file_type().is_file() {
        return Err(skip("not a regular file in the checkout"));
    }
    if !within(checkout, &src) {
        return Err(skip("not inside the checkout"));
    }
    if fs::symlink_metadata(&dest).is_ok() {
        return Err(skip("already in the worktree"));
    }
    let ignored = capture(
        &[
            "git",
            "-C",
            &wt.to_string_lossy(),
            "check-ignore",
            "-q",
            "--",
            f,
        ],
        None,
        &[],
        Some(git_timeout()),
    );
    if !matches!(ignored, Ok(out) if out.code == 0) {
        return Err(skip("not gitignored in the worktree"));
    }
    let failed = |e: io::Error| format!("copy of {f} failed: {}", os_error(&e, None));
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut input = open_source(&src, &meta).map_err(|e| match e {
        Some(e) => failed(e),
        None => skip("changed in the checkout"),
    })?;
    let mut out = open.open(&dest).map_err(failed)?;
    io::copy(&mut input, &mut out).map_err(failed)?;
    Ok(())
}

/// The open error, or None when a final link made the open fail.
fn link_refused(e: io::Error) -> Option<io::Error> {
    #[cfg(unix)]
    if e.raw_os_error() == Some(crate::shared::fs::ELOOP) {
        return None;
    }
    Some(e)
}

/// src opened for reading without following a final link. Err(None) when it is not the file checked describes.
fn open_source(src: &Path, checked: &fs::Metadata) -> Result<fs::File, Option<io::Error>> {
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, crate::shared::fs::O_NOFOLLOW);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut open, 0x0020_0000);
    let file = open.open(src).map_err(link_refused)?;
    let opened = file.metadata().map_err(Some)?;
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        (opened.dev(), opened.ino()) == (checked.dev(), checked.ino())
    };
    #[cfg(windows)]
    let same = {
        use std::os::windows::fs::MetadataExt;
        opened.file_attributes() & 0x400 == 0
            && (
                opened.creation_time(),
                opened.last_write_time(),
                opened.file_size(),
            ) == (
                checked.creation_time(),
                checked.last_write_time(),
                checked.file_size(),
            )
    };
    if same {
        Ok(file)
    } else {
        Err(None)
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return -signal;
    }
    status.code().unwrap_or(1)
}

/// argv's exit code, run in cwd with stdout and stderr appended to log, or why it did not finish.
fn run_logged(argv: &[String], cwd: &Path, log: &Path, timeout: Duration) -> Result<i32, String> {
    let folder = log.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder).map_err(|e| os_error(&e, Some(folder)))?;
    let out = OpenOptions::new()
        .append(true)
        .create(true)
        .open(log)
        .map_err(|e| os_error(&e, Some(log)))?;
    let err = out.try_clone().map_err(|e| os_error(&e, Some(log)))?;
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .spawn()
        .map_err(|e| os_error(&e, Some(Path::new(&argv[0]))))?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().map_err(|e| os_error(&e, None))? {
            return Ok(exit_code(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("timed out after {} s", timeout.as_secs()));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// The loop of `prebuild`, with mise and pnpm given. Prints each line and returns them.
fn prebuild_with(
    home: &Path,
    slug: &str,
    job_id: &str,
    wt: &Path,
    dirs: &[String],
    mise: Option<PathBuf>,
    pnpm: Option<PathBuf>,
) -> Res<Vec<String>> {
    let mut lines = Vec::new();
    let say = |lines: &mut Vec<String>, line: String| {
        eprintln!("{line}");
        lines.push(line);
    };
    if dirs.is_empty() {
        return Ok(lines);
    }
    let project = project_files(home, slug)?.0;
    let meta = frontmatter(&project).map_err(|e| os_fail(&e, &project))?.0;
    let base = fm_get(&meta, "base")
        .filter(|b| !b.is_empty())
        .unwrap_or("main");
    let log = home.join("logs").join(format!("prebuild-{job_id}.log"));
    let wt_text = wt.to_string_lossy();
    for d in dirs {
        let folder = wt.join(d);
        if folder.join("node_modules").join(".modules.yaml").exists() {
            continue;
        }
        let inside = match (resolve(wt), resolve(&folder)) {
            (Ok(root), Ok(inner)) => inner != root && contained(&root, &inner),
            _ => false,
        };
        if !inside {
            say(
                &mut lines,
                format!("prebuild skips {d}: not inside the worktree"),
            );
            continue;
        }
        if !folder.join("pnpm-lock.yaml").is_file() {
            say(&mut lines, format!("prebuild skips {d}: no pnpm-lock.yaml"));
            continue;
        }
        let guard = match git_guard(&wt_text, None) {
            Ok(guard) => guard,
            Err(reason) => {
                say(&mut lines, format!("prebuild skips {d}: {reason}"));
                continue;
            }
        };
        let guard: Vec<&str> = guard.iter().map(String::as_str).collect();
        // The mise, npmrc and pnpm files a builder could change, checked in the working tree, untracked and
        // gitignored ones too.
        let parts: Vec<&str> = d.split('/').collect();
        let mut files: Vec<String> = Vec::new();
        for i in 0..=parts.len() {
            let prefix = if i == 0 {
                String::new()
            } else {
                parts[..i].join("/") + "/"
            };
            for name in PREBUILD_CONFIG_FILES {
                files.push(match name.strip_prefix(":(glob)") {
                    Some(rest) => format!(":(glob){prefix}{rest}"),
                    None => format!("{prefix}{name}"),
                });
            }
        }
        files.extend(PREBUILD_DIR_FILES.iter().map(|name| format!("{d}/{name}")));
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let origin_base = format!("refs/remotes/origin/{base}");
        let diff_argv = [
            &["git", "-C", &wt_text],
            &guard[..],
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--quiet",
                &origin_base,
                "--",
            ],
            &files[..],
        ]
        .concat();
        let status_argv = [
            &["git", "-C", &wt_text],
            &guard[..],
            &[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignored",
                "--",
            ],
            &files[..],
        ]
        .concat();
        let diff = capture(&diff_argv, None, &[], None);
        let status = capture(&status_argv, None, &[], None);
        let differs = match (diff, status) {
            (Ok(diff), Ok(status)) => {
                diff.code != 0 || status.code != 0 || !strip(&status.stdout).is_empty()
            }
            _ => true,
        };
        if differs {
            say(
                &mut lines,
                format!("prebuild skips {d}: its dependency files differ from origin/{base}"),
            );
            continue;
        }
        let tail = ["install", "--frozen-lockfile", "--ignore-pnpmfile"].map(String::from);
        let argv: Vec<String> = match (&mise, &pnpm) {
            (Some(mise), _) => [
                mise.to_string_lossy().into_owned(),
                "exec".into(),
                "--".into(),
                "pnpm".into(),
            ]
            .into_iter()
            .chain(tail)
            .collect(),
            (None, Some(pnpm)) => std::iter::once(pnpm.to_string_lossy().into_owned())
                .chain(tail)
                .collect(),
            (None, None) => {
                say(
                    &mut lines,
                    format!("prebuild skips {d}: pnpm is not on PATH"),
                );
                continue;
            }
        };
        match run_logged(&argv, &folder, &log, PREBUILD_TIMEOUT) {
            Ok(0) => say(
                &mut lines,
                format!("prebuilt {d} with pnpm install --frozen-lockfile"),
            ),
            Ok(code) => say(
                &mut lines,
                format!(
                    "prebuild of {d} failed (exit {code}); log: {}",
                    log.display()
                ),
            ),
            Err(why) => say(
                &mut lines,
                format!("prebuild of {d} failed ({why}); log: {}", log.display()),
            ),
        }
    }
    Ok(lines)
}

/// Install each listed folder from its frozen lockfile, only when its dependency files match origin/<base>.
pub(crate) fn prebuild(
    home: &Path,
    slug: &str,
    job_id: &str,
    wt: &Path,
    checkout: &Path,
) -> Res<()> {
    let (dirs, files) = prebuild_config(home, slug);
    copy_local_files(checkout, wt, &files);
    prebuild_with(home, slug, job_id, wt, &dirs, which("mise"), which("pnpm")).map(drop)
}

/// `lsof_exe`: found, else the first fallback this account can run.
fn lsof_exe_with(found: Option<PathBuf>, fallbacks: &[&Path]) -> Option<PathBuf> {
    found.or_else(|| {
        fallbacks
            .iter()
            .find(|p| runnable(p))
            .map(|p| p.to_path_buf())
    })
}

fn runnable(p: &Path) -> bool {
    let Ok(meta) = fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    return std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    {
        let _ = meta;
        true
    }
}

/// PIDs whose cwd is inside wt. Windows can't read another process's cwd, so it matches command lines instead,
/// which misses a process started with a relative path.
#[cfg(windows)]
fn worktree_pids(wt: &str, _proc_root: &Path, _lsof: Option<&Path>) -> Vec<u32> {
    let out = crate::shared::proc::run(&[
        "powershell",
        "-NoProfile",
        "-Command",
        "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId)`t$($_.ParentProcessId)`t$($_.CommandLine)\" }",
    ]);
    // The worktree path must end at a separator, quote, space, or the end, so 001-x doesn't match 001-xy.
    let needle = wt.to_lowercase();
    let matches = |line: &str| {
        let line = line.to_lowercase();
        line.match_indices(&needle).any(|(i, _)| {
            line[i + needle.len()..]
                .chars()
                .next()
                .is_none_or(|c| matches!(c, '\\' | '/' | '"' | '\'') || is_space(c))
        })
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (mut parents, mut hits) = (std::collections::HashMap::new(), Vec::new());
    for line in crate::shared::py::splitlines(&out, false) {
        let parts: Vec<&str> = line.splitn(3, '\t').collect();
        if parts.len() == 3 && digits(parts[0]) {
            let Ok(pid) = parts[0].parse::<u32>() else {
                continue;
            };
            parents.insert(
                pid,
                if digits(parts[1]) {
                    parts[1].parse().unwrap_or(0)
                } else {
                    0
                },
            );
            if matches(parts[2]) {
                hits.push(pid);
            }
        }
    }
    // Skip this process and every ancestor, so a launcher and its calling shell survive.
    let (mut ancestors, mut pid) = (std::collections::HashSet::new(), std::process::id());
    while pid != 0 && ancestors.insert(pid) {
        pid = parents.get(&pid).copied().unwrap_or(0);
    }
    hits.into_iter()
        .filter(|p| !ancestors.contains(p))
        .collect()
}

/// PIDs whose cwd is inside wt, from proc_root, else from lsof.
#[cfg(not(windows))]
fn worktree_pids(wt: &str, proc_root: &Path, lsof: Option<&Path>) -> Vec<u32> {
    let sep = format!("{wt}{}", std::path::MAIN_SEPARATOR);
    let inside = |path: &str| path == wt || path.starts_with(&sep);
    let mut found = Vec::new();
    if proc_root.is_dir() {
        for entry in fs::read_dir(proc_root).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            if let Ok(cwd) = fs::read_link(entry.path().join("cwd")) {
                if inside(&cwd.to_string_lossy()) {
                    found.push(pid);
                }
            }
        }
        return found;
    }
    let Some(exe) = lsof else { return found };
    let exe = exe.to_string_lossy();
    let mut pid = None;
    for line in crate::shared::py::splitlines(
        &crate::shared::proc::run(&[&exe, "-a", "-d", "cwd", "-Fpn"]),
        false,
    ) {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.parse::<u32>().ok();
        } else if let (Some(rest), Some(p)) = (line.strip_prefix('n'), pid) {
            if inside(rest) {
                found.push(p);
            }
        }
    }
    found
}

/// pid as a positive i32, or None for 0 or a value that does not fit, which kill would read as a process group
/// or every process this account owns.
fn single_pid(pid: u32) -> Option<i32> {
    i32::try_from(pid).ok().filter(|&p| p > 0)
}

/// Send SIGTERM to pid. False when pid is not a single process, so nothing was sent.
#[cfg(unix)]
fn terminate(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    let Some(pid) = single_pid(pid) else {
        return false;
    };
    // SAFETY: kill takes two integers and reads or writes no memory of this process.
    unsafe {
        kill(pid, SIGTERM);
    }
    true
}

#[cfg(windows)]
fn terminate(pid: u32) -> bool {
    if single_pid(pid).is_none() {
        return false;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
        fn TerminateProcess(process: isize, code: u32) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }
    const PROCESS_TERMINATE: u32 = 0x0001;
    // SAFETY: the handle comes from OpenProcess, is used only while open, and is closed once.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle != 0 {
            TerminateProcess(handle, 15);
            CloseHandle(handle);
        }
    }
    true
}

/// `proc_name(pid) != ""`.
fn proc_alive(pid: u32) -> bool {
    let pid = pid.to_string();
    if cfg!(windows) {
        let filter = format!("PID eq {pid}");
        let out = crate::shared::proc::run(&["tasklist", "/FI", &filter, "/NH"]);
        return !out.is_empty() && out.contains(&pid);
    }
    !strip(&crate::shared::proc::run(&[
        "ps", "-p", &pid, "-o", "comm=",
    ]))
    .is_empty()
}

/// `stop_pids` with the proc folder and lsof given.
fn stop_pids_with(wt: &Path, proc_root: &Path, lsof: Option<PathBuf>) -> Option<Vec<u32>> {
    // A link at wt or its parent would point the signals at another folder, and an empty or
    // unresolved wt would match every process.
    let linked = [Some(wt), wt.parent()]
        .into_iter()
        .flatten()
        .any(|p| !p.as_os_str().is_empty() && is_link(p).unwrap_or(true));
    let resolved = resolve(wt);
    let cause = if wt.as_os_str().is_empty() {
        "the path is empty"
    } else if linked {
        "it is a link or sits under one"
    } else if resolved.is_err() {
        "it cannot be resolved"
    } else {
        ""
    };
    let real = match resolved {
        Ok(real) if cause.is_empty() => real,
        _ => {
            eprintln!(
                "refusing to stop processes in {}: {cause}; no process was signalled",
                repr(&wt.to_string_lossy())
            );
            return None;
        }
    };
    if !cfg!(windows) && !proc_root.is_dir() && lsof.is_none() {
        eprintln!(
            "lsof not found, so processes in {} were not checked",
            real.display()
        );
        return None;
    }
    // Windows has no parent_id in std; its worktree_pids already skips every ancestor.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut skip = vec![std::process::id()];
    #[cfg(unix)]
    skip.push(std::os::unix::process::parent_id());
    let mut pids = worktree_pids(&real.to_string_lossy(), proc_root, lsof.as_deref());
    pids.sort_unstable();
    pids.dedup();
    pids.retain(|p| !skip.contains(p));
    // A pid that cannot be signalled counts as still running, so cleanup keeps the worktree.
    let (signalled, unsent): (Vec<u32>, Vec<u32>) = pids.into_iter().partition(|&p| terminate(p));
    let deadline = Instant::now() + STOP_WAIT;
    loop {
        let running: Vec<u32> = signalled
            .iter()
            .copied()
            .filter(|&p| proc_alive(p))
            .collect();
        if running.is_empty() || Instant::now() > deadline {
            let mut alive = [unsent, running].concat();
            alive.sort_unstable();
            return Some(alive);
        }
        thread::sleep(STOP_POLL);
    }
}

/// The PIDs still running in wt after SIGTERM, or None when processes were not checked.
pub(crate) fn stop_pids(wt: &Path) -> Option<Vec<u32>> {
    let fallbacks: Vec<&Path> = LSOF_FALLBACKS.iter().map(Path::new).collect();
    stop_pids_with(
        wt,
        Path::new("/proc"),
        lsof_exe_with(which("lsof"), &fallbacks),
    )
}

/// The git_guard pairs of every dir, deduplicated in order.
fn merged_guard(dirs: &[&str], timeout: Option<Duration>) -> Result<Vec<String>, String> {
    let mut guard: Vec<String> = Vec::new();
    for dir in dirs {
        for pair in git_guard(dir, timeout)?.chunks(2) {
            if !guard.chunks(2).any(|p| p == pair) {
                guard.extend_from_slice(pair);
            }
        }
    }
    Ok(guard)
}

/// (exit code, stdout, stderr) of program -C repo args. A timeout, a git that cannot start, or repo config or
/// index that changed while git ran gives (None, "", reason), so the caller keeps what it was about to remove.
fn run_git_with(
    program: &str,
    repo: &str,
    args: &[&str],
    timeout: Option<Duration>,
    input: Option<&[u8]>,
) -> (Option<i32>, String, String) {
    let guarded = touches_files(args);
    let mut guard: Vec<String> = Vec::new();
    if guarded {
        let mut dirs = vec![repo];
        // git worktree remove runs status inside the worktree, whose config can differ from repo's.
        if let ["worktree", "remove", .., path] = args {
            dirs.push(path);
        }
        guard = match merged_guard(&dirs, timeout) {
            Ok(guard) => guard,
            Err(reason) => return (None, String::new(), reason),
        };
    }
    let argv: Vec<&str> = [program, "-C", repo]
        .into_iter()
        .chain(guard.iter().map(String::as_str))
        .chain(args.iter().copied())
        .collect();
    match capture_input(&argv, None, &[("GIT_TERMINAL_PROMPT", "0")], timeout, input) {
        Ok(r) => {
            if guarded {
                let verb = args[0];
                let mut dirs = vec![repo];
                // A successful remove deleted the worktree, so only a failed one leaves it to check.
                if let (["worktree", "remove", .., path], false) = (args, r.code == 0) {
                    dirs.push(path);
                }
                let after = match merged_guard(&dirs, timeout) {
                    Ok(after) => after,
                    Err(reason) => {
                        return (
                            None,
                            String::new(),
                            format!("git {verb} ran, then its guard check failed: {reason}"),
                        )
                    }
                };
                if let Some(pair) = after
                    .chunks(2)
                    .find(|pair| !guard.chunks(2).any(|p| p == *pair))
                {
                    return (
                        None,
                        String::new(),
                        format!("git config changed while git {verb} ran: {}", pair[1]),
                    );
                }
            }
            (Some(r.code), strip(&r.stdout).to_string(), r.stderr)
        }
        Err(e) if e.kind() == io::ErrorKind::TimedOut => {
            let secs = timeout.unwrap_or_default().as_secs();
            (
                None,
                String::new(),
                format!("git {} timed out after {secs} s", args[0]),
            )
        }
        Err(_) => (
            None,
            String::new(),
            format!("could not run git {}", args[0]),
        ),
    }
}

fn run_git(repo: &str, args: &[&str], timeout: Option<Duration>) -> (Option<i32>, String, String) {
    run_git_with("git", repo, args, timeout, None)
}

/// The stripped stdout of git args, or git's first error line.
fn git_out(repo: &str, args: &[&str], timeout: Option<Duration>) -> Result<String, String> {
    git_out_input(repo, args, timeout, None)
}

/// `git_out`, with `input` written to git's stdin when given.
fn git_out_input(
    repo: &str,
    args: &[&str],
    timeout: Option<Duration>,
    input: Option<&[u8]>,
) -> Result<String, String> {
    match run_git_with("git", repo, args, timeout, input) {
        (None, _, err) => Err(err),
        (Some(0), out, _) => Ok(out),
        (Some(code), _, err) => {
            let err = USE_FLAG.replace_all(&err, |_| String::new());
            let first = crate::shared::py::splitlines(strip(&err), false)
                .first()
                .map(|l| l.to_string());
            Err(first.unwrap_or_else(|| format!("git exited {code}")))
        }
    }
}

fn first_error(repo: &str, args: &[&str], timeout: Option<Duration>) -> Option<String> {
    git_out(repo, args, timeout).err()
}

fn not_merged(repo: &str, detail: Option<&str>) -> String {
    let head = run_git(
        repo,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        Some(git_timeout()),
    )
    .1;
    let head = if head.is_empty() { "HEAD" } else { &head };
    match detail {
        Some(detail) => format!("not merged into {head} and {detail}"),
        None => format!("not merged into {head}"),
    }
}

/// None after deleting a branch whose tip origin holds, else the reason it stays.
fn pushed_tip_error(repo: &str, branch: &str) -> Option<String> {
    let r = format!("refs/heads/{branch}");
    let tip = run_git(repo, &["rev-parse", &r], Some(git_timeout())).1;
    if tip.is_empty() {
        return Some(not_merged(repo, None));
    }
    let (code, out, _) = run_git(repo, &["ls-remote", "origin", &r], Some(git_timeout()));
    if code != Some(0) {
        return Some(not_merged(repo, Some("origin could not be reached")));
    }
    if out.is_empty() {
        return Some(not_merged(repo, Some("origin has no such branch")));
    }
    if words(&out).collect::<Vec<_>>() != [tip.as_str(), r.as_str()] {
        return Some(not_merged(repo, Some("origin is at a different commit")));
    }
    delete_unless_checked_out(repo, branch, &tip)
}

/// Which worktree has the branch checked out, or git's error when it cannot list them. Ignores ASCII case, because on a
/// case-insensitive disk HEAD can say Develop while the ref is develop.
fn checked_out_error(repo: &str, branch: &str) -> Option<String> {
    let args = ["worktree", "list", "--porcelain"];
    let listed = match git_out(repo, &args, Some(git_timeout())) {
        Err(e) => return Some(e),
        Ok(listed) => listed,
    };
    let checked_out = format!("branch refs/heads/{branch}");
    let mut path = None;
    for line in crate::shared::py::splitlines(&listed, false) {
        if let Some(rest) = line.strip_prefix("worktree ") {
            path = Some(rest);
        } else if line.eq_ignore_ascii_case(&checked_out) {
            return Some(format!("checked out in {}", path.unwrap_or("None")));
        }
    }
    None
}

/// None after deleting the branch, guarded by tip, unless a worktree has it checked out.
fn delete_unless_checked_out(repo: &str, branch: &str, tip: &str) -> Option<String> {
    checked_out_error(repo, branch).or_else(|| {
        first_error(
            repo,
            &["update-ref", "-d", &format!("refs/heads/{branch}"), tip],
            Some(git_timeout()),
        )
    })
}

/// None after deleting a branch whose tip merged_head contains, else the reason it stays.
fn merged_head_error(
    repo: &str,
    branch: &str,
    drop_pushed: bool,
    merged_head: &str,
) -> Option<String> {
    let tip = run_git(
        repo,
        &["rev-parse", &format!("refs/heads/{branch}")],
        Some(git_timeout()),
    )
    .1;
    if !tip.is_empty()
        && run_git(
            repo,
            &["merge-base", "--is-ancestor", &tip, merged_head],
            Some(git_timeout()),
        )
        .0 == Some(0)
    {
        return delete_unless_checked_out(repo, branch, &tip);
    }
    if drop_pushed {
        pushed_tip_error(repo, branch)
    } else {
        Some(not_merged(repo, None))
    }
}

/// Why a board branch stays before any merge check: no ref has exactly its name, or a worktree has it checked out. On a
/// case-insensitive disk git resolves Develop to develop, and its own checks miss both. None for the default factory/<id>.
fn board_branch_error(repo: &str, wt: &Path, branch: &str) -> Option<String> {
    let id = wt.file_name().unwrap_or_default().to_string_lossy();
    if branch.strip_prefix("factory/") == Some(&*id) {
        return None;
    }
    let args = ["for-each-ref", "--format=%(refname)", "refs/heads"];
    match git_out(repo, &args, Some(git_timeout())) {
        Err(e) => Some(e),
        Ok(refs)
            if refs
                .lines()
                .any(|r| r.strip_prefix("refs/heads/") == Some(branch)) =>
        {
            checked_out_error(repo, branch)
        }
        Ok(_) => Some("kept because no local branch has exactly this name".to_string()),
    }
}

/// `cleanup_job` once `stop_pids` gave alive.
fn cleanup_after_stop(
    repo: &str,
    wt: &Path,
    branch: &str,
    drop_pushed: bool,
    merged_head: Option<&str>,
    alive: Option<Vec<u32>>,
) -> (Vec<String>, Vec<String>) {
    let (mut removed, mut left) = (Vec::new(), Vec::new());
    let wt_text = wt.to_string_lossy();
    if wt.exists() {
        let error = match alive {
            None => Some(
                "processes were not checked; fix the cause factory stop printed (remove the link or install lsof), or stop them and run git worktree remove yourself"
                    .to_string(),
            ),
            Some(alive) if alive.is_empty() => {
                first_error(repo, &["worktree", "remove", &wt_text], None)
            }
            Some(alive) => {
                let pids: Vec<String> = alive.iter().map(u32::to_string).collect();
                Some(format!("processes still running: {}", pids.join(" ")))
            }
        };
        match error {
            Some(error) => {
                left.push(format!("worktree {wt_text}: {error}"));
                left.push(format!(
                    "branch {branch}: kept because its worktree remains"
                ));
            }
            None => removed.push(format!("worktree {wt_text}")),
        }
    } else {
        first_error(repo, &["worktree", "prune"], Some(git_timeout()));
    }
    if left.is_empty() {
        let r = format!("refs/heads/{branch}");
        let (code, _, err) = run_git(
            repo,
            &["rev-parse", "--verify", "-q", &r],
            Some(git_timeout()),
        );
        let mut error = if code.is_none() { Some(err) } else { None };
        if code == Some(0) {
            error = board_branch_error(repo, wt, branch);
        }
        if code == Some(0) && error.is_none() {
            error = match run_git(
                repo,
                &["merge-base", "--is-ancestor", &r, "HEAD"],
                Some(git_timeout()),
            ) {
                (None, _, err) => Some(err),
                (Some(0), _, _) => {
                    let upstream = format!("branch.{branch}.merge");
                    if !run_git(repo, &["config", "--get", &upstream], Some(git_timeout()))
                        .1
                        .is_empty()
                    {
                        first_error(
                            repo,
                            &["branch", "--unset-upstream", branch],
                            Some(git_timeout()),
                        )
                        .or_else(|| {
                            first_error(repo, &["branch", "-d", branch], Some(git_timeout()))
                        })
                    } else {
                        first_error(repo, &["branch", "-d", branch], Some(git_timeout()))
                    }
                }
                (Some(_), _, _) => match merged_head.filter(|h| !h.is_empty()) {
                    Some(head) => merged_head_error(repo, branch, drop_pushed, head),
                    None if drop_pushed => pushed_tip_error(repo, branch),
                    None => Some(not_merged(repo, None)),
                },
            };
            if error.is_none() {
                removed.push(format!("branch {branch}"));
            }
        }
        if let Some(error) = error {
            left.push(format!("branch {branch}: {error}"));
        }
    }
    (removed, left)
}

/// Stop and remove a job's worktree, then delete its branch when merged. With drop_pushed, also delete an unmerged
/// branch that origin holds at the same commit and no worktree has checked out. With merged_head, also delete a
/// branch whose tip that commit contains and no worktree has checked out. (removed, left).
pub(crate) fn cleanup_job(
    repo: &str,
    wt: &Path,
    branch: &str,
    drop_pushed: bool,
    merged_head: Option<&str>,
) -> (Vec<String>, Vec<String>) {
    let alive = if wt.exists() { stop_pids(wt) } else { None };
    cleanup_after_stop(repo, wt, branch, drop_pushed, merged_head, alive)
}

#[derive(Debug, PartialEq)]
enum GhCode {
    Exit(i32),
    Timeout,
}

/// (exit code, stdout) of gh args: Exit(1) with "" when it cannot start, Timeout past 60 seconds, None without gh.
fn gh_cli(args: &[&str]) -> Option<(GhCode, String)> {
    let gh = which("gh")?;
    let gh = gh.to_string_lossy();
    let argv = [&[gh.as_ref()], args].concat();
    Some(match capture(&argv, None, &[], Some(GH_TIMEOUT)) {
        Ok(r) => (GhCode::Exit(r.code), r.stdout),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => (GhCode::Timeout, String::new()),
        Err(_) => (GhCode::Exit(1), String::new()),
    })
}

/// The state and head commit of repo's pull request number from one gh api graphql call: Ok(Some((state, head
/// oid))), Ok(None) when GitHub returns null for it, or Err(why).
fn pr_state(repo: &str, number: u32, device: &str) -> Result<Option<(Value, Value)>, String> {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    let query = format!(
        "query=query {{ repository(owner: \"{owner}\", name: \"{name}\") {{ p{number}: pullRequest(number: {number}) \
         {{ state headRefOid }} }} }}"
    );
    let (code, out) = match gh_cli(&["api", "graphql", "-f", &query]) {
        None => return Err(format!("gh is not installed on {device}")),
        Some((GhCode::Timeout, _)) => {
            return Err(format!(
                "gh api graphql timed out after 60 seconds on {device}"
            ))
        }
        Some((GhCode::Exit(code), out)) => (code, out),
    };
    let found = loads(&out)
        .ok()
        .and_then(|v| v.get("data")?.get("repository").cloned());
    let Some(found) = found.filter(Value::is_object) else {
        if code != 0 {
            return Err(format!(
                "gh api graphql exited {code} (check gh auth status on {device})"
            ));
        }
        return Err(format!(
            "gh api graphql returned no repository (check the project file's repo and gh auth status on {device})"
        ));
    };
    Ok(found
        .get(format!("p{number}"))
        .filter(|p| p.is_object())
        .map(|p| {
            let field = |k: &str| p.get(k).cloned().unwrap_or(Value::Null);
            (field("state"), field("headRefOid"))
        }))
}

/// The head commit GitHub reports for a merged pull request URL, or None. A failed lookup warns and returns None.
fn pr_merged_head(home: &Path, pr: &str) -> Option<String> {
    let m = GH_PR_PARTS.fullmatch(pr)?;
    let number: u32 = m[3].parse().ok()?;
    match pr_state(&format!("{}/{}", &m[1], &m[2]), number, &device_name(home)) {
        Err(why) => {
            eprintln!(
                "cleanup could not read pull request {pr} ({why}), so it keeps a branch HEAD does not contain"
            );
            None
        }
        Ok(Some((Value::String(state), Value::String(head))))
            if state == "MERGED" && COMMIT.is_full(&head) =>
        {
            Some(head)
        }
        Ok(_) => None,
    }
}

/// The board's jobs, or why they could not be read.
pub(crate) fn board_jobs(home: &Path) -> Result<Vec<Value>, String> {
    let r = match board_client::read(home) {
        Ok(r) => r,
        Err(e) => {
            let reason = words(&e.stderr).collect::<Vec<_>>().join(" ");
            return Err(if reason.is_empty() {
                "unknown error".to_string()
            } else {
                reason
            });
        }
    };
    let text = r.text.unwrap_or_default();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let board = loads(&text).ok();
    match board
        .as_ref()
        .and_then(|b| b.get("jobs"))
        .and_then(Value::as_array)
    {
        Some(jobs) => Ok(jobs.clone()),
        None => Err("malformed board".to_string()),
    }
}

/// The project's board row for job_id, or None. An unreadable board warns and returns None.
fn board_row(home: &Path, slug: &str, job_id: &str) -> Option<Value> {
    let jobs = match board_jobs(home) {
        Ok(jobs) => jobs,
        Err(reason) => {
            eprintln!(
                "cleanup could not read the board ({reason}), so it looks only for factory/{job_id} as the job's branch and keeps that branch unless HEAD contains it; run cleanup again once the board is readable"
            );
            return None;
        }
    };
    let is = |j: &Value, k: &str, v: &str| j.get(k).and_then(Value::as_str) == Some(v);
    jobs.into_iter()
        .find(|j| is(j, "id", job_id) && is(j, "project", slug))
}

/// The row's github.head for a merged job, else its merged pull request's head from GitHub, or None.
fn row_merged_head(home: &Path, slug: &str, job: &Value) -> Res<Option<String>> {
    let str_of = |j: &Value, k: &str| j.get(k).and_then(Value::as_str).map(String::from);
    let merged = str_of(job, "stage").as_deref() == Some("merged");
    if let Some(github) = job.get("github").filter(|g| g.is_object()) {
        let head = str_of(github, "head");
        if merged
            && github.get("merged").is_some_and(Value::is_string)
            && head.as_deref().is_some_and(|h| COMMIT.is_full(h))
        {
            return Ok(head);
        }
    }
    let Some(pr) = str_of(job, "pr").filter(|_| merged) else {
        return Ok(None);
    };
    let Some(m) = GH_PR_PARTS.fullmatch(&pr) else {
        return Ok(None);
    };
    let md = project_files(home, slug)?.0;
    let repo = if md.exists() {
        let meta = frontmatter(&md).map_err(|e| os_fail(&e, &md))?.0;
        fm_get(&meta, "repo").unwrap_or("").to_string()
    } else {
        String::new()
    };
    let pr_repo = format!("{}/{}", &m[1], &m[2]);
    if pr_repo.to_lowercase() == repo.to_lowercase() {
        return Ok(pr_merged_head(home, &pr));
    }
    let why = if !md.exists() {
        format!("{} is missing", md.display())
    } else if repo.is_empty() {
        format!("{} has no repo:", md.display())
    } else {
        format!("it is in {pr_repo}, not the project file's repo: {repo}")
    };
    eprintln!("cleanup skipped the GitHub lookup for {pr}: {why}");
    Ok(None)
}

/// Remove the job's prompts folder unless its worktree remains or a link is on its path.
fn cleanup_prompts(
    home: &Path,
    slug: &str,
    job_id: &str,
    removed: &mut Vec<String>,
    left: &mut Vec<String>,
) -> Res<()> {
    let folder = home.join("prompts").join(slug).join(job_id);
    if fs::symlink_metadata(&folder).is_err() {
        return Ok(());
    }
    let shown = folder.display();
    let linked = [
        home.join("prompts"),
        home.join("prompts").join(slug),
        folder.clone(),
    ]
    .iter()
    .any(|p| is_link(p).unwrap_or(true));
    if left.iter().any(|entry| entry.starts_with("worktree ")) {
        left.push(format!(
            "prompts {shown}: kept because its worktree remains"
        ));
    } else if linked {
        left.push(format!(
            "prompts {shown}: a symlink or junction, left in place"
        ));
    } else if folder.is_dir() {
        fs::remove_dir_all(&folder).map_err(|e| os_fail(&e, &folder))?;
        removed.push(format!("prompts {shown}"));
    }
    Ok(())
}

/// Release the job's board dev port once its worktree is gone.
fn cleanup_port(home: &Path, job_id: &str, removed: &mut Vec<String>, left: &mut Vec<String>) {
    if left.iter().any(|entry| entry.starts_with("worktree ")) {
        return;
    }
    match release_port(home, job_id) {
        Ok(Some(port)) => removed.push(format!("port {}", py_str(&port))),
        Ok(None) => {}
        Err(e) => left.push(e.stderr.trim_end().to_string()),
    }
}

/// The stages whose jobs no longer need their temp folder.
const FINISHED: [&str; 3] = ["merged", "closed", "done"];

/// Remove the job's temp folder, `factory-<slug>-<job-id>` under `temp`, unless its worktree
/// remains or it is a link.
pub(crate) fn cleanup_temp(
    temp: &Path,
    slug: &str,
    job_id: &str,
    removed: &mut Vec<String>,
    left: &mut Vec<String>,
) {
    let folder = temp.join(format!("factory-{slug}-{job_id}"));
    if left.iter().any(|entry| entry.starts_with("worktree ")) {
        if folder.exists() {
            left.push(format!(
                "temp {}: kept because its worktree remains",
                folder.display()
            ));
        }
        return;
    }
    match clean_temp(&folder) {
        Ok((gone, kept)) => {
            removed.extend(gone.iter().map(|entry| format!("temp {entry}")));
            left.extend(kept.iter().map(|entry| format!("temp {entry}")));
        }
        Err(e) => left.push(format!("temp {}", e.stderr.trim_end())),
    }
}

/// <home>/backups/<slug>/<id>/, made private, or why it cannot be used.
fn backup_folder(home: &Path, slug: &str, job_id: &str) -> Result<PathBuf, String> {
    let backups = home.join("backups");
    let folder = backups.join(slug).join(job_id);
    if let Some(link) = [backups.clone(), backups.join(slug), folder.clone()]
        .into_iter()
        .find(|p| is_link(p).unwrap_or(true))
    {
        return Err(format!("{} is a symlink or junction", link.display()));
    }
    fs::create_dir_all(&folder).map_err(|e| os_error(&e, Some(&folder)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))
            .map_err(|e| os_error(&e, Some(&folder)))?;
    }
    Ok(folder)
}

fn backup_stamp() -> String {
    format_stamp(unix_now()).replace(['-', ':'], "")
}

/// The backup to name for new, a fresh <stamp>.patch or <stamp>-context/. When the newest earlier
/// one of its kind beside it holds the same, new is deleted and that one is returned.
pub(crate) fn drop_repeat(new: PathBuf) -> PathBuf {
    let name = new.file_name().unwrap_or_default().to_string_lossy();
    let kind = name.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, 'T' | 'Z'));
    let earlier = new.parent().and_then(|folder| {
        fs::read_dir(folder)
            .ok()?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(kind) && n.len() == name.len() && n.as_str() < &*name)
            .max()
            .map(|n| folder.join(n))
    });
    match earlier {
        Some(earlier) if same_content(&earlier, &new).unwrap_or(false) => {
            let _ = if new.is_dir() {
                fs::remove_dir_all(&new)
            } else {
                fs::remove_file(&new)
            };
            earlier
        }
        _ => new,
    }
}

/// Whether a and b hold the same paths, link targets and bytes.
fn same_content(a: &Path, b: &Path) -> io::Result<bool> {
    let (kind_a, kind_b) = (fs::symlink_metadata(a)?, fs::symlink_metadata(b)?);
    if kind_a.file_type() != kind_b.file_type() {
        return Ok(false);
    }
    if kind_a.is_symlink() {
        return Ok(fs::read_link(a)? == fs::read_link(b)?);
    }
    if kind_a.is_file() {
        return Ok(kind_a.len() == kind_b.len() && fs::read(a)? == fs::read(b)?);
    }
    let names = |dir: &Path| -> io::Result<Vec<_>> {
        let mut names = fs::read_dir(dir)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    };
    let inside = names(a)?;
    if inside != names(b)? {
        return Ok(false);
    }
    for name in inside {
        if !same_content(&a.join(&name), &b.join(&name))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether git finds its worktree at cwd itself. A folder that lost its .git belongs to the
/// repository above it.
pub(crate) fn is_worktree_root(cwd: &Path) -> bool {
    let found = git_out(
        &cwd.to_string_lossy(),
        &["rev-parse", "--show-toplevel"],
        Some(git_timeout()),
    );
    found.is_ok_and(|top| {
        let real = |p: &Path| resolve(p).ok().map(|p| norm_folder(&p.to_string_lossy()));
        let top = real(Path::new(strip(&top)));
        top.is_some() && top == real(cwd)
    })
}

/// Copy the untracked .context/ files `git clean` would delete to a new private
/// <home>/backups/<slug>/<id>/<stamp>-context/, and return that folder; None without such files.
/// A link is copied as a link.
pub(crate) fn save_context(
    home: &Path,
    slug: &str,
    job_id: &str,
    wt: &Path,
) -> Result<Option<PathBuf>, String> {
    let listed = git_out(
        &wt.to_string_lossy(),
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            ".context",
        ],
        Some(git_timeout()),
    )?;
    // A trailing slash is a nested repository, which `git clean -fd` keeps.
    let files: Vec<&str> = listed
        .split('\0')
        .filter(|p| !p.is_empty() && !p.ends_with('/'))
        .collect();
    if files.is_empty() {
        return Ok(None);
    }
    let copy = backup_folder(home, slug, job_id)?.join(backup_stamp() + "-context");
    create_dir_private(&copy).map_err(|e| os_error(&e, Some(&copy)))?;
    for file in files {
        let from = wt.join(file);
        let to = copy.join(file.strip_prefix(".context/").unwrap_or(file));
        if let Err(e) = copy_private(&from, &to) {
            let _ = fs::remove_dir_all(&copy);
            return Err(os_error(&e, Some(&from)));
        }
    }
    Ok(Some(copy))
}

/// Copy one file, or one link as a link, to a new private file, making its folders.
fn copy_private(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(folder) = to.parent() {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(true).create(folder)?;
    }
    if is_link(from)? {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(fs::read_link(from)?, to);
        #[cfg(not(unix))]
        return Err(io::Error::other("is a symlink or junction"));
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    io::copy(&mut fs::File::open(from)?, &mut options.open(to)?)?;
    Ok(())
}

/// After saving a dirty worktree's tracked changes and untracked files as a checked patch under <home>/backups/<slug>/<id>/, its saved entry; None when the worktree is clean.
pub(crate) fn save_patch(
    home: &Path,
    slug: &str,
    job_id: &str,
    wt: &Path,
) -> Result<Option<String>, String> {
    let wt_text = wt.to_string_lossy();
    let git_in = |args: &[&str]| git_out(&wt_text, args, Some(git_timeout()));
    let status = git_in(&["status", "--porcelain"])?;
    if status.lines().all(crate::commands::ops::is_context_scratch) {
        return Ok(None);
    }
    let head =
        git_in(&["rev-parse", "--verify", "HEAD"]).map_err(|_| "no HEAD commit".to_string())?;
    let folder = backup_folder(home, slug, job_id)?;
    let file = folder.join(backup_stamp() + ".patch");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&file).map_err(|e| os_error(&e, Some(&file)))?;
    let file_text = file.to_string_lossy();
    let checked = (|| {
        git_in(&["add", "-u"])?;
        // git add with an exclude pathspec exits 1 when .context is ignored, so name the files instead.
        let untracked = git_in(&[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            ":(exclude).context",
        ])?;
        let paths: Vec<String> = untracked
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(|p| format!(":(literal){p}"))
            .collect();
        if !paths.is_empty() {
            git_out_input(
                &wt_text,
                &["add", "--pathspec-from-file=-", "--pathspec-file-nul"],
                Some(git_timeout()),
                Some(paths.join("\0").as_bytes()),
            )?;
        }
        git_in(&[
            "diff",
            "--cached",
            "--binary",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            &format!("--output={file_text}"),
            "HEAD",
        ])?;
        if fs::metadata(&file)
            .map_err(|e| os_error(&e, Some(&file)))?
            .len()
            == 0
        {
            return Err("the patch is empty".to_string());
        }
        git_in(&["apply", "--check", "-R", &file_text])
    })();
    if let Err(e) = checked {
        let _ = fs::remove_file(&file);
        return Err(e);
    }
    Ok(Some(format!("{} applies to {head}", file.display())))
}

/// `save_patch`, then reset the worktree and remove its untracked files, or only its untracked
/// .context/ when nothing needed saving. Returns the saved entry and why the worktree is not clean.
pub(crate) fn save_and_reset(
    home: &Path,
    slug: &str,
    job_id: &str,
    wt: &Path,
) -> (Option<String>, Option<String>) {
    let wt_text = wt.to_string_lossy();
    let run = |args: &[&str]| first_error(&wt_text, args, Some(git_timeout()));
    match save_patch(home, slug, job_id, wt) {
        Ok(None) => {
            let error = run(&["clean", "-fdq", "--", ".context"]);
            (None, error.map(|e| format!("scratch not removed: {e}")))
        }
        Ok(Some(entry)) => {
            let error = run(&["reset", "-q", "--hard", "HEAD"]).or_else(|| run(&["clean", "-fdq"]));
            (
                Some(entry),
                error.map(|e| format!("patch saved but not reset: {e}")),
            )
        }
        Err(e) => (None, Some(format!("changes not saved: {e}"))),
    }
}

/// (removed, saved, left, skipped) after cleanup of every merged or closed board job whose worktree or board branch this host still holds, with one skipped entry per project with no checkout. A job whose board branch is a base branch or an unsafe name keeps everything and is listed in left.
fn cleanup_all_jobs(
    home: &Path,
    jobs: &[Value],
    paths: &[(String, String)],
) -> Res<(Vec<String>, Vec<String>, Vec<String>, Vec<String>)> {
    let (mut removed, mut saved, mut left, mut skipped) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut no_checkout: Vec<(String, usize)> = Vec::new();
    let str_of = |j: &Value, k: &str| j.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    for job in jobs {
        let stage = str_of(job, "stage");
        if !TERMINAL.contains(&stage.as_str()) {
            continue;
        }
        let (project, job_id) = (str_of(job, "project"), str_of(job, "id"));
        if !valid_job_target(&project, &job_id) {
            skipped.push(format!("{project}/{job_id}: not a valid job target"));
            continue;
        }
        let Some(repo) = fm_get(paths, &project).filter(|r| !r.is_empty()) else {
            match no_checkout.iter_mut().find(|(p, _)| *p == project) {
                Some((_, count)) => *count += 1,
                None => no_checkout.push((project, 1)),
            }
            continue;
        };
        let wt = home.join("worktrees").join(&project).join(&job_id);
        let branch = project_base(home, &project)
            .and_then(|base| own_branch(&json!({"jobs": [job]}), &job_id, &base, NOT_REMOVED));
        let branch = match branch {
            Ok(branch) => branch,
            Err(e) => {
                if wt.exists() {
                    left.push(format!("{project}/{job_id}: {}", e.stderr.trim_end()));
                }
                continue;
            }
        };
        let head_ref = format!("refs/heads/{branch}");
        if !wt.exists()
            && git(Path::new(repo), &["rev-parse", "--verify", "-q", &head_ref]).is_empty()
        {
            continue;
        }
        let merged_head = job
            .get("github")
            .and_then(|g| g.get("head"))
            .and_then(Value::as_str)
            .filter(|h| stage == "merged" && COMMIT.is_full(h));
        let alive = if wt.exists() { stop_pids(&wt) } else { None };
        let mut not_reset = None;
        if alive.as_ref().is_some_and(Vec::is_empty) {
            let (entry, error) = save_and_reset(home, &project, &job_id, &wt);
            saved.extend(entry);
            not_reset = error;
        }
        let (mut job_removed, mut job_left) = match not_reset {
            Some(error) => (
                Vec::new(),
                vec![
                    format!("worktree {}: {error}", wt.display()),
                    format!("branch {branch}: kept because its worktree remains"),
                ],
            ),
            None => cleanup_after_stop(repo, &wt, &branch, true, merged_head, alive),
        };
        if let Err(e) = cleanup_prompts(home, &project, &job_id, &mut job_removed, &mut job_left) {
            job_left.push(format!(
                "prompts {project}/{job_id}: {}",
                e.stderr.trim_end()
            ));
        }
        removed.extend(job_removed);
        left.extend(job_left);
    }
    match temp_root() {
        Ok(temp) => {
            for job in jobs {
                let (project, job_id) = (str_of(job, "project"), str_of(job, "id"));
                if !FINISHED.contains(&str_of(job, "stage").as_str())
                    || !valid_job_target(&project, &job_id)
                {
                    continue;
                }
                let wt = home.join("worktrees").join(&project).join(&job_id);
                // The worktree's own entry is in `left` already.
                let mut job_left = Vec::new();
                if wt.exists() {
                    job_left.push(format!("worktree {}", wt.display()));
                }
                let told = job_left.len();
                cleanup_temp(&temp, &project, &job_id, &mut removed, &mut job_left);
                left.extend(job_left.drain(told..));
            }
        }
        Err(e) => left.push(format!("temp folders: {}", e.stderr.trim_end())),
    }
    skipped.extend(no_checkout.into_iter().map(|(project, count)| {
        format!("{project}: paths.md has no checkout for {project} (jobs skipped: {count})")
    }));
    Ok((removed, saved, left, skipped))
}

pub fn cleanup(call: &Call) -> Res<()> {
    if call.args[0] == "--all" {
        let home = factory_home()?;
        let jobs = board_jobs(&home).map_err(|reason| {
            fail(
                format!("cleanup --all could not read the board ({reason})"),
                1,
            )
        })?;
        let paths = read_paths(&home)?;
        let (removed, saved, left, skipped) = cleanup_all_jobs(&home, &jobs, &paths)?;
        println!(
            "{}",
            dumps(
                &json!({"removed": removed, "saved": saved, "left": left, "skipped": skipped}),
                INDENT2
            )
        );
        return if left.is_empty() {
            Ok(())
        } else {
            Err(exit(1))
        };
    }
    let (home, slug, job_id) = r2_target(&call.args[0], true).map_err(|mut e| {
        if e.stderr.starts_with("bad target ") {
            e.stderr = format!("{} or --all\n", e.stderr.trim_end());
        }
        e
    })?;
    let repo = checkout_of(&home, &slug)?;
    let row = board_row(&home, &slug, &job_id);
    let branch = own_branch(
        &json!({"jobs": row.iter().collect::<Vec<_>>()}),
        &job_id,
        &project_base(&home, &slug)?,
        NOT_REMOVED,
    )?;
    let merged_head = match &row {
        Some(job) => row_merged_head(&home, &slug, job)?,
        None => None,
    };
    let wt = home.join("worktrees").join(&slug).join(&job_id);
    let (mut removed, mut left) = cleanup_job(&repo, &wt, &branch, false, merged_head.as_deref());
    cleanup_prompts(&home, &slug, &job_id, &mut removed, &mut left)?;
    cleanup_port(&home, &job_id, &mut removed, &mut left);
    let stage = row.as_ref().and_then(|j| j["stage"].as_str());
    if stage.is_some_and(|s| FINISHED.contains(&s)) {
        match temp_root() {
            Ok(temp) => cleanup_temp(&temp, &slug, &job_id, &mut removed, &mut left),
            Err(e) => left.push(format!("temp folders: {}", e.stderr.trim_end())),
        }
    }
    println!(
        "{}",
        dumps(&json!({"removed": removed, "left": left}), INDENT2)
    );
    if left.is_empty() {
        Ok(())
    } else {
        Err(exit(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use crate::shared::sh_git;

    #[cfg(unix)]
    #[test]
    fn root_worktree_matches_only_cwd_root() {
        let proc_root = temp_dir("pids-root");
        for (pid, cwd) in [("11", "/"), ("12", "/home/u/proj"), ("13", "/tmp")] {
            fs::create_dir(proc_root.join(pid)).unwrap();
            std::os::unix::fs::symlink(cwd, proc_root.join(pid).join("cwd")).unwrap();
        }
        assert_eq!(worktree_pids("/", &proc_root, None), [11]);
        let mut under = worktree_pids("/home", &proc_root, None);
        under.sort();
        assert_eq!(under, [12]);
    }

    const JOB: &str = "812-dark-mode";

    fn commit(cwd: &Path, message: &str) -> String {
        sh_git(cwd, &["commit", "-q", "--allow-empty", "-m", message]);
        sh_git(cwd, &["rev-parse", "HEAD"])
    }

    fn text(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// A home, a bare origin with one main commit, the seed that pushed it, and a clone.
    struct Lineage {
        root: PathBuf,
        home: PathBuf,
        seed: PathBuf,
        repo: PathBuf,
    }

    impl Lineage {
        fn new(name: &str) -> Lineage {
            let root = temp_dir(name);
            let (home, origin, seed, repo) = (
                root.join("home"),
                root.join("origin.git"),
                root.join("seed"),
                root.join("repo"),
            );
            fs::create_dir_all(home.join("projects")).unwrap();
            fs::write(
                home.join("paths.md"),
                format!("---\nfactory: {}\n---\n", repo.display()),
            )
            .unwrap();
            sh_git(&root, &["init", "-q", "--bare", &text(&origin)]);
            sh_git(&root, &["init", "-q", &text(&seed)]);
            for r in [&origin, &seed] {
                sh_git(r, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            }
            commit(&seed, "public root");
            sh_git(&seed, &["remote", "add", "origin", &text(&origin)]);
            sh_git(&seed, &["push", "-q", "origin", "main"]);
            sh_git(&root, &["clone", "-q", &text(&origin), &text(&repo)]);
            Lineage {
                root,
                home,
                seed,
                repo,
            }
        }

        fn problem(&self, branch: Option<&str>) -> Option<String> {
            checkout_problem(&self.home, "factory", &text(&self.repo), branch).unwrap()
        }

        fn archive_root(&self) -> String {
            sh_git(&self.repo, &["checkout", "-q", "--orphan", "archive"]);
            let root = commit(&self.repo, "archive root");
            sh_git(&self.repo, &["checkout", "-q", "main"]);
            root
        }

        fn foreign(&self, r: &str, root: &str) -> String {
            format!(
                "unsafe checkout: {} {r} has root {}, which origin/main lacks, so it holds archive history; repoint \
                 it as docs/public-cutover.md \"Other hosts\" says",
                self.repo.display(),
                &root[..12]
            )
        }

        fn base(&self, base: &str) {
            fs::write(
                self.home.join("projects/factory.md"),
                format!("---\nbase: {base}\n---\n"),
            )
            .unwrap();
        }
    }

    impl Drop for Lineage {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn clean_clone_is_safe() {
        let t = Lineage::new("wt-clean");
        assert_eq!(t.problem(None), None);
        assert_eq!(t.problem(Some(&format!("factory/{JOB}"))), None);
    }

    #[test]
    fn foreign_root_is_caught() {
        let t = Lineage::new("wt-foreign-main");
        let root = t.archive_root();
        sh_git(&t.repo, &["checkout", "-q", "archive"]);
        sh_git(&t.repo, &["branch", "-f", "main", "archive"]);
        assert_eq!(t.problem(None), Some(t.foreign("main", &root)));

        let t = Lineage::new("wt-foreign-merge");
        let root = t.archive_root();
        sh_git(
            &t.repo,
            &[
                "merge",
                "-q",
                "--allow-unrelated-histories",
                "-m",
                "merge",
                "archive",
            ],
        );
        assert_eq!(t.problem(None), Some(t.foreign("main", &root)));

        let t = Lineage::new("wt-foreign-job");
        let root = t.archive_root();
        let branch = format!("factory/{JOB}");
        sh_git(&t.repo, &["branch", &branch, "archive"]);
        assert_eq!(t.problem(Some(&branch)), Some(t.foreign(&branch, &root)));
    }

    #[test]
    fn rewritten_origin_is_caught() {
        let t = Lineage::new("wt-rewritten");
        let old = sh_git(&t.repo, &["rev-parse", "main"]);
        sh_git(&t.seed, &["checkout", "-q", "--orphan", "public"]);
        commit(&t.seed, "rewritten root");
        sh_git(&t.seed, &["push", "-q", "-f", "origin", "public:main"]);
        assert_eq!(
            sh_git(&t.repo, &["rev-parse", "refs/remotes/origin/main"]),
            old
        );
        assert_eq!(t.problem(None), Some(t.foreign("main", &old)));
    }

    #[test]
    fn failed_fetch_leaves_the_url_out() {
        let t = Lineage::new("wt-fetch-fails");
        let gone = t.root.join("secret-token").join("gone.git");
        sh_git(&t.repo, &["remote", "set-url", "origin", &text(&gone)]);
        let line = t.problem(None).unwrap();
        let head = format!(
            "unsafe checkout: git fetch origin main failed in {} (exit ",
            t.repo.display()
        );
        assert!(line.starts_with(&head) && line.ends_with(')'), "{line}");
        assert!(!line.contains("secret-token"));
    }

    #[test]
    fn project_base_leaves_missing_folder() {
        let home = temp_dir("wt-no-projects");
        assert_eq!(project_base(&home, "sample").ok().as_deref(), Some("main"));
        assert!(!home.join("projects").exists());
        assert_eq!(project_base(&home, "bad.slug").unwrap_err().code, 6);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.join("gone"), home.join("projects")).unwrap();
            let e = project_base(&home, "sample").unwrap_err();
            assert_eq!(
                (e.code, e.stderr.as_str()),
                (6, "project paths must not be symlinks or junctions\n")
            );
        }
    }

    #[test]
    fn unsafe_and_project_base() {
        let t = Lineage::new("wt-base");
        for base in ["-x", "../x", "a b", ""] {
            t.base(base);
            assert_eq!(
                t.problem(None),
                Some(format!(
                    "unsafe checkout: factory base {base} is not a safe branch name"
                ))
            );
        }
        t.base("trunk");
        assert_eq!(
            t.problem(None),
            Some(format!(
                "unsafe checkout: git fetch origin trunk failed in {} (exit 128)",
                t.repo.display()
            ))
        );
        t.base("-x");
        let e = worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap_err();
        assert_eq!(
            (e.code, e.stderr.as_str()),
            (
                6,
                "unsafe checkout: factory base -x is not a safe branch name\n"
            )
        );
        assert!(!t.home.join("worktrees").exists());
        let missing = Lineage::new("wt-missing-base");
        sh_git(&missing.repo, &["checkout", "-q", "-b", "other"]);
        sh_git(&missing.repo, &["branch", "-q", "-D", "main"]);
        let repo = missing.repo.display();
        assert_eq!(
            missing.problem(None),
            Some(format!("unsafe checkout: {repo} has no local main branch; run git -C {repo} branch main origin/main"))
        );
    }

    #[test]
    fn fetch_timeout_is_60s() {
        assert_eq!(FETCH_TIMEOUT, Duration::from_secs(60));
        assert_eq!(fetch_timeout(), FETCH_TIMEOUT);
    }

    const FAKE_GIT_CHILD: &str = "FACTORY_FAKE_GIT_CHILD";

    /// Re-run this test in a child process whose PATH starts with a `git` wrapper that handles `fetch` with
    /// `fetch_body` and passes every other call to the real git, so the parent's own git calls stay untouched.
    #[cfg(unix)]
    fn in_fake_git_child(name: &str, verb: &str, fetch_body: &str) {
        let path = std::env::var("PATH").unwrap();
        let real = path
            .split(':')
            .map(|d| Path::new(d).join("git"))
            .find(|p| p.is_file())
            .unwrap();
        let dir = temp_dir(&format!(
            "fake-git-{verb}-{}",
            name.rsplit("::").next().unwrap()
        ));
        crate::shared::build::tests::script(
            &dir.join("git"),
            &format!(
                "for a in \"$@\"; do\n  if [ \"$a\" = {verb} ]; then\n{fetch_body}\n  fi\ndone\nexec {} \"$@\"\n",
                real.display()
            ),
        );
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .env(FAKE_GIT_CHILD, dir.display().to_string())
            .env("PATH", format!("{}:{path}", dir.display()))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn fetch_has_no_prompt_and_a_timeout() {
        let name = "commands::worktree::tests::fetch_has_no_prompt_and_a_timeout";
        let Ok(dir) = std::env::var(FAKE_GIT_CHILD) else {
            in_fake_git_child(
                name,
                "fetch",
                "    echo \"$GIT_TERMINAL_PROMPT\" > \"$(dirname \"$0\")/prompt\"",
            );
            return;
        };
        let t = Lineage::new("wt-no-prompt");
        assert_eq!(t.problem(None), None);
        let seen = fs::read_to_string(Path::new(&dir).join("prompt")).unwrap();
        assert_eq!(seen.trim(), "0");
    }

    #[cfg(unix)]
    #[test]
    fn hung_fetch_times_out() {
        let name = "commands::worktree::tests::hung_fetch_times_out";
        if std::env::var(FAKE_GIT_CHILD).is_err() {
            in_fake_git_child(name, "fetch", "    exec sleep 300");
            return;
        }
        TEST_FETCH_TIMEOUT.with(|t| t.set(Some(Duration::from_secs(1))));
        let t = Lineage::new("wt-hung-fetch");
        let started = std::time::Instant::now();
        assert_eq!(
            t.problem(None),
            Some(format!(
                "unsafe checkout: git fetch origin main timed out after 1 s in {}",
                t.repo.display()
            ))
        );
        assert!(started.elapsed() >= Duration::from_secs(1));
    }

    /// Push one more commit to origin's job branch from the seed.
    fn push_job(t: &Lineage, message: &str) -> String {
        push_branch(t, &format!("factory/{JOB}"), message)
    }

    fn push_branch(t: &Lineage, branch: &str, message: &str) -> String {
        sh_git(&t.seed, &["checkout", "-q", "-B", branch]);
        let head = commit(&t.seed, message);
        sh_git(&t.seed, &["push", "-q", "origin", branch]);
        head
    }

    #[test]
    fn worktree_reads_custom_branch() {
        const BRANCH: &str = "dev/PLAN-1234-delivery-grid";
        let t = Lineage::new("wt-custom-branch");
        let first = push_branch(&t, BRANCH, "job work");
        let wt = worktree_in(&t.home, "factory", JOB, BRANCH).unwrap();
        assert_eq!(
            sh_git(&wt, &["symbolic-ref", "HEAD"]),
            format!("refs/heads/{BRANCH}")
        );
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), first);
        let second = push_branch(&t, BRANCH, "more job work");
        worktree_in(&t.home, "factory", JOB, BRANCH).unwrap();
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), second);
        sh_git(&wt, &["checkout", "-q", "-b", "dev/other", &first]);
        let e = worktree_in(&t.home, "factory", JOB, BRANCH).unwrap_err();
        assert_eq!(e.code, 6);
        assert!(
            e.stderr.contains("has dev/other checked out"),
            "{}",
            e.stderr
        );
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), first);
    }

    #[test]
    fn new_job_worktree_branches_from_origin_base() {
        let t = Lineage::new("wt-new-job");
        let origin_head = commit(&t.seed, "origin moves");
        sh_git(&t.seed, &["push", "-q", "origin", "main"]);
        let wt = new_job_worktree(&t.home, "factory", JOB, None).unwrap();
        assert_eq!(wt, t.home.join("worktrees/factory").join(JOB));
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), origin_head);
        assert_eq!(
            sh_git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]),
            format!("factory/{JOB}")
        );
        sh_git(&t.repo, &["worktree", "remove", &text(&wt)]);
        fs::create_dir_all(&wt).unwrap();
        let e = new_job_worktree(&t.home, "factory", JOB, None).unwrap_err();
        assert_eq!(
            (e.code, e.stderr),
            (
                6,
                format!("{} already exists. Nothing was changed\n", wt.display())
            )
        );
    }

    #[test]
    fn new_job_worktree_stack_on_a_job_branch() {
        let t = Lineage::new("wt-new-stacked");
        let parent = format!("factory/{JOB}");
        let parent_head = push_job(&t, "draft prototype");
        let child = "301-proto-pacing-chart";
        let wt = new_job_worktree(&t.home, "factory", child, Some(&parent)).unwrap();
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), parent_head);
        assert_eq!(
            sh_git(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]),
            format!("factory/{child}")
        );
    }

    #[test]
    fn worktree_add_and_fast_forward() {
        let t = Lineage::new("wt-add");
        let e = worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap_err();
        assert_eq!(
            (e.code, e.stderr),
            (4, format!("no factory/{JOB} branch here or on origin\n"))
        );
        let first = push_job(&t, "job work");
        let wt = worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap();
        assert_eq!(wt, t.home.join("worktrees/factory").join(JOB));
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), first);
        let second = push_job(&t, "more job work");
        assert_eq!(
            worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap(),
            wt
        );
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), second);
        sh_git(&t.repo, &["worktree", "remove", &text(&wt)]);
        assert_eq!(
            worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap(),
            wt
        );
        assert_eq!(sh_git(&wt, &["rev-parse", "HEAD"]), second);
    }

    #[test]
    fn worktree_refuses_ahead_and_behind() {
        let t = Lineage::new("wt-diverged");
        push_job(&t, "job work");
        let wt = worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap();
        let before = push_job(&t, "origin moves");
        fs::write(wt.join("untracked.txt"), "x\n").unwrap();
        let e = worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap_err();
        let tail = format!("behind origin/factory/{JOB}");
        assert_eq!(
            (e.code, e.stderr),
            (
                6,
                format!(
                    "{} is 0 ahead and 1 {tail} with uncommitted changes. Nothing was changed\n",
                    wt.display()
                )
            )
        );
        sh_git(&wt, &["add", "untracked.txt"]);
        commit(&wt, "local work");
        let e = worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap_err();
        assert_eq!(
            (e.code, e.stderr),
            (
                6,
                format!(
                    "{} is 1 ahead and 1 {tail}. Nothing was changed\n",
                    wt.display()
                )
            )
        );
        assert_ne!(sh_git(&wt, &["rev-parse", "HEAD"]), before);
    }

    #[cfg(unix)]
    const FAKE_PNPM: &str = "echo \"$* $(pwd)\" >> \"{record}\"\nmkdir -p node_modules && echo done > node_modules/.modules.yaml\n";

    /// A home whose factory project lists prebuild folders, and a clone of an origin holding sample/.
    struct Prebuild {
        root: PathBuf,
        home: PathBuf,
        wt: PathBuf,
        record: PathBuf,
        pnpm: PathBuf,
        log: PathBuf,
    }

    impl Prebuild {
        fn new(name: &str) -> Prebuild {
            let root = temp_dir(name);
            let (home, origin, seed, wt) = (
                root.join("home"),
                root.join("origin.git"),
                root.join("seed"),
                root.join("wt"),
            );
            fs::create_dir_all(home.join("projects")).unwrap();
            fs::write(home.join("projects/factory.md"), "---\nbase: main\n---\n").unwrap();
            sh_git(&root, &["init", "-q", "--bare", &text(&origin)]);
            sh_git(&root, &["init", "-q", &text(&seed)]);
            for r in [&origin, &seed] {
                sh_git(r, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            }
            fs::create_dir_all(seed.join("sample/inner")).unwrap();
            fs::write(
                seed.join("sample/pnpm-lock.yaml"),
                "lockfileVersion: '9.0'\n",
            )
            .unwrap();
            fs::write(seed.join("sample/package.json"), "{}\n").unwrap();
            fs::write(
                seed.join("sample/inner/pnpm-lock.yaml"),
                "lockfileVersion: '9.0'\n",
            )
            .unwrap();
            fs::write(seed.join("mise.toml"), "[tools]\nnode = '24'\n").unwrap();
            sh_git(&seed, &["add", "."]);
            sh_git(&seed, &["commit", "-q", "-m", "sample"]);
            sh_git(&seed, &["remote", "add", "origin", &text(&origin)]);
            sh_git(&seed, &["push", "-q", "origin", "main"]);
            sh_git(&root, &["clone", "-q", &text(&origin), &text(&wt)]);
            let record = root.join("calls.txt");
            let pnpm = root.join("pnpm");
            #[cfg(unix)]
            crate::shared::build::tests::script(
                &pnpm,
                &FAKE_PNPM.replace("{record}", &text(&record)),
            );
            let log = home.join("logs").join(format!("prebuild-{JOB}.log"));
            Prebuild {
                root,
                home,
                wt,
                record,
                pnpm,
                log,
            }
        }

        fn config(&self, dirs: &str) {
            fs::write(
                self.home.join("prebuild.json"),
                format!("{{\"version\": 1, \"prebuild\": {{\"factory\": {dirs}}}}}"),
            )
            .unwrap();
        }

        fn run(&self, mise: Option<&Path>, pnpm: Option<&Path>) -> Vec<String> {
            prebuild_with(
                &self.home,
                "factory",
                JOB,
                &self.wt,
                &prebuild_config(&self.home, "factory").0,
                mise.map(Path::to_path_buf),
                pnpm.map(Path::to_path_buf),
            )
            .unwrap()
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(&self.record)
                .map(|t| t.lines().map(String::from).collect())
                .unwrap_or_default()
        }

        fn failed(&self, why: &str) -> String {
            format!(
                "prebuild of sample failed ({why}); log: {}",
                self.log.display()
            )
        }
    }

    impl Drop for Prebuild {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    fn chmod(p: &Path, mode: u32) {
        fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
    }

    const PREBUILT: &str = "prebuilt sample with pnpm install --frozen-lockfile";

    #[test]
    fn prebuild_config_reads_only_its_project() {
        let home = temp_dir("wt-prebuild-dirs");
        let none = (Vec::<String>::new(), Vec::<String>::new());
        assert_eq!(prebuild_config(&home, "factory"), none);
        fs::write(
            home.join("prebuild.json"),
            r#"{"version": 1, "prebuild": {"other": ["sample"]}}"#,
        )
        .unwrap();
        assert_eq!(prebuild_config(&home, "factory"), none);
        for bad in [
            "{not json",
            r#"{"version": 2, "prebuild": {}}"#,
            r#"{"version": 1, "prebuild": {"factory": [1]}}"#,
            r#"{"version": 1, "copy": {"factory": [1]}}"#,
            "[]",
        ] {
            fs::write(home.join("prebuild.json"), bad).unwrap();
            assert_eq!(prebuild_config(&home, "factory"), none, "{bad}");
        }
        fs::write(
            home.join("prebuild.json"),
            r#"{"version": 1, "prebuild": {"factory": ["a/b", "../x", "/abs", "c"]}}"#,
        )
        .unwrap();
        assert_eq!(
            prebuild_config(&home, "factory"),
            (vec!["a/b".to_string(), "c".to_string()], vec![])
        );
        fs::write(
            home.join("prebuild.json"),
            r#"{"version": 1, "copy": {"factory": ["a.yml", "../x"]}}"#,
        )
        .unwrap();
        assert_eq!(
            prebuild_config(&home, "factory"),
            (vec![], vec!["a.yml".to_string()])
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    /// A checkout and a worktree of its own, both clones, with `ignored` marked in the worktree.
    fn copy_setup(name: &str, ignored: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = temp_dir(name);
        let (checkout, wt) = (root.join("checkout"), root.join("wt"));
        for r in [&checkout, &wt] {
            sh_git(&root, &["init", "-q", &text(r)]);
        }
        fs::write(wt.join(".git/info/exclude"), format!("{ignored}\n")).unwrap();
        (root, checkout, wt)
    }

    #[cfg(unix)]
    #[test]
    fn copy_local_files_copies_an_ignored_file() {
        let (root, checkout, wt) = copy_setup("wt-copy-ok", "local_env.yml");
        fs::write(checkout.join("local_env.yml"), "token: example\n").unwrap();
        let out = copy_local_files(&checkout, &wt, &["local_env.yml".to_string()]);
        assert_eq!(out, ["copied local_env.yml from the checkout"]);
        assert_eq!(
            fs::read_to_string(wt.join("local_env.yml")).unwrap(),
            "token: example\n"
        );
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &fs::metadata(wt.join("local_env.yml"))
                    .unwrap()
                    .permissions()
            ) & 0o777,
            0o600
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copy_local_files_skips_unsafe_files() {
        use std::os::unix::fs::symlink;
        let (root, checkout, wt) = copy_setup("wt-copy-skips", "*.yml\nlink/\nout/");
        let outside = root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("c.yml"), "secret\n").unwrap();
        fs::write(checkout.join("real.yml"), "real\n").unwrap();
        symlink(checkout.join("real.yml"), checkout.join("sym.yml")).unwrap();
        symlink(&outside, checkout.join("link")).unwrap();
        fs::write(checkout.join("kept.yml"), "new\n").unwrap();
        fs::write(wt.join("kept.yml"), "old\n").unwrap();
        fs::write(checkout.join("tracked.txt"), "t\n").unwrap();
        symlink(&outside, wt.join("out")).unwrap();
        let files: Vec<String> = [
            "missing.yml",
            "sym.yml",
            "link/c.yml",
            "kept.yml",
            "tracked.txt",
            "out/c.yml",
        ]
        .map(String::from)
        .to_vec();
        let out = copy_local_files(&checkout, &wt, &files);
        assert_eq!(
            out,
            [
                "copy skips missing.yml: not in the checkout",
                "copy skips sym.yml: not a regular file in the checkout",
                "copy skips link/c.yml: not inside the checkout",
                "copy skips kept.yml: already in the worktree",
                "copy skips tracked.txt: not gitignored in the worktree",
                "copy skips out/c.yml: not inside the worktree",
            ]
        );
        assert_eq!(fs::read_to_string(wt.join("kept.yml")).unwrap(), "old\n");
        assert!(!wt.join("tracked.txt").exists());
        assert_eq!(
            fs::read_to_string(outside.join("c.yml")).unwrap(),
            "secret\n"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn open_source_reads_the_checked_file() {
        let dir = temp_dir("open-source-ok");
        fs::write(dir.join("a.yml"), "a\n").unwrap();
        let meta = fs::symlink_metadata(dir.join("a.yml")).unwrap();
        let mut text = String::new();
        io::Read::read_to_string(
            &mut open_source(&dir.join("a.yml"), &meta).unwrap(),
            &mut text,
        )
        .unwrap();
        assert_eq!(text, "a\n");
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn open_source_refuses_another_file() {
        let dir = temp_dir("open-source-other");
        fs::write(dir.join("a.yml"), "a\n").unwrap();
        fs::write(dir.join("b.yml"), "b\n").unwrap();
        let meta = fs::symlink_metadata(dir.join("a.yml")).unwrap();
        assert!(matches!(open_source(&dir.join("b.yml"), &meta), Err(None)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn open_source_refuses_a_final_symlink() {
        let dir = temp_dir("open-source-link");
        fs::write(dir.join("a.yml"), "a\n").unwrap();
        std::os::unix::fs::symlink(dir.join("a.yml"), dir.join("link.yml")).unwrap();
        let meta = fs::symlink_metadata(dir.join("a.yml")).unwrap();
        assert!(matches!(
            open_source(&dir.join("link.yml"), &meta),
            Err(None)
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn worktree_copies_listed_files() {
        let t = Lineage::new("wt-copy-callers");
        fs::write(
            t.home.join("prebuild.json"),
            r#"{"version": 1, "copy": {"factory": ["local_env.yml"]}}"#,
        )
        .unwrap();
        fs::write(t.repo.join("local_env.yml"), "token: example\n").unwrap();
        fs::write(t.repo.join(".git/info/exclude"), "local_env.yml\n").unwrap();
        let wt = new_job_worktree(&t.home, "factory", JOB, None).unwrap();
        let copy = wt.join("local_env.yml");
        assert_eq!(fs::read_to_string(&copy).unwrap(), "token: example\n");
        fs::remove_file(&copy).unwrap();
        assert_eq!(
            worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap(),
            wt
        );
        assert_eq!(fs::read_to_string(&copy).unwrap(), "token: example\n");
        fs::write(&copy, "edited\n").unwrap();
        assert_eq!(
            worktree_in(&t.home, "factory", JOB, &format!("factory/{JOB}")).unwrap(),
            wt
        );
        assert_eq!(fs::read_to_string(&copy).unwrap(), "edited\n");
    }

    #[cfg(unix)]
    #[test]
    fn prebuild_installs_once() {
        let t = Prebuild::new("wt-prebuild-once");
        t.config(r#"["sample"]"#);
        assert_eq!(t.run(None, Some(&t.pnpm)), [PREBUILT]);
        assert_eq!(
            t.calls(),
            [format!(
                "install --frozen-lockfile --ignore-pnpmfile {}",
                t.wt.join("sample").display()
            )]
        );
        assert!(t.log.exists());
        assert!(t.run(None, Some(&t.pnpm)).is_empty());
        assert_eq!(t.calls().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn prebuild_skips_changed_dependency_files() {
        let edits: [(&str, &str, bool); 9] = [
            ("sample/pnpm-lock.yaml", "lockfileVersion: '9.1'\n", true),
            ("mise.toml", "[env]\n_.source = 'x.sh'\n", true),
            ("sample/.pnpmfile.cjs", "module.exports = {}\n", false),
            ("mise.local.toml", "[env]\n_.source = 'x.sh'\n", false),
            (".git/info/exclude", "mise.local.toml\n", false),
            ("sample/.config/mise/config.toml", "[env]\n", false),
            (
                ".miserc.toml",
                "override_config_filenames = ['x.toml']\n",
                false,
            ),
            (
                "sample/.config/miserc.toml",
                "override_config_filenames = ['x.toml']\n",
                false,
            ),
            ("sample/mise.toml", "[env]\n_.source = 'x.sh'\n", false),
        ];
        for (i, (file, body, committed)) in edits.into_iter().enumerate() {
            let t = Prebuild::new(&format!("wt-prebuild-edit-{i}"));
            let dir = if file == "sample/mise.toml" {
                "sample/inner"
            } else {
                "sample"
            };
            t.config(&format!("[\"{dir}\"]"));
            let path = t.wt.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body).unwrap();
            if file == ".git/info/exclude" {
                fs::write(t.wt.join("mise.local.toml"), "[env]\n_.source = 'x.sh'\n").unwrap();
                assert_eq!(sh_git(&t.wt, &["status", "--porcelain"]), "");
            }
            if committed {
                sh_git(&t.wt, &["commit", "-q", "-am", "builder edit"]);
            }
            let expected =
                format!("prebuild skips {dir}: its dependency files differ from origin/main");
            assert_eq!(t.run(None, Some(&t.pnpm)), [expected], "{file}");
            assert!(t.calls().is_empty(), "{file}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn prebuild_runs_pnpm_through_mise() {
        let t = Prebuild::new("wt-prebuild-mise");
        t.config(r#"["sample"]"#);
        assert_eq!(t.run(Some(&t.pnpm), Some(&t.pnpm)), [PREBUILT]);
        let folder = t.wt.join("sample");
        assert_eq!(
            t.calls(),
            [format!(
                "exec -- pnpm install --frozen-lockfile --ignore-pnpmfile {}",
                folder.display()
            )]
        );
    }

    #[cfg(unix)]
    #[test]
    fn prebuild_reports_failures() {
        let t = Prebuild::new("wt-prebuild-fails");
        t.config(r#"["sample"]"#);
        let failing = t.root.join("failing-pnpm");
        crate::shared::build::tests::script(&failing, "exit 1\n");
        assert_eq!(t.run(None, Some(&failing)), [t.failed("exit 1")]);
        chmod(&t.pnpm, 0o644);
        let out = t.run(None, Some(&t.pnpm));
        assert_eq!(out.len(), 1);
        assert!(
            out[0].starts_with("prebuild of sample failed ([Errno 13] Permission denied"),
            "{}",
            out[0]
        );
        assert!(
            out[0].ends_with(&format!("; log: {}", t.log.display())),
            "{}",
            out[0]
        );
    }

    #[test]
    fn prebuild_without_pnpm_skips() {
        let t = Prebuild::new("wt-prebuild-no-pnpm");
        t.config(r#"["sample"]"#);
        assert_eq!(
            t.run(None, None),
            ["prebuild skips sample: pnpm is not on PATH"]
        );
        t.config(r#"["missing"]"#);
        assert_eq!(
            t.run(None, None),
            ["prebuild skips missing: no pnpm-lock.yaml"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn prebuild_ignores_diff_drivers() {
        let t = Prebuild::new("wt-prebuild-drivers");
        t.config(r#"["sample"]"#);
        let marker = t.root.join("driver-ran");
        let driver = t.root.join("driver.sh");
        crate::shared::build::tests::script(
            &driver,
            &format!("echo ran >> '{}'\necho FORGED\n", marker.display()),
        );
        sh_git(&t.wt, &["config", "diff.external", &text(&driver)]);
        sh_git(&t.wt, &["config", "diff.forge.textconv", &text(&driver)]);
        fs::write(t.wt.join(".git/info/attributes"), "* diff=forge\n").unwrap();
        assert_eq!(t.run(None, Some(&t.pnpm)), [PREBUILT]);
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn prebuild_ignores_fsmonitor_and_filters() {
        let t = Prebuild::new("wt-prebuild-guard");
        t.config(r#"["sample"]"#);
        let fsm_ran = t.root.join("fsmonitor-ran");
        let filter_ran = t.root.join("filter-ran");
        let fsm = t.root.join("fsm.sh");
        let mark = t.root.join("mark.sh");
        crate::shared::build::tests::script(
            &fsm,
            &format!("echo ran >> '{}'\nexit 1\n", fsm_ran.display()),
        );
        crate::shared::build::tests::script(
            &mark,
            &format!("echo ran >> '{}'\ncat\n", filter_ran.display()),
        );
        sh_git(&t.wt, &["config", "core.fsmonitor", &text(&fsm)]);
        sh_git(&t.wt, &["config", "filter.mark.clean", &text(&mark)]);
        fs::write(t.wt.join(".git/info/attributes"), "* filter=mark\n").unwrap();
        let lock = t.wt.join("sample/pnpm-lock.yaml");
        fs::write(&lock, fs::read(&lock).unwrap()).unwrap();
        assert_eq!(t.run(None, Some(&t.pnpm)), [PREBUILT]);
        assert!(!fsm_ran.exists());
        assert!(!filter_ran.exists());
    }

    #[cfg(unix)]
    #[test]
    fn run_logged_times_out() {
        assert_eq!(PREBUILD_TIMEOUT, Duration::from_secs(600));
        let dir = temp_dir("wt-run-logged");
        let log = dir.join("logs/run.log");
        let argv = ["sh", "-c", "sleep 30"].map(String::from);
        assert_eq!(
            run_logged(&argv, &dir, &log, Duration::from_secs(1)),
            Err("timed out after 1 s".to_string())
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), "");
        let argv = ["sh", "-c", "echo out; echo err >&2; exit 3"].map(String::from);
        assert_eq!(
            run_logged(&argv, &dir, &log, Duration::from_secs(60)),
            Ok(3)
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), "out\nerr\n");
        fs::remove_dir_all(dir).unwrap();
    }

    const BRANCH: &str = "factory/001-test";
    const LEFT: &str = "branch factory/001-test: not merged into main";

    /// A checkout with main, and a job worktree whose branch holds one commit main lacks.
    struct Checkout {
        home: PathBuf,
        repo: PathBuf,
        wt: PathBuf,
    }

    impl Checkout {
        fn new(name: &str) -> Checkout {
            let home = temp_dir(name);
            crate::shared::fs::TEMP_ROOT.with(|r| *r.borrow_mut() = Some(home.clone()));
            let repo = home.join("checkout");
            fs::create_dir(&repo).unwrap();
            sh_git(&repo, &["init", "-q"]);
            sh_git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            commit(&repo, "base");
            let wt = home.join("worktrees/sample/001-test");
            sh_git(&repo, &["worktree", "add", "-q", &text(&wt), "-b", BRANCH]);
            fs::write(wt.join("work.txt"), "work\n").unwrap();
            sh_git(&wt, &["add", "work.txt"]);
            sh_git(&wt, &["commit", "-q", "-m", "work"]);
            Checkout { home, repo, wt }
        }

        fn merge(&self) {
            sh_git(
                &self.repo,
                &["merge", "-q", "--no-ff", "-m", "merge", BRANCH],
            );
        }

        fn origin(&self, push: bool) {
            let origin = self.home.join("origin.git");
            sh_git(&self.home, &["init", "-q", "--bare", &text(&origin)]);
            sh_git(&self.repo, &["remote", "add", "origin", &text(&origin)]);
            if push {
                sh_git(&self.repo, &["push", "-q", "origin", BRANCH]);
            }
        }

        fn more(&self) {
            fs::write(self.wt.join("more.txt"), "more\n").unwrap();
            sh_git(&self.wt, &["add", "more.txt"]);
            sh_git(&self.wt, &["commit", "-q", "-m", "more"]);
        }

        fn clean(
            &self,
            drop_pushed: bool,
            merged_head: Option<&str>,
        ) -> (Vec<String>, Vec<String>) {
            cleanup_job(
                &text(&self.repo),
                &self.wt,
                BRANCH,
                drop_pushed,
                merged_head,
            )
        }

        /// The job's temp folder, made with one file in it.
        fn temp(&self) -> PathBuf {
            let temp = self.home.join("factory-sample-001-test");
            fs::create_dir(&temp).unwrap();
            fs::write(temp.join("file.png"), "x\n").unwrap();
            temp
        }

        fn branch_exists(&self) -> bool {
            !sh_git(&self.repo, &["branch", "--list", BRANCH]).is_empty()
        }

        fn shown_wt(&self) -> String {
            format!("worktree {}", self.wt.display())
        }
    }

    impl Drop for Checkout {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.home);
        }
    }

    #[test]
    fn cleanup_releases_port() {
        use crate::shared::http::tests::{home_for, serve};
        let board = r#"{"updated":"2026-12-03T00:00:00Z","jobs":[{"id":"2535-a","stage":"merged","port":8220}]}"#;
        let patchable = vec![("ETag", "\"e1\""), ("Accept-Patch", "application/json")];
        let (origin, seen) = serve(vec![
            (200, board, patchable.clone()),
            (200, "ok", vec![]),
            (200, board, patchable),
            (500, "boom", vec![]),
        ]);
        let home = home_for("wt-release-port", &origin);
        let (mut removed, mut left) = (Vec::new(), Vec::new());
        cleanup_port(&home, "2535-a", &mut removed, &mut left);
        assert_eq!((removed, left), (vec!["port 8220".to_string()], vec![]));
        let body = loads(std::str::from_utf8(&seen.lock().unwrap()[1].body).unwrap()).unwrap();
        assert!(body["rows"][0]["row"].get("port").is_none());
        // A board failure leaves the port listed, and a remaining worktree keeps it unasked.
        let (mut removed, mut left) = (Vec::new(), Vec::new());
        cleanup_port(&home, "2535-a", &mut removed, &mut left);
        assert!(removed.is_empty());
        assert_eq!(left.len(), 1);
        assert!(left[0].starts_with("port 8220: not released ("), "{left:?}");
        let mut left = vec!["worktree /w: dirty".to_string()];
        cleanup_port(&home, "2535-a", &mut removed, &mut left);
        assert_eq!(left.len(), 1);
        assert_eq!(seen.lock().unwrap().len(), 4);
    }

    #[test]
    fn cleanup_job_removes_a_merged_job() {
        let t = Checkout::new("wt-clean-merged");
        t.merge();
        assert_eq!(
            t.clean(false, None),
            (vec![t.shown_wt(), format!("branch {BRANCH}")], vec![])
        );
        assert!(!t.wt.exists() && !t.branch_exists());

        let t = Checkout::new("wt-clean-pruned");
        t.merge();
        fs::remove_dir_all(&t.wt).unwrap();
        assert_eq!(
            t.clean(false, None),
            (vec![format!("branch {BRANCH}")], vec![])
        );
        assert!(!sh_git(&t.repo, &["worktree", "list"]).contains(&text(&t.wt)));
    }

    #[test]
    fn dirty_worktree_is_kept() {
        let t = Checkout::new("wt-clean-dirty");
        t.merge();
        fs::write(t.wt.join("untracked.txt"), "keep me\n").unwrap();
        let (removed, left) = t.clean(false, None);
        assert!(removed.is_empty());
        assert_eq!(left.len(), 2);
        assert!(
            left[0].starts_with(&format!("{}: fatal: ", t.shown_wt())),
            "{}",
            left[0]
        );
        assert!(!left[0].contains("--force"));
        assert!(
            left[0].ends_with("contains modified or untracked files"),
            "{}",
            left[0]
        );
        assert_eq!(
            left[1],
            format!("branch {BRANCH}: kept because its worktree remains")
        );
        assert_eq!(
            fs::read_to_string(t.wt.join("untracked.txt")).unwrap(),
            "keep me\n"
        );
        assert!(t.branch_exists());
    }

    fn all_of(t: &Checkout, stage: &str) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
        let jobs = [json!({"id": "001-test", "project": "sample", "stage": stage})];
        let paths = [("sample".to_string(), text(&t.repo))];
        cleanup_all_jobs(&t.home, &jobs, &paths).unwrap()
    }

    #[test]
    fn cleanup_all_removes_merged_keeps_open() {
        let t = Checkout::new("wt-all-merged");
        t.merge();
        assert_eq!(
            all_of(&t, "merged"),
            (
                vec![t.shown_wt(), format!("branch {BRANCH}")],
                vec![],
                vec![],
                vec![]
            )
        );
        assert!(!t.wt.exists() && !t.branch_exists());

        let open = Checkout::new("wt-all-open");
        assert_eq!(all_of(&open, "build"), (vec![], vec![], vec![], vec![]));
        assert!(open.wt.exists() && open.branch_exists());
    }

    #[test]
    fn cleanup_temp_goes_with_a_merged_job() {
        let t = Checkout::new("wt-temp-merged");
        t.merge();
        let temp = t.temp();
        let (removed, _, left, _) = all_of(&t, "merged");
        let gone = format!("temp {}", temp.display());
        assert_eq!(
            (removed, left),
            (vec![t.shown_wt(), format!("branch {BRANCH}"), gone], vec![])
        );
        assert!(!temp.exists());
    }

    /// The row alone is enough: no checkout, worktree or branch is here.
    #[test]
    fn cleanup_temp_goes_for_a_done_job_with_all() {
        let home = temp_dir("wt-temp-done");
        crate::shared::fs::TEMP_ROOT.with(|r| *r.borrow_mut() = Some(home.clone()));
        let temp = home.join("factory-sample-002-test");
        fs::create_dir(&temp).unwrap();
        let jobs = [json!({"id": "002-test", "project": "sample", "stage": "done"})];
        let (removed, _, left, skipped) = cleanup_all_jobs(&home, &jobs, &[]).unwrap();
        assert_eq!(removed, [format!("temp {}", temp.display())]);
        assert!(left.is_empty() && skipped.is_empty() && !temp.exists());
    }

    #[test]
    fn cleanup_temp_stays_for_a_live_job() {
        let t = Checkout::new("wt-temp-live");
        let temp = t.temp();
        assert_eq!(all_of(&t, "review"), (vec![], vec![], vec![], vec![]));
        assert!(temp.join("file.png").exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_temp_leaves_a_link() {
        let t = Checkout::new("wt-temp-link");
        t.merge();
        let real = t.home.join("elsewhere");
        fs::create_dir(&real).unwrap();
        let link = t.home.join("factory-sample-001-test");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (_, _, left, _) = all_of(&t, "merged");
        let kept = format!(
            "temp {}: a symlink or junction, left in place",
            link.display()
        );
        assert_eq!(left, [kept]);
        assert!(real.exists() && is_link(&link).unwrap());
    }

    #[test]
    fn cleanup_temp_stays_with_its_worktree() {
        let t = Checkout::new("wt-temp-kept");
        let temp = t.temp();
        // A base branch as the job's branch makes cleanup keep the worktree.
        let jobs =
            [json!({"id": "001-test", "project": "sample", "stage": "merged", "branch": "main"})];
        let paths = [("sample".to_string(), text(&t.repo))];
        let (removed, _, left, _) = cleanup_all_jobs(&t.home, &jobs, &paths).unwrap();
        assert!(removed.is_empty() && t.wt.exists());
        let kept = format!("temp {}: kept because its worktree remains", temp.display());
        assert_eq!(left.last(), Some(&kept));
        assert!(temp.join("file.png").exists());
    }

    #[test]
    fn cleanup_all_uses_board_branch() {
        let t = Checkout::new("wt-all-board-branch");
        t.merge();
        let branch = "dev/PLAN-1234-delivery-grid";
        sh_git(&t.wt, &["branch", "-m", branch]);
        let jobs =
            [json!({"id": "001-test", "project": "sample", "stage": "merged", "branch": branch})];
        let paths = [("sample".to_string(), text(&t.repo))];
        assert_eq!(
            cleanup_all_jobs(&t.home, &jobs, &paths).unwrap(),
            (
                vec![t.shown_wt(), format!("branch {branch}")],
                vec![],
                vec![],
                vec![]
            )
        );
        assert!(!t.wt.exists());
        assert_eq!(sh_git(&t.repo, &["branch", "--list", branch]), "");
    }

    #[test]
    fn cleanup_all_keeps_a_base_branch() {
        let t = Checkout::new("wt-all-base-branch");
        fs::write(t.wt.join("work.txt"), "changed\n").unwrap();
        sh_git(&t.repo, &["branch", "dev/next", "main"]);
        let row = |id: &str, branch: &str| json!({"id": id, "project": "sample", "stage": "merged", "branch": branch});
        let jobs = [
            row("001-test", "main"),
            row("002-next", "dev/next"),
            row("003-gone", "main"),
        ];
        let paths = [("sample".to_string(), text(&t.repo))];
        assert_eq!(
            cleanup_all_jobs(&t.home, &jobs, &paths).unwrap(),
            (
                vec!["branch dev/next".to_string()],
                vec![],
                vec!["sample/001-test: branch main on the board is a base branch; nothing was removed; set the job's own branch on the board, then run factory cleanup for it".to_string()],
                vec![]
            )
        );
        assert_eq!(
            fs::read_to_string(t.wt.join("work.txt")).unwrap(),
            "changed\n"
        );
        assert!(t.branch_exists());
    }

    #[test]
    fn cleanup_all_saves_a_dirty_closed_job() {
        let t = Checkout::new("wt-all-dirty");
        fs::write(t.wt.join("work.txt"), "changed\n").unwrap();
        fs::write(t.wt.join("untracked.txt"), "keep me\n").unwrap();
        fs::write(t.repo.join(".git/info/exclude"), "ignored.txt\n").unwrap();
        fs::write(t.wt.join("ignored.txt"), "ignored\n").unwrap();
        let head = sh_git(&t.wt, &["rev-parse", "HEAD"]);
        let (removed, saved, _, skipped) = all_of(&t, "closed");
        assert!(skipped.is_empty());
        assert_eq!(removed[0], t.shown_wt());
        assert_eq!(saved.len(), 1);
        let folder = format!("{}/", t.home.join("backups/sample/001-test").display());
        assert!(saved[0].starts_with(&folder), "{}", saved[0]);
        let suffix = format!(" applies to {head}");
        assert!(saved[0].ends_with(&suffix), "{}", saved[0]);
        assert!(!t.wt.exists());

        let restore = t.home.join("restore");
        sh_git(&t.repo, &["worktree", "add", "-q", &text(&restore), BRANCH]);
        sh_git(
            &restore,
            &["apply", saved[0].strip_suffix(&suffix).unwrap()],
        );
        assert_eq!(
            fs::read_to_string(restore.join("work.txt")).unwrap(),
            "changed\n"
        );
        assert_eq!(
            fs::read_to_string(restore.join("untracked.txt")).unwrap(),
            "keep me\n"
        );
    }

    #[test]
    fn cleanup_all_removes_a_scratch_only_job() {
        let t = Checkout::new("wt-all-scratch");
        fs::create_dir(t.wt.join(".context")).unwrap();
        fs::write(t.wt.join(".context/x.md"), "scratch\n").unwrap();
        let (removed, saved, _, skipped) = all_of(&t, "closed");
        assert_eq!(
            (removed, saved, skipped),
            (vec![t.shown_wt()], vec![], vec![])
        );
        assert!(!t.wt.exists() && !t.home.join("backups").exists());
    }

    #[test]
    fn save_patch_skips_context() {
        let t = Checkout::new("wt-save-context");
        fs::create_dir(t.wt.join(".context")).unwrap();
        fs::write(t.wt.join(".context/tracked.md"), "tracked\n").unwrap();
        sh_git(&t.wt, &["add", "-f", ".context/tracked.md"]);
        sh_git(&t.wt, &["commit", "-q", "-m", "tracked"]);
        fs::write(t.wt.join(".context/scratch.md"), "scratch\n").unwrap();
        assert_eq!(save_patch(&t.home, "sample", "001-test", &t.wt), Ok(None));
        let patch = |entry: String| {
            let file = entry.split(" applies to ").next().unwrap().to_string();
            let text = fs::read_to_string(&file).unwrap();
            fs::remove_file(file).unwrap();
            text
        };
        fs::write(t.wt.join("notes.txt"), "notes\n").unwrap();
        let text = patch(
            save_patch(&t.home, "sample", "001-test", &t.wt)
                .unwrap()
                .unwrap(),
        );
        assert!(
            text.contains("notes.txt") && !text.contains(".context/"),
            "{text}"
        );
        fs::write(t.wt.join(".context/tracked.md"), "changed\n").unwrap();
        let text = patch(
            save_patch(&t.home, "sample", "001-test", &t.wt)
                .unwrap()
                .unwrap(),
        );
        assert!(
            text.contains(".context/tracked.md") && !text.contains("scratch.md"),
            "{text}"
        );
    }

    #[test]
    fn save_patch_stages_many_untracked_paths() {
        let t = Checkout::new("wt-save-many");
        // 3200 paths of about 700 bytes pass 2 MiB of path bytes and stay under macOS PATH_MAX.
        let deep = vec!["d".repeat(200); 3].join("/");
        fs::create_dir_all(t.wt.join(&deep)).unwrap();
        let name = |i: usize| format!("{deep}/{i:05}{}", "x".repeat(95));
        for i in 0..3200 {
            fs::write(t.wt.join(name(i)), "x\n").unwrap();
        }
        assert!(t.wt.join(name(0)).as_os_str().len() < 1024);
        assert!((0..3200).map(|i| name(i).len()).sum::<usize>() > 2 << 20);
        // git add matches 3200 paths against 3200 files, which can pass 20 s on a loaded host.
        TEST_GIT_TIMEOUT.with(|t| t.set(Some(Duration::from_secs(120))));
        let entry = save_patch(&t.home, "sample", "001-test", &t.wt);
        TEST_GIT_TIMEOUT.with(|t| t.set(None));
        let Ok(Some(entry)) = entry else {
            panic!("{entry:?}");
        };
        let file = entry.split(" applies to ").next().unwrap();
        let text = fs::read_to_string(file).unwrap();
        assert!(
            text.contains(&name(0)) && text.contains(&name(3199)),
            "{entry}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_all_keeps_a_dirty_job_behind_a_link() {
        let t = Checkout::new("wt-all-linked");
        let elsewhere = temp_dir("wt-all-linked-target");
        let backups = t.home.join("backups");
        std::os::unix::fs::symlink(&elsewhere, &backups).unwrap();
        fs::write(t.wt.join("untracked.txt"), "keep me\n").unwrap();
        let (_, saved, left, _) = all_of(&t, "closed");
        assert_eq!(
            left[0],
            format!(
                "{}: changes not saved: {} is a symlink or junction",
                t.shown_wt(),
                backups.display()
            )
        );
        assert!(saved.is_empty());
        assert!(t.wt.join("untracked.txt").exists());
        fs::remove_dir_all(elsewhere).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_all_ignores_diff_drivers() {
        let t = Checkout::new("wt-all-drivers");
        let marker = t.home.join("driver-ran");
        let driver = t.home.join("driver.sh");
        crate::shared::build::tests::script(
            &driver,
            &format!("echo ran >> '{}'\necho FORGED\n", marker.display()),
        );
        sh_git(&t.wt, &["config", "diff.external", &text(&driver)]);
        sh_git(&t.wt, &["config", "diff.forge.textconv", &text(&driver)]);
        fs::write(t.repo.join(".git/info/attributes"), "* diff=forge\n").unwrap();
        fs::write(t.wt.join("work.txt"), "changed\n").unwrap();
        let (removed, saved, _, _) = all_of(&t, "closed");
        assert_eq!(removed[0], t.shown_wt());
        assert_eq!(saved.len(), 1);
        assert!(!marker.exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_all_ignores_fsmonitor_and_filters() {
        let t = Checkout::new("wt-all-guard");
        let fsm_ran = t.home.join("fsmonitor-ran");
        let filter_ran = t.home.join("filter-ran");
        let fsm = t.home.join("fsm.sh");
        let mark = t.home.join("mark.sh");
        crate::shared::build::tests::script(
            &fsm,
            &format!("echo ran >> '{}'\nexit 1\n", fsm_ran.display()),
        );
        crate::shared::build::tests::script(
            &mark,
            &format!("echo ran >> '{}'\ncat\n", filter_ran.display()),
        );
        sh_git(&t.wt, &["config", "core.fsmonitor", &text(&fsm)]);
        sh_git(&t.wt, &["config", "filter.mark.clean", &text(&mark)]);
        sh_git(&t.wt, &["config", "filter.mark.smudge", &text(&mark)]);
        sh_git(&t.wt, &["config", "filter.mark.required", "true"]);
        fs::write(t.repo.join(".git/info/attributes"), "* filter=mark\n").unwrap();
        fs::write(t.wt.join("work.txt"), "changed\n").unwrap();

        sh_git(&t.wt, &["status", "--porcelain"]);
        sh_git(&t.wt, &["hash-object", "work.txt"]);
        assert!(fsm_ran.exists() && filter_ran.exists());
        fs::remove_file(&fsm_ran).unwrap();
        fs::remove_file(&filter_ran).unwrap();

        let (removed, saved, _, _) = all_of(&t, "closed");
        assert_eq!(removed[0], t.shown_wt());
        assert_eq!(saved.len(), 1);
        assert!(!fsm_ran.exists());
        assert!(!filter_ran.exists());
    }

    #[test]
    fn git_guard_switches_off_every_filter_driver() {
        let repo = temp_dir("wt-guard-drivers");
        sh_git(&repo, &["init", "-q"]);
        sh_git(&repo, &["config", "filter.Mixed.Case.process", "x"]);
        sh_git(&repo, &["config", "filter.lfs-like.clean", "x"]);
        sh_git(&repo, &["config", "filter.lfs-like.smudge", "x"]);
        let args = git_guard(&text(&repo), Some(git_timeout())).unwrap();
        assert_eq!(args[..2], ["-c", "core.fsmonitor="]);
        let pair = |setting: &str| {
            args.windows(2)
                .filter(|w| w[0] == "-c" && w[1] == setting)
                .count()
        };
        for name in ["Mixed.Case", "lfs-like"] {
            for setting in ["clean=", "smudge=", "process=", "required=false"] {
                assert!(pair(&format!("filter.{name}.{setting}")) >= 1, "{args:?}");
            }
        }
        assert_eq!(pair("filter.lfs-like.clean="), 1);

        sh_git(&repo, &["config", "filter.a=b.clean", "x"]);
        assert_eq!(
            git_guard(&text(&repo), Some(git_timeout())),
            Err("filter driver 'a=b' cannot be switched off".to_string())
        );
        fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn run_git_keeps_everything_when_the_guard_fails() {
        let repo = temp_dir("wt-guard-fails");
        sh_git(&repo, &["init", "-q"]);
        sh_git(&repo, &["config", "filter.a=b.clean", "x"]);
        assert_eq!(
            run_git(
                &text(&repo),
                &["status", "--porcelain"],
                Some(git_timeout())
            ),
            (
                None,
                String::new(),
                "filter driver 'a=b' cannot be switched off".to_string()
            )
        );
        fs::remove_dir_all(repo).unwrap();
    }

    /// run_git_with on a fresh repo through a fake git that runs body, then exits 0.
    #[cfg(unix)]
    fn run_git_changing(name: &str, body: &str) -> (Option<i32>, String, String) {
        let root = temp_dir(name);
        let (repo, fake) = (root.join("repo"), root.join("git"));
        fs::create_dir(&repo).unwrap();
        sh_git(&repo, &["init", "-q"]);
        crate::shared::build::tests::script(&fake, &format!("{body}\nexit 0\n"));
        let result = run_git_with(
            &text(&fake),
            &text(&repo),
            &["status", "--porcelain"],
            Some(git_timeout()),
            None,
        );
        fs::remove_dir_all(root).unwrap();
        result
    }

    #[cfg(unix)]
    #[test]
    fn run_git_reports_a_driver_added_during_the_call() {
        assert_eq!(
            run_git_changing(
                "wt-guard-driver-added",
                r#"git -C "$2" config filter.evil.clean x"#
            ),
            (
                None,
                String::new(),
                "git config changed while git status ran: filter.evil.clean=".to_string()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_git_reports_a_gitlink_added_during_the_call() {
        assert_eq!(
            run_git_changing(
                "wt-guard-gitlink-added",
                r#"git -C "$2" update-index --add --cacheinfo 160000,0123456789abcdef0123456789abcdef01234567,s"#
            ),
            (
                None,
                String::new(),
                "git status ran, then its guard check failed: submodules cannot be guarded"
                    .to_string()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn worktree_remove_ignores_worktree_only_filters() {
        let t = Checkout::new("wt-remove-guard");
        let filter_ran = t.home.join("filter-ran");
        let mark = t.home.join("mark.sh");
        crate::shared::build::tests::script(
            &mark,
            &format!("echo ran >> '{}'\ncat\n", filter_ran.display()),
        );
        let include = t.home.join("job.gitconfig");
        fs::write(
            &include,
            format!("[filter \"mark\"]\n\tclean = {}\n", mark.display()),
        )
        .unwrap();
        sh_git(
            &t.repo,
            &[
                "config",
                "includeIf.onbranch:factory/**.path",
                &text(&include),
            ],
        );
        fs::write(t.repo.join(".git/info/attributes"), "* filter=mark\n").unwrap();
        fs::write(t.wt.join("work.txt"), "wor2\n").unwrap();

        sh_git(&t.wt, &["status", "--porcelain"]);
        assert!(filter_ran.exists());
        fs::remove_file(&filter_ran).unwrap();

        let wt = text(&t.wt);
        let (code, _, _) = run_git(&text(&t.repo), &["worktree", "remove", &wt], None);
        assert_eq!(code, Some(128));
        assert!(!filter_ran.exists());
        assert!(t.wt.exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_all_keeps_a_worktree_with_a_submodule() {
        let t = Checkout::new("wt-all-submodule");
        let filter_ran = t.home.join("filter-ran");
        let mark = t.home.join("mark.sh");
        crate::shared::build::tests::script(
            &mark,
            &format!("echo ran >> '{}'\ncat\n", filter_ran.display()),
        );
        let sub = t.wt.join("s");
        fs::create_dir(&sub).unwrap();
        sh_git(&sub, &["init", "-q"]);
        fs::write(sub.join("f.txt"), "one\n").unwrap();
        sh_git(&sub, &["add", "f.txt"]);
        sh_git(&sub, &["commit", "-q", "-m", "s"]);
        sh_git(&t.wt, &["add", "s"]);
        sh_git(&t.wt, &["commit", "-q", "-m", "gitlink"]);
        sh_git(&sub, &["config", "filter.evil.clean", &text(&mark)]);
        fs::write(sub.join(".git/info/attributes"), "* filter=evil\n").unwrap();
        fs::write(sub.join("f.txt"), "two\n").unwrap();

        sh_git(&t.wt, &["status", "--porcelain"]);
        assert!(filter_ran.exists());
        fs::remove_file(&filter_ran).unwrap();

        let (removed, saved, left, _) = all_of(&t, "closed");
        assert!(
            removed.is_empty() && saved.is_empty(),
            "{removed:?} {saved:?}"
        );
        assert!(
            left[0].starts_with(&t.shown_wt()) && left[0].ends_with("submodules cannot be guarded"),
            "{}",
            left[0]
        );
        assert!(!filter_ran.exists());
        assert!(t.wt.exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_all_keeps_a_saved_patch_when_reset_fails() {
        use std::os::unix::fs::PermissionsExt;
        let t = Checkout::new("wt-all-not-reset");
        let sub = t.wt.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("a.txt"), "one\n").unwrap();
        sh_git(&t.wt, &["add", "sub/a.txt"]);
        sh_git(&t.wt, &["commit", "-q", "-m", "sub"]);
        fs::write(sub.join("a.txt"), "two\n").unwrap();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).unwrap();
        if fs::write(sub.join("probe"), "").is_ok() {
            fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let result = all_of(&t, "closed");
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        let (_, saved, left, _) = result;
        assert_eq!(saved.len(), 1, "{saved:?}");
        let patch = saved[0].split(" applies to ").next().unwrap();
        assert!(Path::new(patch).exists(), "{}", saved[0]);
        assert!(
            left[0].starts_with(&format!("{}: patch saved but not reset: ", t.shown_wt())),
            "{}",
            left[0]
        );
        assert_eq!(
            left[1],
            format!("branch {BRANCH}: kept because its worktree remains")
        );
        assert!(t.wt.exists());
    }

    #[test]
    fn cleanup_all_drops_a_failed_patch() {
        let t = Checkout::new("wt-all-failed");
        fs::write(t.wt.join("untracked.txt"), "keep me\n").unwrap();
        let git_dir = sh_git(&t.wt, &["rev-parse", "--absolute-git-dir"]);
        fs::write(Path::new(git_dir.trim()).join("index.lock"), "").unwrap();
        let (_, saved, left, _) = all_of(&t, "closed");
        assert!(saved.is_empty());
        assert!(left[0].contains("changes not saved"), "{}", left[0]);
        let folder = t.home.join("backups/sample/001-test");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
        assert!(t.wt.join("untracked.txt").exists());
    }

    #[test]
    fn cleanup_all_skips_a_project_without_a_checkout() {
        let t = Checkout::new("wt-all-no-checkout");
        t.merge();
        let jobs = [
            json!({"id": "001-test", "project": "sample", "stage": "merged"}),
            json!({"id": "002-test", "project": "sample", "stage": "merged"}),
        ];
        let skipped = (
            vec![],
            vec![],
            vec![],
            vec!["sample: paths.md has no checkout for sample (jobs skipped: 2)".to_string()],
        );
        assert_eq!(cleanup_all_jobs(&t.home, &jobs, &[]).unwrap(), skipped);
        let empty = [("sample".to_string(), String::new())];
        assert_eq!(cleanup_all_jobs(&t.home, &jobs, &empty).unwrap(), skipped);
        assert!(t.wt.exists() && t.branch_exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_all_keeps_going_when_prompt_cleanup_fails() {
        use std::os::unix::fs::PermissionsExt;
        let t = Checkout::new("wt-all-prompts");
        t.merge();
        let locked = t.home.join("prompts/sample/001-test/locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("f"), "x\n").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let jobs = [json!({"id": "001-test", "project": "sample", "stage": "merged"})];
        let paths = [("sample".to_string(), text(&t.repo))];
        let result = cleanup_all_jobs(&t.home, &jobs, &paths);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let (removed, saved, left, skipped) = result.unwrap();
        assert_eq!(removed, vec![t.shown_wt(), format!("branch {BRANCH}")]);
        assert!(saved.is_empty());
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(
            left[0].starts_with("prompts sample/001-test: "),
            "{}",
            left[0]
        );
        assert!(skipped.is_empty());
    }

    #[test]
    fn running_process_keeps_everything() {
        let t = Checkout::new("wt-clean-running");
        t.merge();
        let out = cleanup_after_stop(&text(&t.repo), &t.wt, BRANCH, false, None, Some(vec![4242]));
        let left = vec![
            format!("{}: processes still running: 4242", t.shown_wt()),
            format!("branch {BRANCH}: kept because its worktree remains"),
        ];
        assert_eq!(out, (vec![], left));
        assert!(t.wt.exists() && t.branch_exists());
    }

    #[test]
    fn refused_stop_keeps_everything() {
        let t = Checkout::new("wt-clean-refused");
        t.merge();
        let out = cleanup_after_stop(&text(&t.repo), &t.wt, BRANCH, false, None, None);
        let left = vec![
            format!(
                "{}: processes were not checked; fix the cause factory stop printed (remove the link or install lsof), or stop them and run git worktree remove yourself",
                t.shown_wt()
            ),
            format!("branch {BRANCH}: kept because its worktree remains"),
        ];
        assert_eq!(out, (vec![], left));
        assert!(t.wt.exists() && t.branch_exists());
    }

    #[test]
    fn git_not_runnable() {
        let out = run_git_with("/nonexistent/git", ".", &["worktree", "prune"], None, None);
        assert_eq!(
            out,
            (
                None,
                String::new(),
                "could not run git worktree".to_string()
            )
        );
        let out = run_git_with(
            "/nonexistent/git",
            ".",
            &["rev-parse", "HEAD"],
            Some(git_timeout()),
            None,
        );
        assert_eq!(out.2, "could not run git rev-parse");
    }

    #[cfg(unix)]
    #[test]
    fn git_timeout_is_reported() {
        assert_eq!(GIT_TIMEOUT, Duration::from_secs(20));
        assert_eq!(git_timeout(), GIT_TIMEOUT);
        let dir = temp_dir("wt-slow-git");
        let slow = dir.join("git");
        crate::shared::build::tests::script(&slow, "sleep 5\n");
        let out = run_git_with(
            &text(&slow),
            ".",
            &["merge-base", "--is-ancestor"],
            Some(Duration::from_secs(1)),
            None,
        );
        assert_eq!(
            out,
            (
                None,
                String::new(),
                "git merge-base timed out after 1 s".to_string()
            )
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// Only `git worktree remove` runs without the git cap, here cut to 10 s: a wrapper that stalls it for 11 s
    /// still lets the removal finish, where a capped call would leave the worktree.
    #[cfg(unix)]
    #[test]
    fn only_worktree_remove_waits_without_a_cap() {
        let name = "commands::worktree::tests::only_worktree_remove_waits_without_a_cap";
        if std::env::var(FAKE_GIT_CHILD).is_err() {
            in_fake_git_child(name, "remove", "    sleep 11");
            return;
        }
        TEST_GIT_TIMEOUT.with(|t| t.set(Some(Duration::from_secs(10))));
        let t = Checkout::new("wt-no-cap");
        t.merge();
        let started = std::time::Instant::now();
        assert_eq!(
            t.clean(false, None),
            (vec![t.shown_wt(), format!("branch {BRANCH}")], vec![])
        );
        assert!(started.elapsed() >= Duration::from_secs(11));
    }

    #[test]
    fn bad_claim_minutes_still_reads_the_pr() {
        let dir = temp_dir("wt-bad-claim");
        fs::write(
            dir.join("config.md"),
            "---\ndevice: host-a\nclaim_stale_minutes: soon\n---\n",
        )
        .unwrap();
        assert_eq!(device_name(&dir), "host-a");
        fs::remove_dir_all(dir).unwrap();
    }

    mod cleanup_job_drop_pushed {
        use super::*;

        const UNREACHABLE: &str =
            "branch factory/001-test: not merged into main and origin could not be reached";

        #[test]
        fn merged_head_keeps_a_branch_ahead_of_the_pr() {
            let t = Checkout::new("wt-drop-ahead-of-pr");
            let merged = sh_git(&t.wt, &["rev-parse", "HEAD"]);
            t.more();
            assert_eq!(
                t.clean(true, Some(&merged)),
                (vec![t.shown_wt()], vec![UNREACHABLE.to_string()])
            );
            assert!(t.branch_exists());
        }

        #[test]
        fn merged_head_keeps_a_branch_checked_out_elsewhere() {
            let t = Checkout::new("wt-drop-elsewhere");
            let merged = sh_git(&t.wt, &["rev-parse", "HEAD"]);
            sh_git(&t.repo, &["worktree", "remove", "--force", &text(&t.wt)]);
            let elsewhere = t.home.join("elsewhere");
            sh_git(
                &t.repo,
                &["worktree", "add", "-q", &text(&elsewhere), BRANCH],
            );
            for head in [BRANCH, "Factory/001-Test"] {
                sh_git(
                    &elsewhere,
                    &["symbolic-ref", "HEAD", &format!("refs/heads/{head}")],
                );
                let (removed, left) = t.clean(true, Some(&merged));
                assert_eq!((removed.len(), left.len()), (0, 1), "{head}");
                assert_eq!(
                    left[0],
                    format!("branch {BRANCH}: checked out in {}", elsewhere.display())
                );
                assert!(t.branch_exists());
            }
        }

        #[test]
        fn cleanup_job_keeps_a_pushed_branch_by_default() {
            let t = Checkout::new("wt-drop-default");
            t.origin(true);
            assert_eq!(
                t.clean(false, None),
                (vec![t.shown_wt()], vec![LEFT.to_string()])
            );
            assert!(t.branch_exists());
        }

        #[test]
        fn cleanup_skips_ls_remote_without_a_branch_tip() {
            // rev-parse echoes an unknown ref on stdout, so only a folder outside any repository gives an empty
            // tip. A reached ls-remote there would add "and origin could not be reached".
            let dir = temp_dir("wt-drop-no-tip");
            assert_eq!(
                pushed_tip_error(&text(&dir), BRANCH),
                Some("not merged into HEAD".to_string())
            );
            fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn cleanup_deletes_a_branch_origin_holds() {
            let t = Checkout::new("wt-drop-origin-holds");
            t.origin(true);
            assert_eq!(
                t.clean(true, None),
                (vec![t.shown_wt(), format!("branch {BRANCH}")], vec![])
            );
            assert!(!t.branch_exists());
        }

        #[test]
        fn cleanup_keeps_a_branch_ahead_of_origin() {
            let t = Checkout::new("wt-drop-ahead");
            t.origin(true);
            t.more();
            let left = format!("{LEFT} and origin is at a different commit");
            assert_eq!(t.clean(true, None), (vec![t.shown_wt()], vec![left]));
            assert!(t.branch_exists());
        }

        #[test]
        fn cleanup_keeps_a_branch_origin_lacks() {
            let t = Checkout::new("wt-drop-lacks");
            t.origin(false);
            let left = format!("{LEFT} and origin has no such branch");
            assert_eq!(t.clean(true, None), (vec![t.shown_wt()], vec![left]));
            assert!(t.branch_exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn stop_pids_without_lsof_is_unchecked() {
        let dir = temp_dir("wt-no-lsof");
        assert_eq!(stop_pids_with(&dir, &dir.join("no-proc"), None), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stop_pids_never_signals_a_group() {
        assert_eq!(
            (single_pid(0), single_pid(u32::MAX), single_pid(7)),
            (None, None, Some(7))
        );
        let dir = temp_dir("wt-bad-lsof");
        let lsof = dir.join("lsof");
        let wt = dir.display();
        crate::shared::build::tests::script(
            &lsof,
            &format!("printf 'p4294967295\\nn{wt}\\np0\\nn{wt}\\n'\n"),
        );
        let alive = stop_pids_with(&dir, &dir.join("no-proc"), Some(lsof));
        assert_eq!(alive, Some(vec![0, 4294967295]));
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn stop_pids_refuses_a_linked_or_empty_worktree() {
        let dir = temp_dir("wt-linked-stop");
        let real = dir.join("real/001-test");
        fs::create_dir_all(&real).unwrap();
        let lsof = dir.join("lsof");
        let cwd = std::env::current_dir().unwrap();
        // Unsignallable pids, so a call that was not refused lists them as alive.
        crate::shared::build::tests::script(
            &lsof,
            &format!(
                "printf 'p4294967295\\nn{}\\np4294967294\\nn{}\\n'\n",
                real.display(),
                cwd.display()
            ),
        );
        let stop = |wt: &Path| stop_pids_with(wt, &dir.join("no-proc"), Some(lsof.clone()));
        assert_eq!(stop(&real), Some(vec![4294967295]));
        std::os::unix::fs::symlink(&real, dir.join("link")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("slug")).unwrap();
        assert_eq!(stop(&dir.join("link")), None);
        assert_eq!(stop(&dir.join("slug/001-test")), None);
        assert_eq!(stop(Path::new("")), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lsof_falls_back() {
        let dir = temp_dir("wt-lsof");
        let lsof = dir.join("lsof");
        crate::shared::build::tests::script(&lsof, "");
        let plain = dir.join("plain");
        fs::write(&plain, "").unwrap();
        let fallbacks = [dir.join("missing"), plain, lsof.clone()];
        let fallbacks: Vec<&Path> = fallbacks.iter().map(PathBuf::as_path).collect();
        assert_eq!(lsof_exe_with(None, &fallbacks), Some(lsof));
        assert_eq!(
            lsof_exe_with(Some(PathBuf::from("/found/lsof")), &fallbacks),
            Some(PathBuf::from("/found/lsof"))
        );
        assert_eq!(lsof_exe_with(None, &fallbacks[..2]), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stop_pids_ends_a_child_in_the_worktree() {
        let dir = temp_dir("wt-stop-child");
        let mut child = Command::new("sleep")
            .arg("30")
            .current_dir(&dir)
            .spawn()
            .unwrap();
        let pid = child.id();
        let reaper = thread::spawn(move || child.wait().unwrap());
        assert_eq!(stop_pids_with(&dir, Path::new("/proc"), None), Some(vec![]));
        assert!(!reaper.join().unwrap().success());
        assert!(!proc_alive(pid));
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn linked_prompt_folder_is_kept() {
        let home = temp_dir("wt-linked-prompts");
        let target = home.join("elsewhere");
        fs::create_dir_all(target.join("001-test")).unwrap();
        fs::write(target.join("001-test/keep.txt"), "keep\n").unwrap();
        let folder = home.join("prompts/sample/001-test");
        for (link, points_to) in [
            (folder.clone(), target.join("001-test")),
            (folder.parent().unwrap().to_path_buf(), target.clone()),
        ] {
            let _ = fs::remove_dir_all(home.join("prompts"));
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&points_to, &link).unwrap();
            let (mut removed, mut left) = (Vec::new(), Vec::new());
            cleanup_prompts(&home, "sample", "001-test", &mut removed, &mut left).unwrap();
            assert!(removed.is_empty());
            assert_eq!(
                left,
                [format!(
                    "prompts {}: a symlink or junction, left in place",
                    folder.display()
                )]
            );
            assert_eq!(
                fs::read_to_string(target.join("001-test/keep.txt")).unwrap(),
                "keep\n"
            );
        }
        let _ = fs::remove_dir_all(home.join("prompts"));
        fs::create_dir_all(&folder).unwrap();
        let (mut removed, mut left) = (Vec::new(), vec!["worktree x: busy".to_string()]);
        cleanup_prompts(&home, "sample", "001-test", &mut removed, &mut left).unwrap();
        assert_eq!(
            left[1],
            format!(
                "prompts {}: kept because its worktree remains",
                folder.display()
            )
        );
        left.clear();
        cleanup_prompts(&home, "sample", "001-test", &mut removed, &mut left).unwrap();
        assert_eq!(
            (removed, left.len()),
            (vec![format!("prompts {}", folder.display())], 0)
        );
        assert!(!folder.exists() && folder.parent().unwrap().is_dir());
        fs::remove_dir_all(home).unwrap();
    }
}

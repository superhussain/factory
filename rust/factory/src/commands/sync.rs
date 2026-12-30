//! Job and project sync with R2: push, pull and sync.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::cli::Call;
use crate::commands::decision_archive::{archived_decisions, archived_escalation, says_escalate};
use crate::commands::pipeline::decision_verdict;
use crate::shared::board::{dump_board, load_board, read_board};
use crate::shared::board_client::cas_job;
use crate::shared::consts::{IDEA, JOB_REL, NOTE_SECRETS, TERMINAL};
use crate::shared::exit::{fail, Exit, Res};
use crate::shared::fs::{is_link, read_text, write_atomic, write_temp};
use crate::shared::home::factory_home;
use crate::shared::http::{api, Response};
use crate::shared::project::{
    conflict_waits, local_bytes, project_files, pull_project, r2_target, read_project_state,
    safe_job_folder, save_project_state, sha, strong,
};
use crate::shared::py::{os_error, printable_line, repr, splitlines, strip};
use crate::shared::pyjson::{dumps, loads, INDENT2_SORTED};
use crate::shared::pyre::{Flags, Pattern};
use crate::shared::pyval::{py_str, truthy};
use crate::shared::time::now;

pub(crate) type Manifest = serde_json::Map<String, Value>;

/// The manifest key a pull saves before replacing a file: the hash of the local bytes it replaces.
const PRE_PULL: &str = "pre_pull_sha256";

static GOAL_HEADING: Pattern = Pattern::new(r"^##\s+(?:\d+\.\s*)?Goal\b", Flags::I);
static HEADING: Pattern = Pattern::new(r"^##\s", Flags::NONE);
static PATH_LINE: Pattern = Pattern::new(r"\s*path\s*:", Flags::NONE);
/// NOTE_SECRETS' AWS access key ID, except keys ending in EXAMPLE, as AWS's documentation uses.
static AWS_KEY: Pattern = Pattern::new(r"\bAKIA(?![0-9A-Z]{9}EXAMPLE)[0-9A-Z]{16}\b", Flags::ASCII);
/// The Access client secret with a value after it: the header, its environment variable forms
/// such as the factory's own `.env` line, and either inside escaped JSON.
static ACCESS_SECRET: Pattern = Pattern::new(
    r#"(?:cf[-_]access[-_]client[-_]secret|access_client_secret)\\?["'`]?\s*[:=]\s*\\?["'`]?[A-Za-z0-9]{32,}"#,
    Flags {
        ascii: true,
        ignore_case: true,
        ..Flags::NONE
    },
);

/// Where Python would raise an `OSError`: fail 1 with its text.
fn os_fail(e: io::Error, p: &Path) -> Exit {
    fail(os_error(&e, Some(p)), 1)
}

/// `sorted(folder.rglob("*"))` as (rel with `/`, path), never entering links.
pub(crate) fn walk(folder: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    walk_at(folder).map_err(|(e, _)| e)
}

/// `walk`, with the path whose read failed beside the error.
pub(crate) fn walk_at(folder: &Path) -> Result<Vec<(String, PathBuf)>, (io::Error, PathBuf)> {
    fn visit(
        dir: &Path,
        parts: &[String],
        found: &mut Vec<(Vec<String>, PathBuf)>,
    ) -> Result<(), (io::Error, PathBuf)> {
        let at = |e| (e, dir.to_path_buf());
        for entry in fs::read_dir(dir).map_err(at)? {
            let entry = entry.map_err(at)?;
            let mut rel = parts.to_vec();
            rel.push(entry.file_name().to_string_lossy().into_owned());
            if entry.file_type().map_err(|e| (e, entry.path()))?.is_dir() {
                visit(&entry.path(), &rel, found)?;
            }
            found.push((rel, entry.path()));
        }
        Ok(())
    }
    let mut found = Vec::new();
    if folder.is_dir() {
        visit(folder, &[], &mut found)?;
    }
    // PureWindowsPath compares parts case-folded.
    #[cfg(windows)]
    found.sort_by_cached_key(|(parts, _)| {
        parts.iter().map(|p| p.to_lowercase()).collect::<Vec<_>>()
    });
    #[cfg(not(windows))]
    found.sort();
    Ok(found
        .into_iter()
        .map(|(parts, p)| (parts.join("/"), p))
        .collect())
}

/// A project file minus its frontmatter path: line, since each device keeps its own.
fn without_path(text: &str) -> String {
    let lines = splitlines(text, true);
    if lines.is_empty() || strip(lines[0]) != "---" {
        return text.to_string();
    }
    match (1..lines.len()).find(|&i| strip(lines[i]) == "---") {
        Some(end) => {
            let head = lines[1..end]
                .iter()
                .filter(|l| PATH_LINE.match_start(l).is_none());
            std::iter::once(&lines[0])
                .chain(head)
                .chain(&lines[end..])
                .copied()
                .collect()
        }
        None => text.to_string(),
    }
}

/// The first paragraph under spec.md's ## Goal heading on one line, cut to 300 characters, or None.
fn spec_goal(text: &str) -> Option<String> {
    let lines = splitlines(text, false);
    let start = lines
        .iter()
        .position(|l| GOAL_HEADING.match_start(l).is_some())?;
    let end = (start + 1..lines.len())
        .find(|&i| HEADING.match_start(lines[i]).is_some())
        .unwrap_or(lines.len());
    let mut block = Vec::new();
    for line in &lines[start + 1..end] {
        let line = strip(line);
        if !line.is_empty() {
            block.push(line);
        } else if !block.is_empty() {
            break;
        }
    }
    Some(printable_line(&block.join(" "), 300)).filter(|g| !g.is_empty())
}

/// `<path>.remote`, where a conflicting R2 copy waits beside its file.
fn dot_remote(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".remote");
    s.into()
}

/// (folder, manifest, {rel: remote etag}) for push and pull. .sync.json records each
/// file's ETag and hash as this device last pushed or pulled it.
pub(crate) fn sync_state(
    home: &Path,
    slug: &str,
    job_id: &str,
) -> Res<(PathBuf, Manifest, BTreeMap<String, String>)> {
    let folder = safe_job_folder(home, slug, job_id)?;
    let path = folder.join(".sync.json");
    let manifest = if path.exists() {
        let text = read_text(&path).map_err(|e| os_fail(e, &path))?;
        match loads(&text).map_err(|e| fail(e, 1))? {
            Value::Object(m) => m,
            _ => return Err(fail(format!("{} is not a JSON object", path.display()), 1)),
        }
    } else {
        Manifest::new()
    };
    let listed = api(
        home,
        "GET",
        &format!("/api/jobs/{slug}/{job_id}/?etags=1"),
        None,
        &[200],
        &[],
    )?
    .text()?;
    let listed = loads(&listed).map_err(|e| fail(e, 1))?;
    let rows = match listed.as_array() {
        Some(rows) if rows.iter().all(Value::is_object) => rows,
        _ => {
            return Err(fail(
                "the Worker lists no ETags: redeploy the factory Worker",
                5,
            ))
        }
    };
    let mut remote = BTreeMap::new();
    for row in rows {
        let Some(name) = row.get("name").and_then(Value::as_str) else {
            return Err(fail("a job listing row has no name string", 1));
        };
        if JOB_REL.is_full(name) {
            let Some(etag) = row.get("etag").and_then(Value::as_str) else {
                return Err(fail(
                    format!("the job listing has no ETag string for {name}"),
                    1,
                ));
            };
            remote.insert(name.to_string(), strong(etag));
        }
    }
    Ok((folder, manifest, remote))
}

fn save_manifest(folder: &Path, manifest: &Manifest) -> Res<()> {
    fs::create_dir_all(folder).map_err(|e| os_fail(e, folder))?;
    let path = folder.join(".sync.json");
    let text = dumps(&Value::Object(manifest.clone()), INDENT2_SORTED) + "\n";
    write_atomic(&path, text.as_bytes()).map_err(|e| os_fail(e, &path))
}

/// The ETag a job file reply carries.
fn reply_etag(r: &Response) -> Res<String> {
    match r.header("ETag").filter(|t| !t.is_empty()) {
        Some(tag) => Ok(strong(tag)),
        None => Err(fail(
            "the Worker returned no ETag: redeploy the factory Worker",
            5,
        )),
    }
}

/// (bytes, manifest entry) for one job file in R2.
fn fetch(home: &Path, slug: &str, job_id: &str, rel: &str) -> Res<(Vec<u8>, Value)> {
    let r = api(
        home,
        "GET",
        &format!("/api/jobs/{slug}/{job_id}/{rel}"),
        None,
        &[200],
        &[],
    )?;
    let entry = json!({"etag": reply_etag(&r)?, "sha256": sha(&r.body)});
    Ok((r.body, entry))
}

/// rel changed both here and in R2. Adopt R2's version if it matches the local bytes.
/// Otherwise save it beside the file as <rel>.remote, which push never uploads, and
/// record its ETag, so a push after merging replaces exactly that version. True on a
/// conflict.
fn reconcile(
    home: &Path,
    slug: &str,
    job_id: &str,
    folder: &Path,
    manifest: &mut Manifest,
    rel: &str,
    data: Option<&[u8]>,
) -> Res<bool> {
    let (body, entry) = fetch(home, slug, job_id, rel)?;
    manifest.insert(rel.to_string(), entry);
    if data == Some(&body[..]) {
        return Ok(false);
    }
    let remote = dot_remote(&folder.join(rel));
    write_atomic(&remote, &body).map_err(|e| os_fail(e, &remote))?;
    Ok(true)
}

/// Why each local artifact is not byte-identical to what R2 has: symlinks or
/// junctions, local-only files, local edits, files missing from or newer in R2, and
/// remote files with no copy here, as "<file> <reason>" strings.
pub(crate) fn sync_problems(
    folder: &Path,
    manifest: &Manifest,
    remote: &BTreeMap<String, String>,
) -> Res<Vec<String>> {
    let mut problems = Vec::new();
    let mut local = BTreeMap::new();
    for (rel, p) in walk(folder).map_err(|e| os_fail(e, folder))? {
        if is_link(&p).map_err(|e| os_fail(e, &p))? {
            problems.push(format!("{rel} is a symlink or junction"));
        } else if p.is_file() && JOB_REL.is_full(&rel) {
            local.insert(rel, p);
        }
    }
    for (rel, path) in &local {
        let Some(entry) = manifest.get(rel).filter(|e| truthy(Some(*e))) else {
            problems.push(format!(
                "{rel} is local-only; the sync manifest has no entry for it"
            ));
            continue;
        };
        let stored = |key: &str| entry.get(key).filter(|v| !v.is_null());
        if local_bytes(path).is_none_or(|data| stored("sha256") != Some(&Value::from(sha(&data)))) {
            problems.push(format!("{rel} differs from the last sync with R2"));
        } else if remote.get(rel).map(|t| Value::from(t.as_str())).as_ref() != stored("etag") {
            problems.push(format!(
                "{rel} is missing from R2 or has a newer ETag there"
            ));
        }
    }
    for (rel, etag) in remote.iter().filter(|(rel, _)| !local.contains_key(*rel)) {
        if rel == "decision.md" && synced_copy_archived(folder, manifest, etag)? {
            continue;
        }
        problems.push(format!("{rel} has no local copy"));
    }
    Ok(problems)
}

/// Whether R2's decision.md is the one last synced here and an archived copy still holds its bytes.
fn synced_copy_archived(folder: &Path, manifest: &Manifest, etag: &str) -> Res<bool> {
    let Some(entry) = manifest.get("decision.md").filter(|e| e["etag"] == etag) else {
        return Ok(false);
    };
    let archived = archived_decisions(folder).map_err(|e| os_fail(e, folder))?;
    Ok(archived
        .iter()
        .filter_map(|(_, _, path)| local_bytes(path))
        .any(|data| entry["sha256"] == sha(&data)))
}

/// `str(UnicodeDecodeError)` for `data.decode("utf-8")`.
fn decode_error(data: &[u8], e: &std::str::Utf8Error) -> String {
    let i = e.valid_up_to();
    let n = e.error_len().unwrap_or(data.len() - i);
    let reason = if matches!(data[i], 0x80..=0xc1 | 0xf5..=0xff) {
        "invalid start byte"
    } else if e.error_len().is_none() {
        "unexpected end of data"
    } else {
        "invalid continuation byte"
    };
    let at = if n > 1 {
        format!("bytes in position {i}-{}", i + n - 1)
    } else {
        format!("byte 0x{:02x} in position {i}", data[i])
    };
    format!("'utf-8' codec can't decode {at}: {reason}")
}

pub(crate) fn conflict_exit(conflicts: &[String]) -> Exit {
    fail(
        format!(
            "conflict in {}: changed both here and in R2. Local copies were kept and nothing was overwritten. R2's copy of each is saved beside it as <file>.remote. Merge it into the local file and delete the .remote, then push. For an image, keep one copy: delete the .remote, or move it over the image. If the .remote is the copy you edited from, your file already holds its changes: delete the .remote and push",
            conflicts.join(", ")
        ),
        6,
    )
}

fn push_project(home: &Path, slug: &str) -> Res<()> {
    let (document, state_path, remote) = project_files(home, slug)?;
    let cannot = |e: String| fail(format!("cannot push local project: {e}"), 6);
    if conflict_waits(&remote, local_bytes(&document).as_deref())
        .map_err(|e| cannot(os_error(&e, Some(&remote))))?
    {
        return Err(fail("Project has an unresolved .remote file. Merge it into the project document and delete the .remote file before pushing.", 6));
    }
    let Some(state) = read_project_state(&state_path)? else {
        return Err(fail(
            format!("Project has no saved base version. Run pull {slug} to compare it with R2 before pushing."),
            6,
        ));
    };
    let original = fs::read(&document).map_err(|e| cannot(os_error(&e, Some(&document))))?;
    let text = std::str::from_utf8(&original).map_err(|e| cannot(decode_error(&original, &e)))?;
    let data = without_path(text).into_bytes();
    let etag = state["etag"].as_str().unwrap_or_default();
    let headers = [
        ("If-Match", etag),
        ("Content-Type", "text/markdown; charset=utf-8"),
    ];
    let r = api(
        home,
        "PUT",
        &format!("/api/projects/{slug}.md"),
        Some(&data),
        &[200, 412],
        &headers,
    )?;
    if r.status == 412 {
        return Err(fail(
            format!("Project changed in R2. Local edits were kept. Run pull {slug} to compare and merge before pushing."),
            6,
        ));
    }
    project_files(home, slug)?;
    save_project_state(&state_path, r.header("ETag"), &data)?;
    if data != original
        && fs::read(&document).map_err(|e| cannot(os_error(&e, Some(&document))))? == original
    {
        write_atomic(&document, &data).map_err(|e| cannot(os_error(&e, Some(&document))))?;
    }
    Ok(())
}

/// The board change that copies the spec Goal onto the job's row, or drops the row's
/// goal when the spec has none, and whether anything changed. Leaves job.updated alone.
fn goal_change(
    text: Option<&str>,
    slug: &str,
    job_id: &str,
    goal: Option<&str>,
) -> Res<(Option<String>, bool)> {
    let mut data = load_board(text)?;
    let job = data["jobs"]
        .as_array_mut()
        .and_then(|jobs| {
            jobs.iter_mut()
                .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
        })
        .and_then(Value::as_object_mut);
    let Some(job) = job else {
        return Ok((None, false));
    };
    let wanted = goal.map_or(Value::Null, Value::from);
    if job.get("project").and_then(Value::as_str) != Some(slug)
        || job.get("goal").unwrap_or(&Value::Null) == &wanted
    {
        return Ok((None, false));
    }
    if goal.is_none() {
        job.shift_remove("goal");
    } else {
        job.insert("goal".into(), wanted);
    }
    data["updated"] = Value::from(now());
    Ok((Some(dump_board(&data)), true))
}

fn record_goal(
    home: &Path,
    slug: &str,
    job_id: &str,
    goal: Option<String>,
    out: &mut dyn Write,
) -> Res<()> {
    if cas_job(home, job_id, |text| {
        goal_change(text, slug, job_id, goal.as_deref())
    })? {
        writeln!(
            out,
            "{}",
            if goal.is_some() {
                "recorded the spec Goal on the board"
            } else {
                "cleared the board goal: spec.md has no Goal section"
            }
        )
        .ok();
    }
    Ok(())
}

/// The board with decision.md's verdict and decider stamped on the job's row, or the row's decision
/// dropped when the file has no verdict line, and whether anything changed. Leaves job.updated alone.
fn decision_change(
    text: Option<&str>,
    slug: &str,
    job_id: &str,
    decision: Option<&Value>,
) -> Res<(Option<String>, bool)> {
    let mut data = load_board(text)?;
    let job = data["jobs"]
        .as_array_mut()
        .and_then(|jobs| {
            jobs.iter_mut()
                .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
        })
        .and_then(Value::as_object_mut);
    let Some(job) = job else {
        return Ok((None, false));
    };
    if job.get("project").and_then(Value::as_str) != Some(slug) {
        return Ok((None, false));
    }
    let stored = job.get("decision").filter(|s| s.is_object());
    match decision {
        None if job.get("decision").is_none() => return Ok((None, false)),
        None => {
            job.shift_remove("decision");
        }
        Some(d)
            if stored.is_some_and(|s| {
                s.get("verdict") == d.get("verdict") && s.get("decider") == d.get("decider")
            }) =>
        {
            return Ok((None, false))
        }
        Some(d) => {
            let mut stamped = d.clone();
            stamped["at"] = Value::from(now());
            job.insert("decision".into(), stamped);
        }
    }
    data["updated"] = Value::from(now());
    Ok((Some(dump_board(&data)), true))
}

fn record_decision(
    home: &Path,
    slug: &str,
    job_id: &str,
    decision: Option<Value>,
    out: &mut dyn Write,
) -> Res<()> {
    if cas_job(home, job_id, |text| {
        decision_change(text, slug, job_id, decision.as_ref())
    })? {
        match &decision {
            Some(d) => writeln!(
                out,
                "recorded the decision.md verdict on the board: {}, decided by {}",
                py_str(d.get("verdict")),
                py_str(d.get("decider"))
            )
            .ok(),
            None => writeln!(
                out,
                "cleared the board decision: decision.md has no verdict line"
            )
            .ok(),
        };
    }
    Ok(())
}

pub(crate) fn push_target(target: &str) -> Res<()> {
    let (home, slug, job_id) = r2_target(target, false)?;
    if job_id.is_empty() {
        push_project(&home, &slug)?;
        println!("pushed projects/{slug}.md");
        return Ok(());
    }
    // The daemon pushes each change itself, so with one running a folder that matches its
    // last sync has nothing to send.
    let folder = safe_job_folder(&home, &slug, &job_id)?;
    if crate::commands::daemon::running(&home) == Some(true) && locally_synced(&folder) {
        println!(
            "pushed 0 files: the daemon already synced {slug}/{job_id}; run pull for R2 changes"
        );
        return Ok(());
    }
    push_job(&home, &slug, &job_id, &mut io::stdout()).map(|_| ())
}

/// True when every job file in folder matches its last sync, with no conflict copy waiting and
/// no board Goal still to record: a push would upload nothing. Reads no network.
pub(crate) fn locally_synced(folder: &Path) -> bool {
    let path = folder.join(".sync.json");
    let manifest = match path.exists().then(|| read_text(&path).map(|t| loads(&t))) {
        None => Manifest::new(),
        Some(Ok(Ok(Value::Object(m)))) => m,
        Some(_) => return false,
    };
    if folder.join(".goal-pending").exists() || folder.join(".decision-pending").exists() {
        return false;
    }
    let Ok(files) = walk(folder) else {
        return false;
    };
    files.into_iter().all(|(rel, path)| {
        if rel.ends_with(".remote") {
            return false;
        }
        if !JOB_REL.is_full(&rel) || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
            return true;
        }
        let stored = manifest.get(&rel).and_then(|e| e.get("sha256"));
        local_bytes(&path).is_some_and(|data| stored == Some(&Value::from(sha(&data))))
    })
}

/// The job's sync lock: an exclusive lock on the job folder itself, held while a push or pull
/// reads and rewrites the folder and its manifest, so the daemon and a command never interleave
/// on one job. It leaves no file behind. None when the folder doesn't exist yet, so there is
/// nothing local to race on. None on Windows too: std can't open a folder as a file there, and
/// the daemon runs job sync only on Unix, so no second writer exists to exclude.
pub(crate) fn job_lock(home: &Path, slug: &str, job_id: &str) -> Res<Option<fs::File>> {
    let folder = safe_job_folder(home, slug, job_id)?;
    if cfg!(windows) || !folder.is_dir() {
        return Ok(None);
    }
    let file = fs::File::open(&folder).map_err(|e| os_fail(e, &folder))?;
    file.lock().map_err(|e| os_fail(e, &folder))?;
    Ok(Some(file))
}

/// Why a job file must not be uploaded, or None. Text files are checked against NOTE_SECRETS,
/// and a pattern that can't finish reading the text refuses it too. Images are not text.
fn secret_refusal(rel: &str, data: &[u8]) -> Option<String> {
    if [".png", ".jpg", ".jpeg", ".gif", ".webp"]
        .iter()
        .any(|ext| rel.ends_with(ext))
    {
        return None;
    }
    let text = String::from_utf8_lossy(data);
    // NOTE_SECRETS' patterns, with two swapped for job files, which quote them in specs and
    // reviews. AWS_KEY lets through the documentation's example keys. NOTE_SECRETS' last pattern
    // matches the Access secret's bare name; ACCESS_SECRET needs a value after it. A private key
    // header alone is still refused.
    [
        &NOTE_SECRETS[0],
        &NOTE_SECRETS[1],
        &NOTE_SECRETS[2],
        &AWS_KEY,
        &NOTE_SECRETS[4],
        &NOTE_SECRETS[5],
        &NOTE_SECRETS[6],
        &ACCESS_SECRET,
    ]
    .iter()
    .find_map(|p| match p.search_or_err(&text) {
        Ok(None) => None,
        Ok(Some(_)) => Some("it looks like it holds a secret".to_string()),
        Err(reason) => Some(reason),
    })
}

/// The archived ESCALATE that R2 has never seen while its decision.md is still the older verdict last
/// synced here, as (path in the job folder, bytes).
fn unsent_escalation(
    folder: &Path,
    manifest: &Manifest,
    remote: &BTreeMap<String, String>,
) -> Res<Option<(String, Vec<u8>)>> {
    let (Some(entry), Some(tag)) = (manifest.get("decision.md"), remote.get("decision.md")) else {
        return Ok(None);
    };
    if entry["etag"] != tag.as_str()
        || entry.get(PRE_PULL).is_some()
        || folder.join("decision.md").exists()
    {
        return Ok(None);
    }
    let Some(rel) = archived_escalation(folder).map_err(|e| os_fail(e, folder))? else {
        return Ok(None);
    };
    if manifest.contains_key(&rel) {
        return Ok(None);
    }
    let path = folder.join(&rel);
    let data = fs::read(&path).map_err(|e| os_fail(e, &path))?;
    Ok((entry["sha256"] != sha(&data)).then_some((rel, data)))
}

/// Pushes one job's changed files, writing what `factory push` prints to out. Returns the files
/// it uploaded, or exit 6 with each conflict's R2 copy saved beside its file, or naming each file
/// it refused because it looks like it holds a secret.
pub(crate) fn push_job(
    home: &Path,
    slug: &str,
    job_id: &str,
    out: &mut dyn Write,
) -> Res<Vec<String>> {
    let _lock = job_lock(home, slug, job_id)?;
    let (folder, mut manifest, remote) = sync_state(home, slug, job_id)?;
    let goal_pending = folder.join(".goal-pending");
    let decision_pending = folder.join(".decision-pending");
    let (mut pushed, mut conflicts, mut refused, mut spec_stale) =
        (Vec::new(), Vec::new(), Vec::new(), false);
    // It goes up as decision.md before its round-N/ copy does, so no host can pull that copy beside
    // the older verdict. The loop below reports one that holds a secret.
    if let Some((rel, data)) = unsent_escalation(&folder, &manifest, &remote)?
        .filter(|(rel, data)| secret_refusal(rel, data).is_none())
    {
        // An automatic pull brought the verdict this replaces, so no session here has read it.
        if manifest["decision.md"].get("base").is_some() {
            let (body, _) = fetch(home, slug, job_id, "decision.md")?;
            let round = rel.split('/').next().unwrap_or_default();
            let beside = format!("{round}/decision.md");
            // A push that failed after this step already kept it.
            let kept = (1..)
                .map(|n| conflict_rel(&beside, n))
                .take_while(|copy| folder.join(copy).exists())
                .find(|copy| local_bytes(&folder.join(copy)).as_ref() == Some(&body));
            let copy = match kept {
                Some(copy) => copy,
                None => save_conflict_copy(&folder, &beside, &body)?,
            };
            writeln!(out, "decision.md: kept R2's copy as {copy}").ok();
        }
        let r = api(
            home,
            "PUT",
            &format!("/api/jobs/{slug}/{job_id}/decision.md"),
            Some(&data),
            &[200, 412],
            &[("If-Match", &remote["decision.md"])],
        )?;
        // A 412 means another host just pushed a newer decision, and that one counts.
        if r.status == 200 {
            write_atomic(&decision_pending, b"").map_err(|e| os_fail(e, &decision_pending))?;
            manifest.insert(
                "decision.md".into(),
                json!({"etag": reply_etag(&r)?, "sha256": sha(&data)}),
            );
            save_manifest(&folder, &manifest)?;
            writeln!(out, "decision.md: uploaded the ESCALATE in {rel}").ok();
            pushed.push("decision.md".to_string());
        } else {
            writeln!(out, "decision.md: remote newer, run pull").ok();
        }
    }
    // Skip symlinks, so a stray link can't upload a file from outside the job folder.
    let rels = walk(&folder)
        .map_err(|e| os_fail(e, &folder))?
        .into_iter()
        .filter(|(rel, p)| {
            fs::symlink_metadata(p).is_ok_and(|m| m.is_file()) && JOB_REL.is_full(rel)
        });
    for (rel, path) in rels {
        let data = fs::read(&path).map_err(|e| os_fail(e, &path))?;
        let entry = manifest.get(&rel).filter(|e| truthy(Some(*e))).cloned();
        let copy = dot_remote(&path);
        if conflict_waits(&copy, Some(&data)).map_err(|e| os_fail(e, &copy))? {
            conflicts.push(rel);
            continue;
        }
        if let Some(entry) = &entry {
            let Some(tag) = remote.get(&rel) else {
                writeln!(out, "{rel}: deleted in R2, not uploaded again").ok();
                continue;
            };
            let digest = Value::from(sha(&data));
            // The bytes a pull cut short before its write meant to replace hold no edit, and R2
            // has newer ones: uploading them would only make a conflict the pull can't heal.
            if entry.get("sha256") == Some(&digest) || entry.get(PRE_PULL) == Some(&digest) {
                if entry.get("etag") != Some(&Value::from(tag.as_str()))
                    || entry.get(PRE_PULL) == Some(&digest)
                {
                    writeln!(out, "{rel}: remote newer, run pull").ok();
                    spec_stale = spec_stale || rel == "spec.md";
                }
                continue;
            }
        } else if remote.contains_key(&rel) {
            // First push after upgrading: adopt R2's copy if it matches.
            if reconcile(
                home,
                slug,
                job_id,
                &folder,
                &mut manifest,
                &rel,
                Some(&data),
            )? {
                conflicts.push(rel);
            }
            continue;
        }
        // Checked before every upload: the daemon pushes seconds after a write, so a draft with a
        // secret in it would otherwise reach R2 before anyone could remove it.
        if let Some(reason) = secret_refusal(&rel, &data) {
            writeln!(out, "{rel}: not uploaded: {reason}").ok();
            refused.push(rel);
            continue;
        }
        // An automatic pull refreshed the file but left its base: the version a session last took
        // deliberately, with pull or push. Conditioning on that base means a write made from what
        // the session read before the pull meets a 412, as it would with no daemon.
        let base = entry.as_ref().and_then(|e| e.get("base"));
        let cond = match (&entry, base) {
            (_, Some(Value::Null)) => ("If-None-Match", "*".to_string()),
            (_, Some(Value::String(etag))) => ("If-Match", etag.clone()),
            (Some(entry), _) => match entry.get("etag").and_then(Value::as_str) {
                Some(etag) => ("If-Match", etag.to_string()),
                None => {
                    return Err(fail(
                        format!("the sync manifest entry for {rel} has no etag"),
                        1,
                    ))
                }
            },
            (None, _) => ("If-None-Match", "*".to_string()),
        };
        let r = api(
            home,
            "PUT",
            &format!("/api/jobs/{slug}/{job_id}/{rel}"),
            Some(&data),
            &[200, 412],
            &[(cond.0, &cond.1)],
        )?;
        if r.status == 412 {
            if reconcile(
                home,
                slug,
                job_id,
                &folder,
                &mut manifest,
                &rel,
                Some(&data),
            )? {
                conflicts.push(rel);
            }
            continue;
        }
        manifest.insert(
            rel.clone(),
            json!({"etag": reply_etag(&r)?, "sha256": sha(&data)}),
        );
        pushed.push(rel.clone());
        // Marked at once, so a later file's failure still leaves the board write due.
        for (name, marker) in [
            ("spec.md", &goal_pending),
            ("decision.md", &decision_pending),
        ] {
            if rel == name {
                write_atomic(marker, b"").map_err(|e| os_fail(e, marker))?;
            }
        }
    }
    let pending = goal_pending;
    let goal_due = pending.exists();
    save_manifest(&folder, &manifest)?;
    writeln!(out, "pushed {} files", pushed.len()).ok();
    let spec = folder.join("spec.md");
    // A refused spec keeps .goal-pending, so its Goal goes up once the secret is gone.
    if goal_due
        && spec.exists()
        && !conflicts.iter().any(|c| c == "spec.md")
        && !refused.iter().any(|r| r == "spec.md")
        && !spec_stale
    {
        let text = read_text(&spec).map_err(|e| os_fail(e, &spec))?;
        record_goal(home, slug, job_id, spec_goal(&text), out)?;
        match fs::remove_file(&pending) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(os_fail(e, &pending)),
            _ => {}
        }
    }
    let mut path = folder.join("decision.md");
    if decision_pending.exists() && !path.exists() {
        // The marker can outlive the decision it was set for, so R2 must still hold this one.
        let held = manifest.get("decision.md").filter(|entry| {
            pushed.iter().any(|rel| rel == "decision.md")
                || remote
                    .get("decision.md")
                    .is_some_and(|tag| entry["etag"] == tag.as_str())
        });
        let archived = archived_escalation(&folder).map_err(|e| os_fail(e, &folder))?;
        if let (Some(entry), Some(rel)) = (held, archived) {
            let copy = folder.join(rel);
            let data = fs::read(&copy).map_err(|e| os_fail(e, &copy))?;
            if entry["sha256"] == sha(&data) {
                path = copy;
            }
        }
    }
    if decision_pending.exists() && path.exists() && !conflicts.iter().any(|c| c == "decision.md") {
        let text = read_text(&path).map_err(|e| os_fail(e, &path))?;
        record_decision(home, slug, job_id, decision_verdict(&text), out)?;
        match fs::remove_file(&decision_pending) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(os_fail(e, &decision_pending))
            }
            _ => {}
        }
    }
    if !conflicts.is_empty() {
        return Err(conflict_exit(&conflicts));
    }
    if !refused.is_empty() {
        return Err(fail(
            if refused.len() == 1 {
                format!(
                    "refused {}: it looks like it holds a secret and was not uploaded. Remove the secret, then push again",
                    refused[0]
                )
            } else {
                format!(
                    "refused {}: they look like they hold secrets and were not uploaded. Remove the secrets, then push again",
                    refused.join(", ")
                )
            },
            6,
        ));
    }
    Ok(pushed)
}

pub fn push(call: &Call) -> Res<()> {
    push_target(&call.args[0])
}

#[cfg(test)]
thread_local! {
    /// Runs in a pull between saving a file's new entry and replacing the file, where a test lands
    /// a session's edit.
    pub(crate) static BEFORE_REPLACE: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    /// Runs in a pull right after the rename, where a test kills the pull by panicking.
    pub(crate) static AFTER_RENAME: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

/// Download what changed in R2 and keep local edits. (summary line, conflicted files).
pub(crate) fn pull_job(home: &Path, slug: &str, job_id: &str) -> Res<(String, Vec<String>)> {
    pull_job_files(home, slug, job_id, false).map(|(line, conflicts, _)| (line, conflicts))
}

/// `pull_job`, also returning the files it downloaded. An automatic pull (the daemon's) records
/// each replaced or created file's `base`: the ETag its manifest entry had before, or null when
/// there was none. Push conditions on the base, so a session that read the old copy and writes it
/// back blind gets a 412 and keeps both copies. A deliberate pull clears the base of each file it
/// leaves matching R2, since the session took R2's version; a file edited here keeps its base.
/// Until R2's bytes are written beside a replaced file, ready to rename, its entry also holds
/// `pre_pull_sha256`, the hash of the bytes being replaced, so a pull cut short before then is
/// finished by the next one. For a file missing here it is null and stays until the rename.
pub(crate) fn pull_job_files(
    home: &Path,
    slug: &str,
    job_id: &str,
    auto: bool,
) -> Res<(String, Vec<String>, Vec<String>)> {
    pull_files(home, slug, job_id, auto, None)
}

/// The daemon's pull of answers.md alone, for a job a live session here holds.
pub(crate) fn pull_answers(
    home: &Path,
    slug: &str,
    job_id: &str,
) -> Res<(String, Vec<String>, Vec<String>)> {
    pull_files(home, slug, job_id, true, Some("answers.md"))
}

/// `pull_job_files`, limited to the file named `only` when one is given.
fn pull_files(
    home: &Path,
    slug: &str,
    job_id: &str,
    auto: bool,
    only: Option<&str>,
) -> Res<(String, Vec<String>, Vec<String>)> {
    let _lock = job_lock(home, slug, job_id)?;
    let (folder, mut manifest, mut remote) = sync_state(home, slug, job_id)?;
    if let Some(name) = only {
        remote.retain(|rel, _| rel == name);
    }
    let (mut got, mut unpushed, mut conflicts) = (Vec::new(), Vec::new(), Vec::new());
    let mut archived = false;
    for (rel, tag) in &remote {
        let path = folder.join(rel);
        let data = local_bytes(&path);
        let entry = manifest.get(rel).filter(|e| truthy(Some(*e))).cloned();
        let tag_value = Value::from(tag.as_str());
        let stored = |key: &str| entry.as_ref().and_then(|e| e.get(key));
        let digest = data.as_deref().map(|d| Value::from(sha(d)));
        let matches = |key: &str| digest.is_some() && stored(key) == digest.as_ref();
        let copy = dot_remote(&path);
        if conflict_waits(&copy, data.as_deref()).map_err(|e| os_fail(e, &copy))? {
            // Still unmerged. Refresh the saved copy if R2 moved again.
            if stored("etag") != Some(&tag_value) {
                reconcile(
                    home,
                    slug,
                    job_id,
                    &folder,
                    &mut manifest,
                    rel,
                    data.as_deref(),
                )?;
            }
            // A merge may go back to the bytes an earlier pull meant to replace; they are an edit.
            if let Some(Value::Object(e)) = manifest.get_mut(rel) {
                e.shift_remove(PRE_PULL);
            }
            conflicts.push(rel.clone());
        } else if data.is_none() || matches("sha256") || matches(PRE_PULL) {
            // The approver's prompt moved it to round-N/. Bringing the same copy back would undo that.
            if rel == "decision.md"
                && only.is_none()
                && data.is_none()
                && stored("etag") == Some(&tag_value)
                && stored(PRE_PULL).is_none()
                && !archived_decisions(&folder)
                    .map_err(|e| os_fail(e, &folder))?
                    .is_empty()
            {
                archived = true;
                continue;
            }
            // The local bytes are the last sync's, or the ones a pull cut short before its write
            // meant to replace: either way they hold no edit, so R2's copy may replace them.
            if matches("sha256") && stored("etag") == Some(&tag_value) {
                if let Some(Value::Object(e)) = manifest.get_mut(rel) {
                    e.shift_remove(PRE_PULL);
                    if !auto {
                        e.shift_remove("base");
                    }
                }
                continue;
            }
            let (body, fetched) = fetch(home, slug, job_id, rel)?;
            // R2 holds nothing newer than the last sync, so writing its copy would only clear the
            // escalation archived here.
            if rel == "decision.md"
                && data.is_none()
                && stored("etag") == fetched.get("etag")
                && stored(PRE_PULL).is_none()
                && !says_escalate(&String::from_utf8_lossy(&body))
            {
                if let Some(escalation) =
                    archived_escalation(&folder).map_err(|e| os_fail(e, &folder))?
                {
                    return Err(fail(
                        format!("refused decision.md: R2's copy would replace the ESCALATE in {escalation}. That escalation counts until the approver writes a new decision.md. Nothing was written."),
                        6,
                    ));
                }
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| os_fail(e, parent))?;
            }
            // The entry claims R2's ETag before the bytes are here, so it is saved with a base: the
            // ETag the local bytes came from, or null when there were none. A write that fails or
            // is cut short leaves the old bytes under that base, and a push conditions on it and
            // meets a 412. Saving after the write instead would leave R2's bytes under the old
            // entry, which the next reconcile adopts with no base. A file deleted here takes its
            // entry's ETag too, so an edit after the restore pushes unless R2 moved. The hash of
            // the bytes being replaced goes with it, so a retry knows them as unedited.
            let base = match stored("base") {
                Some(base) => base.clone(),
                None => stored("etag").cloned().unwrap_or(Value::Null),
            };
            let mut entry = fetched.clone();
            entry["base"] = base;
            entry[PRE_PULL] = digest.clone().unwrap_or(Value::Null);
            manifest.insert(rel.clone(), entry);
            save_manifest(&folder, &manifest)?;
            #[cfg(test)]
            if let Some(edit) = BEFORE_REPLACE.get() {
                edit(&path);
            }
            let tmp = write_temp(&path, &body).map_err(|e| os_fail(e, &path))?;
            // Read again with R2's bytes ready to rename, as late as possible. A file written here
            // since the fetch is kept, and R2's copy goes beside it instead, as reconcile does;
            // the .remote holds push back until a person merges it. Only a write that lands
            // between this read and the rename is still replaced.
            let edited = local_bytes(&path) != data;
            // The old hash goes before the rename, so it never sits beside the bytes that replace
            // the old ones: a person may revert or merge back to those very bytes, and a later
            // push or pull must not take them as unedited. The base stays, so a kill on either
            // side of the rename leaves an edit to meet a 412. A kill between this save and the
            // rename only costs the heal: the old bytes then push as an edit and meet a 412.
            // A file missing here has no bytes to mistake, so its null stays until the rename: a
            // decision.md without it would read as archived, and R2's newer one would never land.
            if data.is_some() {
                if let Some(Value::Object(e)) = manifest.get_mut(rel) {
                    e.shift_remove(PRE_PULL);
                }
                save_manifest(&folder, &manifest).inspect_err(|_| {
                    let _ = fs::remove_file(&tmp);
                })?;
            }
            let target = if edited {
                dot_remote(&path)
            } else {
                path.clone()
            };
            fs::rename(&tmp, &target).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                os_fail(e, &target)
            })?;
            #[cfg(test)]
            if let Some(kill) = AFTER_RENAME.get() {
                kill(&path);
            }
            if edited {
                manifest.insert(rel.clone(), fetched);
                save_manifest(&folder, &manifest)?;
                conflicts.push(rel.clone());
                continue;
            }
            // A deliberate pull took R2's version, so once the bytes are here the base goes.
            if data.is_none() || !auto {
                if let Some(Value::Object(e)) = manifest.get_mut(rel) {
                    e.shift_remove(PRE_PULL);
                    if !auto {
                        e.shift_remove("base");
                    }
                }
                save_manifest(&folder, &manifest)?;
            }
            got.push(rel.clone());
        } else if entry.is_some() && stored("etag") == Some(&tag_value) {
            unpushed.push(rel.clone());
        } else if reconcile(
            home,
            slug,
            job_id,
            &folder,
            &mut manifest,
            rel,
            data.as_deref(),
        )? {
            conflicts.push(rel.clone());
        }
    }
    save_manifest(&folder, &manifest)?;
    let mut line = format!("pulled {} files", got.len());
    if !unpushed.is_empty() {
        line += &format!(", unpushed: {}", unpushed.join(", "));
    }
    if !conflicts.is_empty() {
        line += &format!(", conflict: {}", conflicts.join(", "));
    }
    // The daemon logs what follows the first comma, and would repeat these on every row change.
    if let Some(name) = only.filter(|_| remote.is_empty() && !auto) {
        line += &format!(", not in R2: {name}");
    }
    if archived && !auto {
        line += &match archived_escalation(&folder).map_err(|e| os_fail(e, &folder))? {
            Some(path) => format!(", skipped: decision.md ({path} says ESCALATE and counts until the approver writes a new decision.md)"),
            None => format!(", skipped: decision.md (the decision in round-N/ counts; factory pull {slug}/{job_id} decision.md would replace it with R2's older copy)"),
        };
    }
    Ok((line, conflicts, got))
}

/// The nth conflict copy's name for rel, in rel's own folder: `conflict-<name>`, then
/// `conflict-2-<name>`, or `conflict.walkthrough.html` for the spec's walkthrough, so every
/// copy keeps a name job sync uploads.
fn conflict_rel(rel: &str, n: usize) -> String {
    let (dir, name) = match rel.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name),
        None => (String::new(), rel),
    };
    let num = if n == 1 {
        String::new()
    } else {
        format!("-{n}")
    };
    if name == "walkthrough.html" {
        format!("{dir}conflict{num}.walkthrough.html")
    } else {
        format!("{dir}conflict{num}-{name}")
    }
}

/// Saves data as rel's first free conflict copy and returns the copy's rel. Never overwrites.
fn save_conflict_copy(folder: &Path, rel: &str, data: &[u8]) -> Res<String> {
    for n in 1.. {
        let copy = conflict_rel(rel, n);
        debug_assert!(JOB_REL.is_full(&copy), "{copy} would not sync");
        let path = folder.join(&copy);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(data).map_err(|e| os_fail(e, &path))?;
                return Ok(copy);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(os_fail(e, &path)),
        }
    }
    unreachable!()
}

/// Copies rel's `.remote` to the first free conflict copy beside it and returns the copy's rel.
/// The copy is a job file, so R2's version uploads with the next push, and the `.remote` can then
/// be settled without losing it. Never overwrites.
fn keep_remote_in(home: &Path, slug: &str, job_id: &str, rel: &str) -> Res<String> {
    if !JOB_REL.is_full(rel) {
        return Err(fail(format!("{} is not a job file", repr(rel)), 2));
    }
    let folder = safe_job_folder(home, slug, job_id)?;
    let remote = dot_remote(&folder.join(rel));
    let data = match fs::read(&remote) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(fail(format!("{rel}.remote does not exist"), 4))
        }
        read => read.map_err(|e| os_fail(e, &remote))?,
    };
    save_conflict_copy(&folder, rel, &data)
}

/// `keep-remote <project>/<id> <file>`: prints the conflict copy it made of `<file>.remote`.
pub fn keep_remote(call: &Call) -> Res<()> {
    let (home, slug, job_id) = r2_target(&call.args[0], true)?;
    let copy = keep_remote_in(&home, &slug, &job_id, &call.args[1])?;
    let folder = home.join("jobs").join(&slug).join(&job_id);
    println!("{}", folder.join(copy).display());
    Ok(())
}

pub fn pull(call: &Call) -> Res<()> {
    let only = call.args.get(1).map(String::as_str);
    let (home, slug, job_id) = r2_target(&call.args[0], only.is_some())?;
    if let Some(rel) = only.filter(|rel| !JOB_REL.is_full(rel)) {
        return Err(fail(format!("{} is not a job file", repr(rel)), 2));
    }
    if job_id.is_empty() {
        let dirty = pull_project(&home, &slug)?;
        if dirty {
            println!("project {slug} has unpushed local edits");
        } else {
            println!("pulled project {slug}");
        }
        return Ok(());
    }
    let (line, conflicts, _) = pull_files(&home, &slug, &job_id, false, only)?;
    println!("{line}");
    if !conflicts.is_empty() {
        return Err(conflict_exit(&conflicts));
    }
    Ok(())
}

/// Pull every active job of one project, or of every project. It skips merged and
/// closed jobs, whose files no longer change. pull <project>/<id> fetches one finished job.
pub fn sync(call: &Call) -> Res<()> {
    let slug = call.args.first().filter(|s| !s.is_empty());
    if let Some(slug) = slug {
        r2_target(slug, false)?;
    }
    let home = factory_home()?;
    let mut conflicted = Vec::new();
    let board = read_board(&home)?;
    for j in board["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|j| j.is_object())
    {
        // Stubs and ideas have no job files, and merged or closed jobs no longer change.
        let skip = match j.get("stage") {
            None | Some(Value::Null) => true,
            Some(Value::String(s)) => s == IDEA || TERMINAL.contains(&s.as_str()),
            Some(_) => false,
        };
        if skip || slug.is_some_and(|s| j.get("project").and_then(Value::as_str) != Some(s)) {
            continue;
        }
        let (_, project, job_id) = r2_target(
            &format!("{}/{}", py_str(j.get("project")), py_str(j.get("id"))),
            true,
        )?;
        let (line, conflicts) = pull_job(&home, &project, &job_id)?;
        println!("{project}/{job_id}: {line}");
        conflicted.extend(
            conflicts
                .iter()
                .map(|rel| format!("{project}/{job_id}/{rel}")),
        );
    }
    if !conflicted.is_empty() {
        return Err(conflict_exit(&conflicted));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::decision_archive::decision_in_force;
    use crate::shared::fs::temp_dir;
    use crate::shared::http::tests::home_for;

    fn job_home(name: &str, origin: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let home = home_for(name, origin);
        let folder = home.join("jobs/alpha/042-sample-export");
        fs::create_dir_all(&folder).unwrap();
        for (rel, data) in files {
            fs::write(folder.join(rel), data).unwrap();
        }
        home
    }

    fn push_with_home(home: &Path, target: &str) -> Res<()> {
        let _lock = crate::shared::test_env_lock();
        let old = std::env::var_os("FACTORY_HOME");
        std::env::set_var("FACTORY_HOME", home);
        let result = push_target(target);
        match old {
            Some(v) => std::env::set_var("FACTORY_HOME", v),
            None => std::env::remove_var("FACTORY_HOME"),
        }
        result
    }

    /// A job whose pushed APPROVE was rewritten as ESCALATE, then archived in round-1/. R2 lists
    /// decision.md with this ETag and serves `body`. `extra` joins its manifest entry.
    fn archived_home(name: &str, etag: &'static str, body: &'static str, extra: Value) -> PathBuf {
        let list = json!([{"name": "decision.md", "etag": etag}]).to_string();
        let list: &'static str = Box::leak(list.into_boxed_str());
        let (origin, _) = crate::shared::http::tests::serve(vec![
            (200, list, vec![]),
            (200, body, vec![("ETag", etag)]),
            (200, list, vec![]),
            (200, body, vec![("ETag", etag)]),
        ]);
        let home = job_home(name, &origin, &[("decision.md", b"APPROVE\n")]);
        let folder = home.join("jobs/alpha/042-sample-export");
        let mut entry = json!({"etag": "\"d1\"", "sha256": sha(b"APPROVE\n")});
        entry
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let manifest = json!({"decision.md": entry}).to_string();
        fs::write(folder.join(".sync.json"), manifest).unwrap();
        fs::write(folder.join("decision.md"), "ESCALATE\n").unwrap();
        fs::create_dir(folder.join("round-1")).unwrap();
        fs::rename(
            folder.join("decision.md"),
            folder.join("round-1/decision.md"),
        )
        .unwrap();
        home
    }

    #[test]
    fn pull_leaves_an_archived_decision() {
        let home = archived_home("sync-pull-archived", "\"d1\"", "APPROVE\n", json!({}));
        let folder = home.join("jobs/alpha/042-sample-export");
        let (line, _) = pull_job(&home, "alpha", "042-sample-export").unwrap();
        assert!(!folder.join("decision.md").exists(), "{line}");
        let in_force = decision_in_force(&folder).unwrap().unwrap();
        assert_eq!(in_force, folder.join("round-1/decision.md"));
        assert_eq!(read_text(&in_force).unwrap(), "ESCALATE\n");
        assert_eq!(line, "pulled 0 files, skipped: decision.md (round-1/decision.md says ESCALATE and counts until the approver writes a new decision.md)");
        fs::remove_dir_all(home).unwrap();

        let home = archived_home(
            "sync-pull-archived-changes",
            "\"d1\"",
            "APPROVE\n",
            json!({}),
        );
        let folder = home.join("jobs/alpha/042-sample-export");
        fs::write(folder.join("round-1/decision.md"), "CHANGES\n").unwrap();
        let (line, _) = pull_job(&home, "alpha", "042-sample-export").unwrap();
        assert_eq!(line, "pulled 0 files, skipped: decision.md (the decision in round-N/ counts; factory pull alpha/042-sample-export decision.md would replace it with R2's older copy)");
        fs::remove_dir_all(home).unwrap();
    }

    /// Pulls an archived_home job and returns the summary line and the decision.md that came back.
    fn pulled_decision(home: &Path, only: Option<&str>) -> (String, String) {
        let (line, _, _) = pull_files(home, "alpha", "042-sample-export", false, only).unwrap();
        let text = read_text(&home.join("jobs/alpha/042-sample-export/decision.md")).unwrap();
        fs::remove_dir_all(home).unwrap();
        (line, text)
    }

    #[test]
    fn pull_restores_a_named_decision() {
        for (name, archived, etag, body) in [
            ("changes", "CHANGES\n", "\"d1\"", "APPROVE\n"),
            ("newer", "ESCALATE\n", "\"d2\"", "APPROVE again\n"),
            ("escalate", "ESCALATE\n", "\"d1\"", "ESCALATE earlier\n"),
        ] {
            let home = archived_home(&format!("sync-pull-named-{name}"), etag, body, json!({}));
            let round = home.join("jobs/alpha/042-sample-export/round-1");
            fs::write(round.join("decision.md"), archived).unwrap();
            assert_eq!(
                pulled_decision(&home, Some("decision.md")),
                ("pulled 1 files".to_string(), body.to_string()),
                "{name}"
            );
        }
    }

    #[test]
    fn pull_refuses_to_clear_an_archived_escalation() {
        for (name, body) in [
            ("sync-pull-refuse-approve", "APPROVE\n"),
            ("sync-pull-refuse-changes", "CHANGES\n"),
        ] {
            let home = archived_home(name, "\"d1\"", body, json!({}));
            let folder = home.join("jobs/alpha/042-sample-export");
            let manifest = fs::read(folder.join(".sync.json")).unwrap();
            let only = Some("decision.md");
            let e = pull_files(&home, "alpha", "042-sample-export", false, only).unwrap_err();
            assert_eq!(e.code, 6);
            assert_eq!(e.stderr, "refused decision.md: R2's copy would replace the ESCALATE in round-1/decision.md. That escalation counts until the approver writes a new decision.md. Nothing was written.\n");
            assert!(!folder.join("decision.md").exists());
            assert_eq!(fs::read(folder.join(".sync.json")).unwrap(), manifest);
            let in_force = decision_in_force(&folder).unwrap().unwrap();
            assert_eq!(in_force, folder.join("round-1/decision.md"));
            fs::remove_dir_all(home).unwrap();
        }
    }

    /// Replies as a `serve` list needs them, from a text made at run time.
    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    #[test]
    fn archived_escalation_reaches_a_second_host() {
        use crate::shared::http::tests::serve;
        const JOB: &str = "042-sample-export";
        let old = r#"[{"name":"decision.md","etag":"\"d1\""}]"#;
        let board = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha","decision":{"verdict":"APPROVE","decider":"model","at":"x"}}]}"#;
        let (origin, seen) = serve(vec![
            (200, old, vec![]),
            (200, "", vec![("ETag", "\"d2\"")]),
            (200, "", vec![("ETag", "\"r1\"")]),
            (200, board, vec![("ETag", "\"b1\"")]),
            (200, "{}", vec![("ETag", "\"b2\"")]),
        ]);
        let first = archived_home("sync-escalation-first", "\"d1\"", "APPROVE\n", json!({}));
        let config = format!("---\napi_url: {origin}\n---\n");
        fs::write(first.join("config.md"), config).unwrap();
        let mut out = Vec::new();
        push_job(&first, "alpha", JOB, &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "decision.md: uploaded the ESCALATE in round-1/decision.md\npushed 2 files\nrecorded the decision.md verdict on the board: ESCALATE, decided by model\n"
        );
        let folder = first.join("jobs/alpha").join(JOB);
        assert!(!folder.join("decision.md").exists());
        assert!(!folder.join(".decision-pending").exists());
        assert!(locally_synced(&folder));
        let seen = seen.lock().unwrap();
        let puts: Vec<_> = seen[1..3]
            .iter()
            .map(|s| (s.path.as_str(), s.header("If-Match"), s.body.as_slice()))
            .collect();
        let at = "/api/jobs/alpha/042-sample-export";
        assert_eq!(
            puts,
            [
                (
                    &*format!("{at}/decision.md"),
                    Some("\"d1\""),
                    &b"ESCALATE\n"[..]
                ),
                (&*format!("{at}/round-1/decision.md"), None, b"ESCALATE\n"),
            ]
        );

        // A second host that never synced decision.md, then one that holds the older APPROVE.
        let list = r#"[{"name":"decision.md","etag":"\"d2\""},{"name":"round-1/decision.md","etag":"\"r1\""}]"#;
        let root = leak(String::from_utf8(seen[1].body.clone()).unwrap());
        let round = leak(String::from_utf8(seen[2].body.clone()).unwrap());
        for synced in [false, true] {
            let (origin, _) = serve(vec![
                (200, list, vec![]),
                (200, root, vec![("ETag", "\"d2\"")]),
                (200, round, vec![("ETag", "\"r1\"")]),
            ]);
            let files: &[(&str, &[u8])] = if synced {
                &[("decision.md", b"APPROVE\n")]
            } else {
                &[]
            };
            let second = job_home(&format!("sync-escalation-second-{synced}"), &origin, files);
            let folder = second.join("jobs/alpha").join(JOB);
            if synced {
                let entry = json!({"decision.md": {"etag": "\"d1\"", "sha256": sha(b"APPROVE\n")}});
                fs::write(folder.join(".sync.json"), entry.to_string()).unwrap();
            }
            pull_job(&second, "alpha", JOB).unwrap();
            let in_force = decision_in_force(&folder).unwrap().unwrap();
            assert!(says_escalate(&read_text(&in_force).unwrap()));
        }
    }

    #[test]
    fn unsent_escalation_leaves_other_decisions_alone() {
        let home = archived_home("sync-escalation-rules", "\"d1\"", "", json!({}));
        let folder = home.join("jobs/alpha/042-sample-export");
        let round = folder.join("round-1/decision.md");
        let synced = |text: &[u8]| json!({"etag": "\"d1\"", "sha256": sha(text)});
        let sent = |manifest: Value, etag: &str| {
            let remote = [("decision.md".to_string(), etag.to_string())].into();
            unsent_escalation(&folder, manifest.as_object().unwrap(), &remote)
                .unwrap()
                .map(|(rel, _)| rel)
        };
        let old = synced(b"APPROVE\n");
        let due = json!({"decision.md": old});
        assert_eq!(sent(due.clone(), "\"d1\"").unwrap(), "round-1/decision.md");
        assert_eq!(sent(due.clone(), "\"d2\""), None, "R2 has a newer one");
        assert_eq!(sent(json!({}), "\"d1\""), None, "never synced here");
        let same = json!({"decision.md": synced(b"ESCALATE\n")});
        assert_eq!(sent(same, "\"d1\""), None, "R2 has this one");
        let known = json!({"decision.md": old, "round-1/decision.md": synced(b"ESCALATE\n")});
        assert_eq!(sent(known, "\"d1\""), None, "R2 saw the archived copy");
        let mut cut = due.clone();
        cut["decision.md"][PRE_PULL] = Value::Null;
        assert_eq!(sent(cut, "\"d1\""), None, "a pull was cut short");
        fs::write(folder.join("decision.md"), "APPROVE again\n").unwrap();
        assert_eq!(sent(due.clone(), "\"d1\""), None, "a new decision is here");
        fs::remove_file(folder.join("decision.md")).unwrap();
        fs::write(&round, "CHANGES\n").unwrap();
        assert_eq!(sent(due, "\"d1\""), None, "not an ESCALATE");
    }

    #[test]
    fn unsent_escalation_waits_for_a_newer_decision_or_a_secret() {
        use crate::shared::http::tests::serve;
        const JOB: &str = "042-sample-export";
        let list = r#"[{"name":"decision.md","etag":"\"d1\""}]"#;
        let key = format!(
            "ESCALATE\n-----BEGIN {}PRIVATE KEY-----\n{}\n",
            "RSA ",
            "A".repeat(64)
        );
        for secret in [false, true] {
            let mut replies = vec![(200, list, vec![])];
            if !secret {
                replies.push((412, "", vec![]));
                replies.push((200, "", vec![("ETag", "\"r1\"")]));
            }
            let (origin, seen) = serve(replies);
            let home = archived_home(
                &format!("sync-escalation-waits-{secret}"),
                "\"d1\"",
                "",
                json!({}),
            );
            fs::write(
                home.join("config.md"),
                format!("---\napi_url: {origin}\n---\n"),
            )
            .unwrap();
            let folder = home.join("jobs/alpha").join(JOB);
            if secret {
                fs::write(folder.join("round-1/decision.md"), &key).unwrap();
            }
            let mut out = Vec::new();
            let pushed = push_job(&home, "alpha", JOB, &mut out);
            if secret {
                let e = pushed.unwrap_err();
                assert_eq!(e.code, 6);
                assert!(
                    e.stderr.contains("refused round-1/decision.md"),
                    "{}",
                    e.stderr
                );
                assert_eq!(seen.lock().unwrap().len(), 1, "nothing was uploaded");
            } else {
                assert_eq!(pushed.unwrap(), ["round-1/decision.md"]);
                assert_eq!(
                    String::from_utf8(out).unwrap(),
                    "decision.md: remote newer, run pull\npushed 1 files\n"
                );
                assert_eq!(seen.lock().unwrap().len(), 3);
            }
            assert!(!folder.join(".decision-pending").exists());
            let manifest = loads(&read_text(&folder.join(".sync.json")).unwrap()).unwrap();
            assert_eq!(manifest["decision.md"]["etag"], "\"d1\"");
        }
    }

    #[test]
    fn unsent_escalation_keeps_the_verdict_no_session_read() {
        use crate::shared::http::tests::serve;
        const JOB: &str = "042-sample-export";
        let list = r#"[{"name":"decision.md","etag":"\"d1\""}]"#;
        let board = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha"}]}"#;
        let (origin, seen) = serve(vec![
            (200, list, vec![]),
            (200, "APPROVE\n", vec![("ETag", "\"d1\"")]),
            (503, "", vec![]),
            (200, list, vec![]),
            (200, "APPROVE\n", vec![("ETag", "\"d1\"")]),
            (200, "", vec![("ETag", "\"d2\"")]),
            (200, "", vec![("ETag", "\"c1\"")]),
            (200, "", vec![("ETag", "\"r1\"")]),
            (200, board, vec![("ETag", "\"b1\"")]),
            (200, "{}", vec![("ETag", "\"b2\"")]),
        ]);
        let base = json!({"base": "\"d0\""});
        let home = archived_home("sync-escalation-base", "\"d1\"", "", base);
        let config = format!("---\napi_url: {origin}\n---\n");
        fs::write(home.join("config.md"), config).unwrap();
        let folder = home.join("jobs/alpha").join(JOB);
        // An earlier conflict copy keeps its name, and a retry adds no second copy of the verdict.
        fs::write(folder.join("round-1/conflict-decision.md"), "older\n").unwrap();
        let entry = |etag: &str, text: &[u8]| json!({"etag": etag, "sha256": sha(text)});
        let mut manifest = loads(&read_text(&folder.join(".sync.json")).unwrap()).unwrap();
        manifest["round-1/conflict-decision.md"] = entry("\"c0\"", b"older\n");
        fs::write(folder.join(".sync.json"), manifest.to_string()).unwrap();
        push_job(&home, "alpha", JOB, &mut Vec::new()).unwrap_err();
        let mut out = Vec::new();
        let pushed = push_job(&home, "alpha", JOB, &mut out).unwrap();
        assert_eq!(
            pushed,
            [
                "decision.md",
                "round-1/conflict-2-decision.md",
                "round-1/decision.md"
            ]
        );
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.contains("decision.md: kept R2's copy as round-1/conflict-2-decision.md\n"),
            "{out}"
        );
        assert!(!folder.join("round-1/conflict-3-decision.md").exists());
        let seen = seen.lock().unwrap();
        assert_eq!(seen[5].header("If-Match"), Some("\"d1\""));
        assert_eq!(seen[6].body, b"APPROVE\n");
        assert!(locally_synced(&folder));
        let in_force = decision_in_force(&folder).unwrap().unwrap();
        assert!(says_escalate(&read_text(&in_force).unwrap()));
    }

    #[test]
    fn archived_escalation_reaches_the_board_only_while_r2_has_it() {
        use crate::shared::http::tests::serve;
        const JOB: &str = "042-sample-export";
        let d1 = r#"[{"name":"decision.md","etag":"\"d1\""},{"name":"round-1/decision.md","etag":"\"r1\""}]"#;
        let d2 = r#"[{"name":"decision.md","etag":"\"d2\""},{"name":"round-1/decision.md","etag":"\"r1\""}]"#;
        let board = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha"}]}"#;
        // R2 still has the ESCALATE, R2 has a newer decision, R2 has an older verdict.
        for (name, list, synced, written) in [
            ("retry", d1, &b"ESCALATE\n"[..], true),
            ("newer", d2, b"ESCALATE\n", false),
            ("older", d1, b"APPROVE\n", false),
        ] {
            let (origin, seen) = serve(vec![
                (200, list, vec![]),
                (200, board, vec![("ETag", "\"b1\"")]),
                (200, "{}", vec![("ETag", "\"b2\"")]),
            ]);
            let home = archived_home(
                &format!("sync-escalation-board-{name}"),
                "\"d1\"",
                "",
                json!({}),
            );
            let config = format!("---\napi_url: {origin}\n---\n");
            fs::write(home.join("config.md"), config).unwrap();
            let folder = home.join("jobs/alpha").join(JOB);
            let manifest = json!({
                "decision.md": {"etag": "\"d1\"", "sha256": sha(synced)},
                "round-1/decision.md": {"etag": "\"r1\"", "sha256": sha(b"ESCALATE\n")},
            });
            fs::write(folder.join(".sync.json"), manifest.to_string()).unwrap();
            fs::write(folder.join(".decision-pending"), "").unwrap();
            let mut out = Vec::new();
            push_job(&home, "alpha", JOB, &mut out).unwrap();
            let line = if written {
                "recorded the decision.md verdict on the board: ESCALATE, decided by model\n"
            } else {
                ""
            };
            assert_eq!(
                String::from_utf8(out).unwrap(),
                format!("pushed 0 files\n{line}"),
                "{name}"
            );
            assert_eq!(folder.join(".decision-pending").exists(), !written);
            assert_eq!(seen.lock().unwrap().len(), if written { 3 } else { 1 });
        }
    }

    #[test]
    fn pull_names_a_file_r2_does_not_have() {
        let home = archived_home("sync-pull-not-in-r2", "\"d1\"", "APPROVE\n", json!({}));
        let pulled =
            pull_files(&home, "alpha", "042-sample-export", false, Some("ship.md")).unwrap();
        assert_eq!(pulled.0, "pulled 0 files, not in R2: ship.md");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn pull_takes_a_newer_decision() {
        let home = archived_home(
            "sync-pull-newer-decision",
            "\"d2\"",
            "APPROVE again\n",
            json!({}),
        );
        assert_eq!(
            pulled_decision(&home, None),
            ("pulled 1 files".to_string(), "APPROVE again\n".to_string())
        );
    }

    #[test]
    fn pull_finishes_a_cut_short_decision() {
        let cut = json!({"pre_pull_sha256": sha(b"CHANGES\n")});
        let home = archived_home("sync-pull-cut-short", "\"d1\"", "APPROVE\n", cut);
        assert_eq!(
            pulled_decision(&home, None),
            ("pulled 1 files".to_string(), "APPROVE\n".to_string())
        );
    }

    #[test]
    fn pull_finishes_a_decision_whose_rename_failed() {
        for auto in [true, false] {
            let name = format!("sync-pull-rename-failed-{auto}");
            let home = archived_home(&name, "\"d2\"", "ESCALATE again\n", json!({}));
            let folder = home.join("jobs/alpha/042-sample-export");
            let decision = folder.join("decision.md");
            // A folder in the way makes the rename fail.
            BEFORE_REPLACE.set(Some(|path: &Path| fs::create_dir(path).unwrap()));
            let failed = pull_job_files(&home, "alpha", "042-sample-export", auto);
            BEFORE_REPLACE.set(None);
            assert!(failed.is_err());
            fs::remove_dir(&decision).unwrap();
            let (line, _, _) = pull_job_files(&home, "alpha", "042-sample-export", auto).unwrap();
            assert_eq!(line, "pulled 1 files", "auto {auto}");
            assert_eq!(read_text(&decision).unwrap(), "ESCALATE again\n");
            // The marker is gone, so archiving this decision later keeps it archived.
            let manifest = read_text(&folder.join(".sync.json")).unwrap();
            assert!(!manifest.contains(PRE_PULL), "{manifest}");
            fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn auto_pull_leaves_the_archive_quietly() {
        let home = archived_home("sync-pull-auto", "\"d1\"", "APPROVE\n", json!({}));
        let pulled = pull_job_files(&home, "alpha", "042-sample-export", true).unwrap();
        assert_eq!(pulled, ("pulled 0 files".to_string(), vec![], vec![]));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn walk_sorts_by_component() {
        let dir = temp_dir("sync-walk");
        for rel in ["a.md", "Z.md", "round-1.md", "round-1/x.md"] {
            fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
            fs::write(dir.join(rel), "x").unwrap();
        }
        let rels: Vec<String> = walk(&dir)
            .unwrap()
            .into_iter()
            .map(|(rel, _)| rel)
            .collect();
        let first = if cfg!(windows) {
            ["a.md", "Z.md"]
        } else {
            ["Z.md", "a.md"]
        };
        assert_eq!(
            rels,
            [first[0], first[1], "round-1", "round-1/x.md", "round-1.md"]
        );
        assert!(walk(&dir.join("missing")).unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn spec_goal_matches_python() {
        assert_eq!(spec_goal("## Goals\n\nx\n"), None);
        assert_eq!(
            spec_goal("## 1. goal\n\n  A\nb  \n\nc\n").as_deref(),
            Some("A b")
        );
        assert_eq!(
            spec_goal(&format!("## Goal\n{}\n", "é".repeat(400)))
                .unwrap()
                .chars()
                .count(),
            300
        );
        assert_eq!(spec_goal("## Goal\n\n## Scope\n"), None);
    }

    #[test]
    fn without_path_matches_python() {
        assert_eq!(
            without_path("---\r\nrepo: a\r\n  Path : x\r\npath: y\r\n---\r\npath: z\r\n"),
            "---\r\nrepo: a\r\n  Path : x\r\n---\r\npath: z\r\n"
        );
        assert_eq!(without_path("---\npath: x\n"), "---\npath: x\n");
        assert_eq!(
            without_path("x\n---\npath: y\n---\n"),
            "x\n---\npath: y\n---\n"
        );
    }

    #[test]
    fn truthy_and_py_str() {
        for falsy in [
            json!(null),
            json!(false),
            json!(0),
            json!(""),
            json!([]),
            json!({}),
        ] {
            assert!(!truthy(Some(&falsy)));
        }
        assert!(!truthy(None));
        assert!(truthy(Some(&json!({"etag": "\"x\""}))) && truthy(Some(&json!(1))));
        assert_eq!(py_str(None), "None");
        assert_eq!(py_str(Some(&json!(true))), "True");
        assert_eq!(py_str(Some(&json!("sample"))), "sample");
    }

    #[test]
    fn sync_problems_reports_each_reason() {
        let dir = temp_dir("sync-problems");
        for rel in ["a.md", "b.md", "c.md"] {
            fs::write(dir.join(rel), rel).unwrap();
        }
        let mut manifest = Manifest::new();
        manifest.insert("a.md".into(), json!({}));
        manifest.insert(
            "b.md".into(),
            json!({"etag": "\"b1\"", "sha256": sha(b"old")}),
        );
        manifest.insert(
            "c.md".into(),
            json!({"etag": "\"c1\"", "sha256": sha(b"c.md")}),
        );
        let remote: BTreeMap<String, String> =
            [("b.md", "\"b1\""), ("c.md", "\"c2\""), ("d.md", "\"d1\"")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into();
        let mut want = vec![
            "a.md is local-only; the sync manifest has no entry for it",
            "b.md differs from the last sync with R2",
            "c.md is missing from R2 or has a newer ETag there",
            "d.md has no local copy",
        ];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/", dir.join("link.md")).unwrap();
            want.insert(0, "link.md is a symlink or junction");
        }
        assert_eq!(sync_problems(&dir, &manifest, &remote).unwrap(), want);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sync_problems_accepts_an_archived_decision() {
        let dir = temp_dir("sync-archived");
        fs::create_dir_all(dir.join("round-1")).unwrap();
        fs::write(dir.join("round-1/decision.md"), "CHANGES\n").unwrap();
        let round_entry = json!({"etag": "\"r1\"", "sha256": sha(b"CHANGES\n")});
        let problems = |synced: &[u8], etag: &str| {
            let mut manifest = Manifest::new();
            manifest.insert("round-1/decision.md".into(), round_entry.clone());
            manifest.insert(
                "decision.md".into(),
                json!({"etag": "\"d1\"", "sha256": sha(synced)}),
            );
            let remote = [("round-1/decision.md", "\"r1\""), ("decision.md", etag)]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into();
            sync_problems(&dir, &manifest, &remote).unwrap()
        };
        let missing = ["decision.md has no local copy"];
        assert!(problems(b"CHANGES\n", "\"d1\"").is_empty());
        assert_eq!(problems(b"CHANGES\n", "\"d2\""), missing);
        assert_eq!(problems(b"APPROVE\n", "\"d1\""), missing);
    }

    #[cfg(unix)]
    #[test]
    fn sync_state_refuses_symlinked_job_folder() {
        let home = home_for("sync-link", "http://127.0.0.1:9");
        fs::create_dir_all(home.join("jobs/sample")).unwrap();
        fs::create_dir_all(home.join("elsewhere")).unwrap();
        std::os::unix::fs::symlink(home.join("elsewhere"), home.join("jobs/sample/001-test"))
            .unwrap();
        let e = sync_state(&home, "sample", "001-test").unwrap_err();
        assert_eq!(e.code, 6);
        assert!(e.stderr.contains(
            "001-test is a symlink or junction: factory job paths must be real directories"
        ));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn goal_change_keeps_key_order() {
        let keys = |text: &str| {
            let board = loads(text).unwrap();
            board["jobs"][0]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
        };
        let with_goal =
            r#"{"updated":"","jobs":[{"id":"1-a","project":"s","goal":"g","stage":"build"}]}"#;
        let (text, changed) = goal_change(Some(with_goal), "s", "1-a", None).unwrap();
        assert!(changed);
        assert_eq!(keys(&text.unwrap()), ["id", "project", "stage"]);
        let without = r#"{"updated":"","jobs":[{"id":"1-a","project":"s","stage":"build"}]}"#;
        let (text, _) = goal_change(Some(without), "s", "1-a", Some("g")).unwrap();
        assert_eq!(keys(&text.unwrap()), ["id", "project", "stage", "goal"]);
        assert_eq!(
            goal_change(Some(with_goal), "s", "1-a", Some("g")).unwrap(),
            (None, false)
        );
    }

    #[test]
    fn push_project_reports_bad_utf8() {
        let home = home_for("sync-utf8", "http://127.0.0.1:9");
        fs::create_dir_all(home.join("projects")).unwrap();
        fs::write(home.join("projects/sample.md"), b"\xff").unwrap();
        let state = json!({"version": 1, "etag": "\"e1\"", "sha256": sha(b"")});
        fs::write(
            home.join("projects/sample.sync.json"),
            dumps(&state, INDENT2_SORTED),
        )
        .unwrap();
        let e = push_project(&home, "sample").unwrap_err();
        assert_eq!(e.code, 6);
        assert_eq!(
            e.stderr,
            "cannot push local project: 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn local_edit_during_get_and_put() {
        use crate::shared::http::tests::serve_hooked;
        use std::sync::{Arc, Mutex};
        let doc: Arc<Mutex<PathBuf>> = Arc::default();
        let hook_doc = doc.clone();
        let (origin, seen) = serve_hooked(
            vec![
                (
                    200,
                    "---\nrepo: octo/sample\n---\n",
                    vec![("ETag", "\"e1\"")],
                ),
                (
                    200,
                    "---\nrepo: octo/sample\n---\nRemote",
                    vec![("ETag", "\"e2\"")],
                ),
                (200, "", vec![("ETag", "\"e3\"")]),
            ],
            // Request 1 is the second pull's GET and request 2 is the push's PUT.
            move |index| {
                let doc = hook_doc.lock().unwrap();
                match index {
                    1 => fs::write(&*doc, "---\nrepo: octo/sample\n---\nTyping").unwrap(),
                    2 => fs::write(&*doc, "---\nrepo: octo/sample\n---\nTypingMore").unwrap(),
                    _ => {}
                }
            },
        );
        let home = home_for("sync-local-edit", &origin);
        *doc.lock().unwrap() = home.join("projects/sample.md");
        let state_path = home.join("projects/sample.sync.json");
        pull_project(&home, "sample").unwrap();
        let before = fs::read(&state_path).unwrap();
        let e = pull_project(&home, "sample").unwrap_err();
        assert_eq!(e.code, 6);
        assert_eq!(
            e.stderr,
            "Project changed locally during pull. Local edits were kept.\n"
        );
        let draft = b"---\nrepo: octo/sample\n---\nTyping";
        assert_eq!(fs::read(&*doc.lock().unwrap()).unwrap(), draft);
        assert_eq!(fs::read(&state_path).unwrap(), before);
        push_project(&home, "sample").unwrap();
        assert_eq!(seen.lock().unwrap()[2].body, draft);
        assert_eq!(
            fs::read(&*doc.lock().unwrap()).unwrap(),
            b"---\nrepo: octo/sample\n---\nTypingMore"
        );
        let state = read_project_state(&state_path).unwrap().unwrap();
        assert_eq!(state["sha256"], sha(draft));
        fs::remove_dir_all(home).unwrap();
    }

    const PERSON_APPROVE: &str = r#"{"verdict": "APPROVE", "decider": "person"}"#;

    #[test]
    fn push_records_decision() {
        use crate::shared::http::tests::serve;
        let board = r#"{"updated":"2026-11-23T14:00:00Z","jobs":[{"id":"042-sample-export","project":"alpha","stage":"needs-human","updated":"2026-11-23T14:00:00Z"}]}"#;
        let (origin, seen) = serve(vec![
            (200, board, vec![("ETag", "\"b1\"")]),
            (200, "{}", vec![("ETag", "\"b2\"")]),
        ]);
        let home = home_for("sync-decision", &origin);
        let mut out = Vec::new();
        record_decision(
            &home,
            "alpha",
            "042-sample-export",
            Some(loads(PERSON_APPROVE).unwrap()),
            &mut out,
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "recorded the decision.md verdict on the board: APPROVE, decided by person\n"
        );
        let seen = seen.lock().unwrap();
        assert_eq!(
            (seen[1].method.as_str(), seen[1].header("If-Match")),
            ("PUT", Some("\"b1\""))
        );
        let put = loads(std::str::from_utf8(&seen[1].body).unwrap()).unwrap();
        let job = &put["jobs"][0];
        assert_eq!(
            (&job["decision"]["verdict"], &job["decision"]["decider"]),
            (&json!("APPROVE"), &json!("person"))
        );
        assert_eq!(job["decision"]["at"], put["updated"]);
        assert_eq!(job["updated"], json!("2026-11-23T14:00:00Z"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn push_skips_unchanged_decision() {
        use crate::shared::http::tests::serve;
        let board = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha","decision":{"verdict":"APPROVE","decider":"person","at":"2026-11-23T15:00:00Z"}}]}"#;
        let (origin, seen) = serve(vec![(200, board, vec![("ETag", "\"b1\"")])]);
        let home = home_for("sync-decision-same", &origin);
        let mut out = Vec::new();
        record_decision(
            &home,
            "alpha",
            "042-sample-export",
            Some(loads(PERSON_APPROVE).unwrap()),
            &mut out,
        )
        .unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert!(out.is_empty());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn push_prints_cleared_decision() {
        use crate::shared::http::tests::serve;
        let board = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha","decision":{"verdict":"APPROVE","decider":"model","at":"x"}}]}"#;
        let (origin, seen) = serve(vec![
            (200, board, vec![("ETag", "\"b1\"")]),
            (200, "{}", vec![("ETag", "\"b2\"")]),
        ]);
        let home = home_for("sync-decision-cleared", &origin);
        let mut out = Vec::new();
        record_decision(&home, "alpha", "042-sample-export", None, &mut out).unwrap();
        assert_eq!(seen.lock().unwrap()[1].method, "PUT");
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "cleared the board decision: decision.md has no verdict line\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    const DECISION: &[u8] = b"APPROVE\nA person approved this job with /factory approve.\n";

    // `factory_home` prefers the process-wide `--home` override, which another
    // test may already have set, so the push tests run in a fresh process.
    fn in_child(test: &str) -> bool {
        if std::env::var_os("FACTORY_PUSH_TARGET_CHILD").is_some() {
            return true;
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                &format!("commands::sync::tests::{test}"),
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("FACTORY_PUSH_TARGET_CHILD", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{stdout}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        false
    }

    #[test]
    fn push_target_records_decision() {
        if !in_child("push_target_records_decision") {
            return;
        }
        use crate::shared::http::tests::serve;
        let board = r#"{"updated":"2026-11-23T14:00:00Z","jobs":[{"id":"042-sample-export","project":"alpha","stage":"needs-human"}]}"#;
        let (origin, seen) = serve(vec![
            (200, "[]", vec![]),
            (200, "", vec![("ETag", "\"d1\"")]),
            (200, board, vec![("ETag", "\"b1\"")]),
            (200, "{}", vec![("ETag", "\"b2\"")]),
        ]);
        let home = job_home("sync-push-decision", &origin, &[("decision.md", DECISION)]);
        push_with_home(&home, "alpha/042-sample-export").unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(
            (
                seen[1].method.as_str(),
                seen[1].path.as_str(),
                seen[1].header("If-None-Match")
            ),
            (
                "PUT",
                "/api/jobs/alpha/042-sample-export/decision.md",
                Some("*")
            )
        );
        assert_eq!(seen[1].body, DECISION);
        assert_eq!(
            (
                seen[3].method.as_str(),
                seen[3].path.as_str(),
                seen[3].header("If-Match")
            ),
            ("PUT", "/api/board", Some("\"b1\""))
        );
        let put = loads(std::str::from_utf8(&seen[3].body).unwrap()).unwrap();
        let decision = &put["jobs"][0]["decision"];
        assert_eq!(
            (&decision["verdict"], &decision["decider"]),
            (&json!("APPROVE"), &json!("person"))
        );
        let manifest = read_text(&home.join("jobs/alpha/042-sample-export/.sync.json")).unwrap();
        assert_eq!(loads(&manifest).unwrap()["decision.md"]["etag"], "\"d1\"");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn push_target_skips_decision_on_conflict() {
        if !in_child("push_target_skips_decision_on_conflict") {
            return;
        }
        use crate::shared::http::tests::serve;
        let (origin, seen) = serve(vec![
            (200, r#"[{"name":"decision.md","etag":"\"d0\""}]"#, vec![]),
            (412, "", vec![]),
            (200, "CHANGES\nR2 copy\n", vec![("ETag", "\"d1\"")]),
        ]);
        let state = json!({"decision.md": {"etag": "\"d0\"", "sha256": sha(b"old\n")}});
        let home = job_home(
            "sync-push-conflict",
            &origin,
            &[
                ("decision.md", DECISION),
                (".sync.json", dumps(&state, INDENT2_SORTED).as_bytes()),
            ],
        );
        let e = push_with_home(&home, "alpha/042-sample-export").unwrap_err();
        assert_eq!(e.code, 6);
        assert!(e.stderr.contains("conflict in decision.md"));
        assert_eq!(
            fs::read(home.join("jobs/alpha/042-sample-export/decision.md.remote")).unwrap(),
            b"CHANGES\nR2 copy\n"
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1].header("If-Match"), Some("\"d0\""));
        assert!(seen.iter().all(|s| s.path != "/api/board"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn push_target_skips_the_network_when_the_daemon_synced() {
        if !in_child("push_target_skips_the_network_when_the_daemon_synced") {
            return;
        }
        // Port 9 answers nothing, so any request would fail the push.
        let state = json!({"decision.md": {"etag": "\"d1\"", "sha256": sha(DECISION)}});
        let home = job_home(
            "sync-push-daemon",
            "http://127.0.0.1:9",
            &[
                ("decision.md", DECISION),
                (".sync.json", dumps(&state, INDENT2_SORTED).as_bytes()),
            ],
        );
        let lock = crate::commands::daemon::take_lock(&home).unwrap().unwrap();
        push_with_home(&home, "alpha/042-sample-export").unwrap();
        fs::write(
            home.join("jobs/alpha/042-sample-export/decision.md"),
            "edited\n",
        )
        .unwrap();
        assert!(push_with_home(&home, "alpha/042-sample-export").is_err());
        drop(lock);
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn job_lock_excludes_a_second_holder_and_leaves_no_file() {
        let home = job_home("sync-job-lock", "http://127.0.0.1:9", &[]);
        let held = job_lock(&home, "alpha", "042-sample-export")
            .unwrap()
            .unwrap();
        let other = fs::File::open(home.join("jobs/alpha/042-sample-export")).unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(held);
        // A child another test forks can briefly inherit the locked descriptor.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match other.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
                Err(e) => panic!("{e}"),
            }
        }
        assert!(walk(&home.join("jobs/alpha/042-sample-export"))
            .unwrap()
            .is_empty());
        assert!(job_lock(&home, "alpha", "043-missing").unwrap().is_none());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn decision_pending_survives_a_later_failure() {
        use crate::shared::http::tests::serve;
        let board = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha","stage":"needs-human"}]}"#;
        // decision.md goes up, then the image after it is refused, so the push stops early.
        let (origin, seen) = serve(vec![
            (200, "[]", vec![]),
            (200, "", vec![("ETag", "\"d1\"")]),
            (413, "image over 5 MiB", vec![]),
        ]);
        let home = job_home(
            "sync-decision-pending",
            &origin,
            &[("decision.md", DECISION), ("shot.png", b"png")],
        );
        let folder = home.join("jobs/alpha/042-sample-export");
        let mut out = Vec::new();
        assert!(push_job(&home, "alpha", "042-sample-export", &mut out).is_err());
        assert!(folder.join(".decision-pending").exists());
        assert!(!locally_synced(&folder));
        // The next push adopts R2's matching decision.md and still records the verdict.
        let (origin, seen2) = serve(vec![
            (200, r#"[{"name":"decision.md","etag":"\"d1\""}]"#, vec![]),
            (
                200,
                std::str::from_utf8(DECISION).unwrap(),
                vec![("ETag", "\"d1\"")],
            ),
            (200, "", vec![("ETag", "\"p1\"")]),
            (200, board, vec![("ETag", "\"b1\"")]),
            (200, "{}", vec![("ETag", "\"b2\"")]),
        ]);
        fs::write(
            home.join("config.md"),
            format!("---\napi_url: {origin}\n---\n"),
        )
        .unwrap();
        let mut out = Vec::new();
        push_job(&home, "alpha", "042-sample-export", &mut out).unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("recorded the decision.md verdict"));
        assert!(!folder.join(".decision-pending").exists());
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert_eq!(seen2.lock().unwrap()[4].path, "/api/board");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn goal_pending_is_marked_mid_push() {
        use crate::shared::http::tests::serve;
        // spec.md goes up, then the next file's PUT fails before the loop ends.
        let (origin, _seen) = serve(vec![
            (200, "[]", vec![]),
            (200, "", vec![("ETag", "\"s1\"")]),
        ]);
        let home = job_home(
            "sync-goal-pending",
            &origin,
            &[("spec.md", b"## Goal\nShip it.\n"), ("z.md", b"z\n")],
        );
        let folder = home.join("jobs/alpha/042-sample-export");
        assert!(push_job(&home, "alpha", "042-sample-export", &mut Vec::new()).is_err());
        assert!(folder.join(".goal-pending").exists());
        assert!(!locally_synced(&folder));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn header_name_alone_uploads_but_a_value_is_refused() {
        let name = "CF-Access-Client-Secret";
        assert_eq!(
            secret_refusal("review.md", format!("Never log {name}.\n").as_bytes()),
            None
        );
        let jwt = format!("{name}: eyJ{}.{}.sig\n", "a".repeat(20), "b".repeat(20));
        assert!(secret_refusal("review.md", jwt.as_bytes()).is_some());
        let token = format!("{name}: ghp_{}\n", "c".repeat(30));
        assert!(secret_refusal("review.md", token.as_bytes()).is_some());
        assert_eq!(secret_refusal("shot.png", token.as_bytes()), None);
    }

    #[test]
    fn an_access_secret_value_is_refused() {
        let hex = "0123456789abcdef".repeat(4);
        for text in [
            format!("CF-Access-Client-Secret: {hex}\n"),
            format!("cf-access-client-secret={hex}\n"),
            format!("\"Cf-Access-Client-Secret\": \"{hex}\"\n"),
            format!("`CF-ACCESS-CLIENT-SECRET`:`{hex}`\n"),
            format!("FACTORY_ACCESS_CLIENT_SECRET={hex}\n"),
            format!("export CF_ACCESS_CLIENT_SECRET=\"{hex}\"\n"),
            format!("{{\\\"CF-Access-Client-Secret\\\": \\\"{hex}\\\"}}\n"),
            format!("-H 'CF-Access-Client-Secret:\n  {hex}'\n"),
        ] {
            assert!(
                secret_refusal("review.md", text.as_bytes()).is_some(),
                "{text}"
            );
        }
        for text in [
            "Send the CF-Access-Client-Secret header.\n".to_string(),
            "CF-Access-Client-Secret: $FACTORY_ACCESS_CLIENT_SECRET\n".to_string(),
            format!("CF-Access-Client-Secret: {}\n", "a".repeat(31)),
            "Set FACTORY_ACCESS_CLIENT_SECRET in .env.\n".to_string(),
            "FACTORY_ACCESS_CLIENT_SECRET=test-secret\n".to_string(),
        ] {
            assert_eq!(secret_refusal("review.md", text.as_bytes()), None, "{text}");
        }
    }

    #[test]
    fn a_private_key_header_is_refused_even_alone() {
        // Built at runtime, so no key-shaped line sits in the source.
        let header = format!("-----BEGIN {}PRIVATE KEY-----", "OPENSSH ");
        for text in [
            format!("{header}\n"),
            format!("| `{header}` | `[redacted]` |\n"),
            format!("{header}\n{}\n", "A".repeat(64)),
        ] {
            assert!(
                secret_refusal("spec.md", text.as_bytes()).is_some(),
                "{text}"
            );
        }
    }

    #[test]
    fn conflict_copies_keep_names_that_sync() {
        for (rel, first, second) in [
            ("build.md", "conflict-build.md", "conflict-2-build.md"),
            (
                "round-2/review-code.md",
                "round-2/conflict-review-code.md",
                "round-2/conflict-2-review-code.md",
            ),
            ("shot.png", "conflict-shot.png", "conflict-2-shot.png"),
            (
                "walkthrough.html",
                "conflict.walkthrough.html",
                "conflict-2.walkthrough.html",
            ),
            (
                "build.walkthrough.html",
                "conflict-build.walkthrough.html",
                "conflict-2-build.walkthrough.html",
            ),
            ("spec.html", "conflict-spec.html", "conflict-2-spec.html"),
            (
                "round-1/review-ui.html",
                "round-1/conflict-review-ui.html",
                "round-1/conflict-2-review-ui.html",
            ),
            (
                "round-1/review-ui.walkthrough.html",
                "round-1/conflict-review-ui.walkthrough.html",
                "round-1/conflict-2-review-ui.walkthrough.html",
            ),
        ] {
            assert_eq!(
                (conflict_rel(rel, 1), conflict_rel(rel, 2)),
                (first.to_string(), second.to_string())
            );
            assert!(JOB_REL.is_full(first) && JOB_REL.is_full(second), "{rel}");
        }
    }

    #[test]
    fn keep_remote_copies_beside_the_file_and_never_overwrites() {
        let home = job_home(
            "sync-keep-remote",
            "http://127.0.0.1:9",
            &[
                ("build.md", b"Mine\n"),
                ("build.md.remote", b"R2 one\n"),
                ("walkthrough.html", b"<p>mine</p>"),
                ("walkthrough.html.remote", b"<p>r2</p>"),
            ],
        );
        let folder = home.join("jobs/alpha/042-sample-export");
        fs::create_dir_all(folder.join("round-1")).unwrap();
        fs::write(folder.join("round-1/review.md.remote"), "R2 review\n").unwrap();
        let keep = |rel: &str| keep_remote_in(&home, "alpha", "042-sample-export", rel);
        assert_eq!(keep("build.md").unwrap(), "conflict-build.md");
        // R2 moved again: the next copy takes the next number and the first is untouched.
        fs::write(folder.join("build.md.remote"), "R2 two\n").unwrap();
        assert_eq!(keep("build.md").unwrap(), "conflict-2-build.md");
        assert_eq!(
            fs::read(folder.join("conflict-build.md")).unwrap(),
            b"R2 one\n"
        );
        assert_eq!(
            fs::read(folder.join("conflict-2-build.md")).unwrap(),
            b"R2 two\n"
        );
        assert!(folder.join("build.md.remote").exists());
        assert_eq!(
            keep("round-1/review.md").unwrap(),
            "round-1/conflict-review.md"
        );
        assert_eq!(
            fs::read(folder.join("round-1/conflict-review.md")).unwrap(),
            b"R2 review\n"
        );
        assert_eq!(
            keep("walkthrough.html").unwrap(),
            "conflict.walkthrough.html"
        );
        assert_eq!(keep("notes.md").unwrap_err().code, 4);
        assert_eq!(keep("../other/build.md").unwrap_err().code, 2);
        assert_eq!(keep("scratch/build.md").unwrap_err().code, 2);
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keep_remote_refuses_links() {
        let home = job_home(
            "sync-keep-remote-link",
            "http://127.0.0.1:9",
            &[("build.md", b"Mine\n")],
        );
        let folder = home.join("jobs/alpha/042-sample-export");
        let outside = home.join("outside.md");
        fs::write(&outside, "secret elsewhere\n").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("build.md.remote")).unwrap();
        let e = keep_remote_in(&home, "alpha", "042-sample-export", "build.md").unwrap_err();
        assert_eq!(e.code, 6);
        assert!(!folder.join("conflict-build.md").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn aws_documentation_keys_upload_but_real_keys_are_refused() {
        // Built at runtime, so no AWS-shaped key sits in the source.
        let example = format!("{}{}", "AKIA", "IOSFODNN7EXAMPLE");
        let other_example = format!("{}{}EXAMPLE", "AKIA", "Z".repeat(9));
        let real = format!("{}{}", "AKIA", "Q".repeat(16));
        assert_eq!(
            secret_refusal(
                "spec.md",
                format!("aws_access_key_id = {example}\n").as_bytes()
            ),
            None
        );
        assert_eq!(
            secret_refusal("spec.md", format!("{other_example}\n").as_bytes()),
            None
        );
        assert!(secret_refusal("spec.md", format!("{real}\n").as_bytes()).is_some());
        let both = format!("{example} then {real}\n");
        assert!(secret_refusal("spec.md", both.as_bytes()).is_some());
    }

    #[test]
    fn refused_spec_skips_the_goal_and_keeps_the_marker() {
        use crate::shared::http::tests::serve;
        let (origin, seen) = serve(vec![(200, "[]", vec![])]);
        let spec = format!("## Goal\nShip ghp_{}\n", "a".repeat(30));
        let home = job_home(
            "sync-refused-spec",
            &origin,
            &[("spec.md", spec.as_bytes()), (".goal-pending", b"")],
        );
        let folder = home.join("jobs/alpha/042-sample-export");
        let e = push_job(&home, "alpha", "042-sample-export", &mut Vec::new()).unwrap_err();
        assert_eq!(
            e.stderr,
            "refused spec.md: it looks like it holds a secret and was not uploaded. Remove the secret, then push again\n"
        );
        assert!(folder.join(".goal-pending").exists());
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(seen.iter().all(|r| r.path != "/api/board"));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn manual_push_refuses_a_secret() {
        use crate::shared::http::tests::serve;
        let (origin, seen) = serve(vec![(200, "[]", vec![])]);
        let key = format!("-----BEGIN RSA PRIVATE KEY-----\n{}\n", "A".repeat(64));
        let home = job_home("sync-push-secret", &origin, &[("notes.md", key.as_bytes())]);
        let mut out = Vec::new();
        let e = push_job(&home, "alpha", "042-sample-export", &mut out).unwrap_err();
        assert_eq!(e.code, 6);
        assert!(e.stderr.contains("refused notes.md"), "{}", e.stderr);
        assert_eq!(seen.lock().unwrap().len(), 1);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn push_clears_decision_without_a_verdict() {
        let stored = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha","decision":{"verdict":"APPROVE","decider":"model","at":"x"},"stage":"build"}]}"#;
        let (text, changed) =
            decision_change(Some(stored), "alpha", "042-sample-export", None).unwrap();
        assert!(changed);
        let job = &loads(&text.unwrap()).unwrap()["jobs"][0];
        assert!(job.get("decision").is_none() && job["stage"] == "build");
        let none = r#"{"updated":"","jobs":[{"id":"042-sample-export","project":"alpha"}]}"#;
        assert_eq!(
            decision_change(Some(none), "alpha", "042-sample-export", None).unwrap(),
            (None, false)
        );
        let decision = loads(PERSON_APPROVE).unwrap();
        assert_eq!(
            decision_change(Some(none), "beta", "042-sample-export", Some(&decision)).unwrap(),
            (None, false)
        );
        let (text, _) =
            decision_change(Some(stored), "alpha", "042-sample-export", Some(&decision)).unwrap();
        assert_eq!(
            loads(&text.unwrap()).unwrap()["jobs"][0]["decision"]["decider"],
            "person"
        );
    }

    #[test]
    fn decode_error_matches_python() {
        let cases: [(&[u8], &str); 5] = [
            (b"\xe2\x82", "bytes in position 0-1: unexpected end of data"),
            (
                b"\xe2\x82x",
                "bytes in position 0-1: invalid continuation byte",
            ),
            (
                b"\xf0\x90\x80",
                "bytes in position 0-2: unexpected end of data",
            ),
            (
                b"\xe0\x80",
                "byte 0xe0 in position 0: invalid continuation byte",
            ),
            (
                b"a\xe2x",
                "byte 0xe2 in position 1: invalid continuation byte",
            ),
        ];
        for (data, want) in cases {
            let e = std::str::from_utf8(data).unwrap_err();
            assert_eq!(
                decode_error(data, &e),
                format!("'utf-8' codec can't decode {want}")
            );
        }
    }
}

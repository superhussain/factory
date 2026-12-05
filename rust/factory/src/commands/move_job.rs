//! `factory move`: copy a job's files to another project, then point its board row there.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde_json::Value;

use crate::cli::Call;
use crate::commands::sync::{job_lock, push_job, sync_problems, sync_state, walk, walk_at};
use crate::shared::board::{dump_board, load_board, read_board};
use crate::shared::consts::{JOB_REL, SLUG};
use crate::shared::exit::{fail, Exit, Res};
use crate::shared::fs::write_atomic;
use crate::shared::http::{api, cas};
use crate::shared::project::{r2_target, safe_job_folder};
use crate::shared::py::{os_error, repr};
use crate::shared::pyval::py_str;
use crate::shared::time::now;

pub fn move_cmd(call: &Call) -> Res<()> {
    let (home, from, job_id) = r2_target(&call.args[0], true)?;
    move_job(&home, &from, &job_id, &call.args[1], &mut io::stdout())
}

/// The row checks, run before the copy and again inside the board write. True when the row is
/// already in `to`.
fn check_row(board: &Value, from: &str, job_id: &str, to: &str) -> Res<bool> {
    let row = board["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id));
    let Some(row) = row else {
        return Err(fail(
            format!(
                "no job {job_id} on the board: an archived job cannot move. Nothing was moved."
            ),
            4,
        ));
    };
    let project = py_str(row.get("project"));
    if project == to {
        return Ok(true);
    }
    if project != from {
        return Err(fail(
            format!("{job_id} belongs to {project}, not {from}. Nothing was moved."),
            4,
        ));
    }
    if let Some(claim) = row.get("claim").filter(|c| !c.is_null()) {
        return Err(fail(
            format!(
                "{job_id} is claimed by session {} on {}: move it after the claim is released. Nothing was moved.",
                py_str(claim.get("session")),
                py_str(claim.get("device"))
            ),
            6,
        ));
    }
    Ok(false)
}

/// Push's conflict, retold for a move: the board still points at `from`, and a rerun after
/// deleting each `.remote` copies this job over R2's. A target folder it cannot list returns the
/// OS error instead.
fn target_conflict(from: &str, job_id: &str, to: &str, target: &Path) -> Exit {
    let found = match walk_at(target) {
        Ok(found) => found,
        Err((e, at)) => return fail(os_error(&e, Some(&at)), 1),
    };
    let files: Vec<_> = found
        .into_iter()
        .filter_map(|(rel, _)| rel.strip_suffix(".remote").map(str::to_owned))
        .collect();
    fail(
        format!(
            "conflict in {}: jobs/{to}/{job_id} in R2 already holds a different copy. The board still lists {job_id} in {from}. R2's copy of each file is saved beside it as <file>.remote under jobs/{to}/{job_id} on this device. To replace R2's copy with this job's, delete each .remote, then run factory move {from}/{job_id} {to} again.",
            files.join(", ")
        ),
        6,
    )
}

fn move_job(home: &Path, from: &str, job_id: &str, to: &str, out: &mut dyn Write) -> Res<()> {
    if !SLUG.is_full(to) {
        return Err(fail(
            format!(
                "bad project slug {}: use factory move <from-slug>/<job-id> <to-slug>",
                repr(to)
            ),
            2,
        ));
    }
    let project = api(
        home,
        "GET",
        &format!("/api/projects/{to}.md"),
        None,
        &[200, 404],
        &[],
    )?;
    if project.status != 200 {
        return Err(fail(
            format!("no project {to}: register it with factory init first. Nothing was moved."),
            4,
        ));
    }
    if check_row(&read_board(home)?, from, job_id, to)? {
        writeln!(out, "{job_id} is already in {to}. Nothing was moved.").ok();
        return Ok(());
    }
    let worktree = home.join("worktrees").join(from).join(job_id);
    if worktree.exists() {
        return Err(fail(
            format!(
                "{} still exists: run factory cleanup {from}/{job_id} first. Nothing was moved.",
                worktree.display()
            ),
            6,
        ));
    }
    let source_lock = job_lock(home, from, job_id)?;
    let (folder, manifest, remote) = sync_state(home, from, job_id)?;
    let problems = sync_problems(&folder, &manifest, &remote)?;
    if !problems.is_empty() {
        return Err(fail(
            format!(
                "{from}/{job_id} does not match R2 ({}): run factory pull {from}/{job_id} first. Nothing was moved.",
                problems.join("; ")
            ),
            6,
        ));
    }
    let target = safe_job_folder(home, to, job_id)?;
    let os_fail = |e: io::Error, p: &Path| fail(os_error(&e, Some(p)), 1);
    for (rel, path) in walk(&folder).map_err(|e| os_fail(e, &folder))? {
        if !(fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) && JOB_REL.is_full(&rel)) {
            continue;
        }
        let data = fs::read(&path).map_err(|e| os_fail(e, &path))?;
        let dest = target.join(&rel);
        let parent = dest.parent().unwrap_or(&target);
        fs::create_dir_all(parent).map_err(|e| os_fail(e, parent))?;
        write_atomic(&dest, &data).map_err(|e| os_fail(e, &dest))?;
    }
    push_job(home, to, job_id, out).map_err(|e| {
        if e.code == 6 && e.stderr.starts_with("conflict in ") {
            target_conflict(from, job_id, to, &target)
        } else {
            e
        }
    })?;
    drop(source_lock);
    let moved = cas(home, "/api/board", |text| {
        let mut data = load_board(text)?;
        if check_row(&data, from, job_id, to)? {
            return Ok((None, false));
        }
        let row = data["jobs"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id));
        if let Some(row) = row {
            row["project"] = Value::from(to);
        }
        data["updated"] = Value::from(now());
        Ok((Some(dump_board(&data)), true))
    })?;
    if moved {
        writeln!(
            out,
            "moved {job_id} from {from} to {to}. The copies under jobs/{from}/{job_id} stay in R2 and on this device."
        )
        .ok();
    } else {
        writeln!(out, "{job_id} is already in {to}. Nothing was moved.").ok();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::http::tests::{home_for, serve, Seen};
    use crate::shared::project::sha;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    const ID: &str = "001-small-feature";
    const FILES: [(&str, &str); 3] = [
        (
            "spec.md",
            "# Spec: small feature\n\n## Goal\n\nShip a small feature.\n",
        ),
        ("build.md", "## Run 1\n\nBuilt it.\n"),
        ("round-1/review-code.md", "PASS\n"),
    ];
    const PROJECT: &str = "---\nrepo: acme/widgets\n---\n";

    type Reply = (u16, &'static str, Vec<(&'static str, &'static str)>);

    fn board(row: Value) -> &'static str {
        let mut row = row;
        row["id"] = Value::from(ID);
        json!({"updated": "2026-12-04T10:00:00Z", "jobs": [row]})
            .to_string()
            .leak()
    }

    /// The listing of jobs/sample/001-small-feature in R2, matching the local folder.
    const LISTING: &str = r#"[{"name":"build.md","etag":"\"e2\""},{"name":"round-1/review-code.md","etag":"\"e3\""},{"name":"spec.md","etag":"\"e1\""}]"#;

    /// A home whose sample/001-small-feature folder matches LISTING, served by replies.
    fn setup(name: &str, replies: Vec<Reply>) -> (PathBuf, Arc<Mutex<Vec<Seen>>>) {
        let (origin, seen) = serve(replies);
        let home = home_for(name, &origin);
        let folder = home.join("jobs/sample").join(ID);
        let mut manifest = json!({});
        for ((rel, text), etag) in FILES.iter().zip(["\"e1\"", "\"e2\"", "\"e3\""]) {
            fs::create_dir_all(folder.join(rel).parent().unwrap()).unwrap();
            fs::write(folder.join(rel), text).unwrap();
            manifest[*rel] = json!({"etag": etag, "sha256": sha(text.as_bytes())});
        }
        fs::write(folder.join(".sync.json"), manifest.to_string()).unwrap();
        (home, seen)
    }

    fn run(home: &Path, to: &str) -> (Res<()>, String) {
        let mut out = Vec::new();
        let result = move_job(home, "sample", ID, to, &mut out);
        (result, String::from_utf8(out).unwrap())
    }

    /// The refusal, after checking it sent no PUT and left no copy under jobs/other.
    fn refused(home: &Path, seen: &Arc<Mutex<Vec<Seen>>>, to: &str) -> Exit {
        let (result, _) = run(home, to);
        assert!(seen.lock().unwrap().iter().all(|s| s.method == "GET"));
        assert!(!home.join("jobs/other").exists());
        let e = result.unwrap_err();
        fs::remove_dir_all(home).unwrap();
        e
    }

    #[test]
    fn move_copies_files_then_sets_project() {
        let start = board(json!({"project": "sample", "stage": "merged"}));
        let (home, seen) = setup(
            "move-copies",
            vec![
                (200, PROJECT, vec![]),
                (200, start, vec![("ETag", "\"b1\"")]),
                (200, LISTING, vec![]),
                (200, "[]", vec![]),
                (200, "", vec![("ETag", "\"t2\"")]),
                (200, "", vec![("ETag", "\"t3\"")]),
                (200, "", vec![("ETag", "\"t1\"")]),
                (200, start, vec![("ETag", "\"b1\"")]),
                (200, start, vec![("ETag", "\"b1\"")]),
                (200, "{}", vec![("ETag", "\"b2\"")]),
            ],
        );
        let (result, out) = run(&home, "other");
        print!("{out}");
        result.unwrap();
        let seen = seen.lock().unwrap();
        let puts: Vec<_> = seen.iter().filter(|s| s.method == "PUT").collect();
        assert_eq!(puts.len(), 4);
        for (put, rel) in puts
            .iter()
            .zip(["build.md", "round-1/review-code.md", "spec.md"])
        {
            assert_eq!(put.path, format!("/api/jobs/other/{ID}/{rel}"));
            assert_eq!(put.header("If-None-Match"), Some("*"));
            let text = FILES.iter().find(|(r, _)| *r == rel).unwrap().1;
            assert_eq!(put.body, text.as_bytes());
            assert_eq!(
                fs::read_to_string(home.join("jobs/other").join(ID).join(rel)).unwrap(),
                text
            );
        }
        let last = seen.last().unwrap();
        assert_eq!(
            (last.method.as_str(), last.path.as_str()),
            ("PUT", "/api/board")
        );
        assert_eq!(last.header("If-Match"), Some("\"b1\""));
        let written: Value = serde_json::from_slice(&last.body).unwrap();
        assert_eq!(written["jobs"][0]["project"], "other");
        assert_ne!(written["updated"], "2026-12-04T10:00:00Z");
        assert!(written["jobs"][0].get("updated").is_none());
        assert!(home.join("jobs/sample").join(ID).join("spec.md").exists());
        assert!(out.ends_with(&format!(
            "moved {ID} from sample to other. The copies under jobs/sample/{ID} stay in R2 and on this device.\n"
        )));
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn move_waits_for_the_source_lock() {
        let start = board(json!({"project": "sample", "stage": "merged"}));
        let (home, seen) = setup(
            "move-waits",
            vec![
                (200, PROJECT, vec![]),
                (200, start, vec![("ETag", "\"b1\"")]),
                (200, LISTING, vec![]),
                (200, "[]", vec![]),
                (200, "", vec![("ETag", "\"t2\"")]),
                (200, "", vec![("ETag", "\"t3\"")]),
                (200, "", vec![("ETag", "\"t1\"")]),
                (200, start, vec![("ETag", "\"b1\"")]),
                (200, start, vec![("ETag", "\"b1\"")]),
                (200, "{}", vec![("ETag", "\"b2\"")]),
            ],
        );
        let held = job_lock(&home, "sample", ID).unwrap();
        let mover = {
            let home = home.clone();
            std::thread::spawn(move || {
                let mut out = Vec::new();
                move_job(&home, "sample", ID, "other", &mut out)
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(seen.lock().unwrap().len(), 2);
        drop(held);
        mover.join().unwrap().unwrap();
        assert_eq!(seen.lock().unwrap().len(), 10);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn move_refuses_bad_slug() {
        let (home, seen) = setup("move-bad-slug", vec![]);
        let e = refused(&home, &seen, "x/y");
        assert_eq!(e.code, 2);
        assert_eq!(
            e.stderr,
            "bad project slug 'x/y': use factory move <from-slug>/<job-id> <to-slug>\n"
        );
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn move_refuses_unknown_project() {
        let (home, seen) = setup("move-unknown", vec![(404, "", vec![])]);
        let e = refused(&home, &seen, "other");
        assert_eq!(e.code, 4);
        assert_eq!(
            e.stderr,
            "no project other: register it with factory init first. Nothing was moved.\n"
        );
    }

    #[test]
    fn move_refuses_archived_job() {
        let empty = r#"{"updated":"2026-12-04T10:00:00Z","jobs":[]}"#;
        let (home, seen) = setup(
            "move-archived",
            vec![
                (200, PROJECT, vec![]),
                (200, empty, vec![("ETag", "\"b1\"")]),
            ],
        );
        let e = refused(&home, &seen, "other");
        assert_eq!(e.code, 4);
        assert_eq!(
            e.stderr,
            format!("no job {ID} on the board: an archived job cannot move. Nothing was moved.\n")
        );
    }

    #[test]
    fn move_refuses_wrong_project() {
        let row = board(json!({"project": "third"}));
        let (home, seen) = setup(
            "move-wrong",
            vec![(200, PROJECT, vec![]), (200, row, vec![("ETag", "\"b1\"")])],
        );
        let e = refused(&home, &seen, "other");
        assert_eq!(e.code, 4);
        assert_eq!(
            e.stderr,
            format!("{ID} belongs to third, not sample. Nothing was moved.\n")
        );
    }

    #[test]
    fn move_refuses_claimed_job() {
        let row =
            board(json!({"project": "sample", "claim": {"device": "host-a", "session": "s1"}}));
        let (home, seen) = setup(
            "move-claimed",
            vec![(200, PROJECT, vec![]), (200, row, vec![("ETag", "\"b1\"")])],
        );
        let e = refused(&home, &seen, "other");
        assert_eq!(e.code, 6);
        assert_eq!(
            e.stderr,
            format!("{ID} is claimed by session s1 on host-a: move it after the claim is released. Nothing was moved.\n")
        );
    }

    #[test]
    fn move_refuses_live_worktree() {
        let row = board(json!({"project": "sample"}));
        let (home, seen) = setup(
            "move-worktree",
            vec![(200, PROJECT, vec![]), (200, row, vec![("ETag", "\"b1\"")])],
        );
        let worktree = home.join("worktrees/sample").join(ID);
        fs::create_dir_all(&worktree).unwrap();
        let e = refused(&home, &seen, "other");
        assert_eq!(e.code, 6);
        assert_eq!(
            e.stderr,
            format!(
                "{} still exists: run factory cleanup sample/{ID} first. Nothing was moved.\n",
                worktree.display()
            )
        );
    }

    #[test]
    fn move_refuses_out_of_sync_folder() {
        let row = board(json!({"project": "sample"}));
        let (home, seen) = setup(
            "move-out-of-sync",
            vec![
                (200, PROJECT, vec![]),
                (200, row, vec![("ETag", "\"b1\"")]),
                (200, LISTING, vec![]),
            ],
        );
        fs::write(
            home.join("jobs/sample").join(ID).join("build.md"),
            "edited\n",
        )
        .unwrap();
        let e = refused(&home, &seen, "other");
        assert_eq!(e.code, 6);
        assert_eq!(
            e.stderr,
            format!("sample/{ID} does not match R2 (build.md differs from the last sync with R2): run factory pull sample/{ID} first. Nothing was moved.\n")
        );
    }

    #[test]
    fn move_stops_on_target_conflict() {
        let row = board(json!({"project": "sample"}));
        let (home, seen) = setup(
            "move-conflict",
            vec![
                (200, PROJECT, vec![]),
                (200, row, vec![("ETag", "\"b1\"")]),
                (200, LISTING, vec![]),
                (200, r#"[{"name":"spec.md","etag":"\"o1\""}]"#, vec![]),
                (200, "", vec![("ETag", "\"t2\"")]),
                (200, "", vec![("ETag", "\"t3\"")]),
                (200, "a different spec\n", vec![("ETag", "\"o1\"")]),
            ],
        );
        let (result, _) = run(&home, "other");
        let e = result.unwrap_err();
        assert_eq!(e.code, 6);
        assert_eq!(
            e.stderr,
            format!("conflict in spec.md: jobs/other/{ID} in R2 already holds a different copy. The board still lists {ID} in sample. R2's copy of each file is saved beside it as <file>.remote under jobs/other/{ID} on this device. To replace R2's copy with this job's, delete each .remote, then run factory move sample/{ID} other again.\n")
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 7);
        assert!(seen[2..].iter().all(|s| s.path != "/api/board"));
        assert_eq!(
            fs::read_to_string(home.join("jobs/other").join(ID).join("spec.md.remote")).unwrap(),
            "a different spec\n"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn target_conflict_reports_a_failed_walk() {
        use std::os::unix::fs::PermissionsExt;
        let root = crate::shared::fs::temp_dir("move-walk");
        let target = root.join("jobs/other").join(ID);
        fs::create_dir_all(target.join("round-1")).unwrap();
        fs::set_permissions(target.join("round-1"), fs::Permissions::from_mode(0o000)).unwrap();
        let e = target_conflict("sample", ID, "other", &target);
        fs::set_permissions(target.join("round-1"), fs::Permissions::from_mode(0o755)).unwrap();
        eprintln!("{}", e.stderr);
        assert_eq!(e.code, 1);
        assert!(e.stderr.starts_with("[Errno 13]"));
        assert!(e.stderr.ends_with(&format!(
            "{}\n",
            repr(&target.join("round-1").to_string_lossy())
        )));
        assert!(!e.stderr.contains("conflict in"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn move_is_a_noop_when_already_moved() {
        let row = board(json!({"project": "other"}));
        let (home, seen) = setup(
            "move-noop",
            vec![(200, PROJECT, vec![]), (200, row, vec![("ETag", "\"b1\"")])],
        );
        let (result, out) = run(&home, "other");
        result.unwrap();
        assert_eq!(
            out,
            format!("{ID} is already in other. Nothing was moved.\n")
        );
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert!(!home.join("jobs/other").exists());
        fs::remove_dir_all(home).unwrap();
    }
}

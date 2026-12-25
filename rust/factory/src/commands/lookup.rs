//! The lookup commands: where, job, follow-ups and builds.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::cli::Call;
use crate::commands::intake::{archived_jobs, inferred_spec_approval};
use crate::commands::pipeline::decision_verdict;
use crate::shared::board::{escalated, load_board, read_board};
use crate::shared::board_client;
use crate::shared::conf::{fm_get, frontmatter};
use crate::shared::consts::{IN_FLIGHT, JOB_ID, SLUG};
use crate::shared::exit::{fail, Exit, Res};
use crate::shared::fs::{is_link, read_text, resolve, same_path};
use crate::shared::home::{factory_home, holder, runtime_path};
use crate::shared::http::{api, api_url, quote};
use crate::shared::proc::git;
use crate::shared::project::{project_files, pull_project, r2_target, read_paths};
use crate::shared::py::{os_error, splitlines};
use crate::shared::pyjson::{dumps, loads, INDENT2};
use crate::shared::pyre::{Flags, Pattern};
use crate::shared::time::{parse_stamp, unix_now};

static GITHUB_REMOTE: Pattern = Pattern::new(
    r"github\.com[:/]([\w.-]+/[\w.-]+?)(?:\.git)?/?\s",
    Flags::NONE,
);

pub(crate) fn main_checkout(cwd: &Path) -> Option<PathBuf> {
    let common = git(cwd, &["rev-parse", "--git-common-dir"]);
    if common.is_empty() {
        return None;
    }
    let resolved = resolve(&cwd.join(common)).ok()?;
    resolved.parent().map(Path::to_path_buf)
}

/// owner/name for every GitHub remote, origin first.
pub(crate) fn remotes(cwd: &Path) -> Vec<String> {
    let out = git(cwd, &["remote", "-v"]);
    let mut lines = splitlines(&out, false);
    lines.sort_by_key(|l| !l.starts_with("origin"));
    let mut found: Vec<String> = Vec::new();
    for line in lines {
        if let Some(m) = GITHUB_REMOTE.search(line) {
            let name = m.get(1).unwrap().as_str().to_string();
            if !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found
}

fn json_error(e: serde_json::Error) -> crate::shared::exit::Exit {
    fail(format!("the Worker sent JSON that does not parse: {e}"), 1)
}

pub fn where_cmd(call: &Call) -> Res<()> {
    let mut slug = call.args.first().cloned();
    let home = factory_home()?;
    let url = api_url(&home)?;
    let cwd = std::env::current_dir().map_err(|e| fail(os_error(&e, None), 1))?;
    let main = if slug.is_none() {
        main_checkout(&cwd)
    } else {
        None
    };
    let paths = read_paths(&home)?;
    let listed = loads(&api(&home, "GET", "/projects.json", None, &[200], &[])?.text()?)
        .map_err(json_error)?;
    let mut projects: Vec<(String, Value)> = Vec::new();
    for p in listed.as_array().into_iter().flatten() {
        let key = p["slug"].as_str().unwrap_or_default().to_string();
        let mut entry = p.clone();
        entry["path"] = Value::from(fm_get(&paths, &key).unwrap_or(""));
        match projects.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = entry,
            None => projects.push((key, entry)),
        }
    }
    if slug.is_none() {
        if let Some(main) = &main {
            let names: Vec<String> = remotes(main).iter().map(|r| r.to_lowercase()).collect();
            slug = projects
                .iter()
                .find(|(_, m)| {
                    names.contains(
                        &m.get("repo")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase(),
                    )
                })
                .map(|(s, _)| s.clone());
            if slug.is_none() {
                slug = projects
                    .iter()
                    .find(|(_, m)| {
                        let path = m["path"].as_str().unwrap_or("");
                        !path.is_empty() && same_path(Path::new(path), main)
                    })
                    .map(|(s, _)| s.clone());
            }
        }
    }
    let Some((slug, project)) = slug
        .as_ref()
        .and_then(|s| projects.iter().find(|(k, _)| k == s))
    else {
        let known = projects
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let known = if known.is_empty() {
            "none".to_string()
        } else {
            known
        };
        let subject = match (&slug, &main) {
            (Some(s), _) if !s.is_empty() => s.clone(),
            (_, Some(m)) => m.display().to_string(),
            _ => cwd.display().to_string(),
        };
        return Err(fail(
            format!("no factory project for {subject}. Known projects: {known}. Register a repo by running /factory init in it."),
            4,
        ));
    };
    if pull_project(&home, slug)? {
        return Err(fail(
            format!("Project has local edits. Push {slug} before continuing."),
            6,
        ));
    }
    let (project_file, _, _) = project_files(&home, slug)?;
    let meta = frontmatter(&project_file)
        .map_err(|e| fail(os_error(&e, Some(&project_file)), 1))?
        .0;
    let path = project["path"].as_str().unwrap_or("");
    if path.is_empty() {
        return Err(fail(
            format!(
                "{} has no entry for {slug}: run /factory init in this device's checkout of it",
                home.join("paths.md").display()
            ),
            1,
        ));
    }
    let runtime = runtime_path()?;
    let text = |p: PathBuf| p.display().to_string();
    let out = json!({
        "factory": text(home.clone()),
        "runtime": text(runtime),
        "project_file": text(project_file),
        "repo_path": path,
        "repo": fm_get(&meta, "repo").unwrap_or(""),
        "base": fm_get(&meta, "base").filter(|b| !b.is_empty()).unwrap_or("main"),
        "slug": slug,
        "jobs": text(home.join("jobs").join(slug)),
        "worktrees": text(home.join("worktrees").join(slug)),
        "dashboard": format!("{url}/"),
    });
    println!("{}", dumps(&out, INDENT2));
    Ok(())
}

/// An older row's decision, read from this host's decision.md and marked inferred, or None. A
/// CLOSED decision counts only while the row is closed, since a reopened job keeps the old file.
fn inferred_decision(home: &Path, j: &Value) -> Option<Value> {
    if j.get("decision").is_some() {
        return None;
    }
    let project = j.get("project")?.as_str().filter(|p| SLUG.is_full(p))?;
    let id = j
        .get("id")?
        .as_str()
        .filter(|id| JOB_ID.is_full(id) && !id.contains(".."))?;
    let path = home.join("jobs").join(project).join(id).join("decision.md");
    if !path.is_file() || is_link(&path).unwrap_or(true) {
        return None;
    }
    let mut verdict = decision_verdict(&read_text(&path).ok()?)?;
    if verdict["verdict"] == "CLOSED" && j.get("stage").and_then(Value::as_str) != Some("closed") {
        return None;
    }
    verdict["inferred"] = Value::Bool(true);
    Some(verdict)
}

pub fn job(call: &Call) -> Res<()> {
    let found = job_row(&factory_home()?, &call.args[0])?;
    println!("{}", dumps(&found, INDENT2));
    Ok(())
}

fn no_job(job_id: &str) -> Exit {
    fail(
        format!("no job {job_id} on the board or in the archive. Nothing was written."),
        4,
    )
}

/// The board or archive row job prints, with an inferred spec_approval on an old row.
pub(crate) fn job_row(home: &Path, job_id: &str) -> Res<Value> {
    let one = Map::from_iter([("job".to_string(), Value::from(job_id))]);
    let board = load_board(board_client::read_view(home, one)?.as_deref())?;
    let found = board["jobs"].as_array().and_then(|jobs| {
        jobs.iter()
            .find(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
    });
    let mut found = match found {
        Some(j) => j.clone(),
        None => {
            let r = api(
                home,
                "GET",
                &format!("/api/board/archive?id={}", quote(job_id)),
                None,
                &[200, 404],
                &[],
            )?;
            if r.status == 404 {
                return Err(no_job(job_id));
            }
            let archive = loads(&r.text()?).map_err(json_error)?;
            archive["jobs"]
                .get(0)
                .cloned()
                .ok_or_else(|| fail(format!("the archive answered with no job for {job_id}"), 1))?
        }
    };
    if let Some(decision) = inferred_decision(home, &found) {
        found["decision"] = decision;
    }
    if let Some(inferred) = inferred_spec_approval(&found) {
        found["spec_approval"] = inferred;
    }
    Ok(found)
}

pub fn follow_ups(call: &Call) -> Res<()> {
    let found = follow_ups_of(&factory_home()?, &call.args[0])?;
    println!("{}", dumps(&found, INDENT2));
    Ok(())
}

/// Every job, in any stage and project, with a `follow-up-of` ref to job_id. The board is read
/// before the archive, so a job archived between the two reads still shows.
fn follow_ups_of(home: &Path, job_id: &str) -> Res<Value> {
    let board = read_board(home)?;
    let mut jobs = board["jobs"].as_array().cloned().unwrap_or_default();
    jobs.extend(archived_jobs(home, u64::MAX)?);
    if !jobs.iter().any(|j| j["id"] == job_id) {
        return Err(no_job(job_id));
    }
    let follows = |j: &Value| {
        j["refs"].as_array().is_some_and(|refs| {
            refs.iter()
                .any(|r| r["kind"] == "follow-up-of" && r["id"] == job_id)
        })
    };
    let rows: Vec<Value> = jobs
        .iter()
        .filter(|j| follows(j))
        .map(|j| {
            json!({"id": j["id"], "project": j["project"], "stage": j["stage"], "title": j["title"]})
        })
        .collect();
    Ok(json!({"job": job_id, "follow_ups": rows}))
}

pub fn builds(call: &Call) -> Res<()> {
    let slug = &call.args[0];
    r2_target(slug, false)?;
    let home = factory_home()?;
    let minutes = holder(&home)?.2;
    let cutoff = unix_now() - i64::from(minutes) * 60;
    let project = Map::from_iter([("project".to_string(), Value::from(slug.as_str()))]);
    let board = load_board(board_client::read_view(&home, project)?.as_deref())?;
    let jobs: Vec<&Value> = board["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|j| j.get("project").and_then(Value::as_str) == Some(slug))
        .collect();
    let fresh = |j: &Value| {
        j.get("updated")
            .and_then(Value::as_str)
            .and_then(parse_stamp)
            .is_some_and(|seen| seen > cutoff)
    };
    let build_state = |j: &Value| {
        j.get("build")
            .and_then(|b| b.get("state"))
            .and_then(Value::as_str)
            .map(String::from)
    };
    let id = |j: &&Value| j.get("id").cloned().unwrap_or(Value::Null);
    let stage = |j: &Value| {
        j.get("stage")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let queued: Vec<Value> = jobs
        .iter()
        .filter(|j| build_state(j).as_deref() == Some("queued"))
        .map(id)
        .collect();
    let moving: Vec<&Value> = jobs
        .iter()
        .copied()
        .filter(|j| {
            IN_FLIGHT.contains(&stage(j).as_str()) || stage(j) == "pr-open" && !escalated(j)
        })
        .collect();
    let flight: Vec<Value> = moving.iter().filter(|j| fresh(j)).map(id).collect();
    let stale: Vec<Value> = moving.iter().filter(|j| !fresh(j)).map(id).collect();
    let running: Vec<Value> = jobs
        .iter()
        .filter(|j| build_state(j).as_deref() == Some("running"))
        .map(id)
        .collect();
    let due = !queued.is_empty() && flight.is_empty() && running.is_empty();
    let out = json!({"queued": queued, "in_flight": flight, "stale": stale, "running": running, "due": due});
    println!("{}", dumps(&out, INDENT2));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;

    #[test]
    fn inferred_decision_reads_only_old_rows() {
        let home = temp_dir("lookup-decision");
        let folder = home.join("jobs/alpha/042-sample-export");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("decision.md"),
            "APPROVE\nA person approved this job with /factory approve.\n",
        )
        .unwrap();
        let old = json!({"id": "042-sample-export", "project": "alpha"});
        assert_eq!(
            inferred_decision(&home, &old),
            Some(json!({"verdict": "APPROVE", "decider": "person", "inferred": true}))
        );
        let stored = json!({"id": "042-sample-export", "project": "alpha",
            "decision": {"verdict": "APPROVE", "decider": "model", "at": "2026-11-23T15:00:00Z"}});
        assert_eq!(inferred_decision(&home, &stored), None);
        for row in [
            json!({"id": "043-no-file", "project": "alpha"}),
            json!({"id": "042-sample-export", "project": "../alpha"}),
            json!({"id": "..", "project": "alpha"}),
            json!({"id": "042-sample-export"}),
        ] {
            assert_eq!(inferred_decision(&home, &row), None, "{row}");
        }
        std::fs::write(folder.join("decision.md"), "Pending\n").unwrap();
        assert_eq!(inferred_decision(&home, &old), None);
        std::fs::write(folder.join("decision.md"), b"\xff").unwrap();
        assert_eq!(inferred_decision(&home, &old), None);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_closed_decision_holds_only_while_the_row_is_closed() {
        let home = temp_dir("lookup-reopened");
        let folder = home.join("jobs/alpha/042-sample-export");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("decision.md"),
            "CLOSED: PR closed on GitHub\n\n**Summary.** GitHub reported pull request #7 closed.\n",
        )
        .unwrap();
        let row =
            |stage: &str| json!({"id": "042-sample-export", "project": "alpha", "stage": stage});
        assert_eq!(
            inferred_decision(&home, &row("closed")),
            Some(json!({"verdict": "CLOSED", "decider": "person", "inferred": true}))
        );
        assert_eq!(inferred_decision(&home, &row("pr-open")), None);
        std::fs::remove_dir_all(home).unwrap();
    }

    use crate::shared::http::tests::{home_for, serve};

    fn row_on(name: &str, board: &'static str) -> Value {
        let (origin, _) = serve(vec![(200, board, vec![])]);
        job_row(&home_for(name, &origin), "042-sample-export").unwrap()
    }

    #[test]
    fn job_infers_spec_approval_and_keeps_a_stored_one() {
        let old = row_on(
            "lookup-job-old",
            r#"{"jobs": [{"id": "042-sample-export", "note": "building after dashboard approval"}]}"#,
        );
        assert_eq!(
            old["spec_approval"],
            json!({"decider": "person", "via": "dashboard", "inferred": true})
        );
        let stored = row_on(
            "lookup-job-stored",
            r#"{"jobs": [{"id": "042-sample-export", "note": "building after Tracer approval", "spec_approval": {"decider": "person", "via": "dashboard", "at": "2026-11-23T15:00:00Z"}}]}"#,
        );
        assert_eq!(
            stored["spec_approval"],
            json!({"decider": "person", "via": "dashboard", "at": "2026-11-23T15:00:00Z"})
        );
    }

    #[test]
    fn follow_ups_reads_the_board_and_every_archive_page() {
        let (origin, seen) = serve(vec![
            (
                200,
                r#"{"jobs": [
                    {"id": "043-csv-header-test", "project": "alpha", "stage": "idea", "title": "Add a CSV header test",
                     "refs": [{"id": "042-sample-export", "kind": "follow-up-of"}]},
                    {"id": "044-export-polish", "project": "alpha", "stage": "build",
                     "refs": [{"id": "042-sample-export", "kind": "rework-of"}]},
                    {"id": "045-trim-report", "project": "alpha", "stage": "idea",
                     "refs": [{"id": "041-sample-report", "kind": "follow-up-of"}]}
                ]}"#,
                vec![],
            ),
            (
                200,
                r#"{"jobs": [{"id": "046-retry-cap", "project": "beta", "stage": "closed",
                    "refs": [{"id": "042-sample-export", "kind": "follow-up-of"}]}], "page": 1, "pages": 2}"#,
                vec![],
            ),
            (
                200,
                r#"{"jobs": [{"id": "042-sample-export", "project": "alpha", "stage": "merged"}], "page": 2, "pages": 2}"#,
                vec![],
            ),
        ]);
        let home = home_for("lookup-follow-ups", &origin);
        assert_eq!(
            follow_ups_of(&home, "042-sample-export").unwrap(),
            json!({"job": "042-sample-export", "follow_ups": [
                {"id": "043-csv-header-test", "project": "alpha", "stage": "idea", "title": "Add a CSV header test"},
                {"id": "046-retry-cap", "project": "beta", "stage": "closed", "title": null},
            ]})
        );
        let paths: Vec<String> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.path.clone())
            .collect();
        assert_eq!(
            paths,
            [
                "/api/board",
                "/api/board/archive?page=1",
                "/api/board/archive?page=2"
            ]
        );
    }

    #[test]
    fn follow_ups_refuses_an_unknown_job() {
        let (origin, _) = serve(vec![
            (
                200,
                r#"{"jobs": [{"id": "043-csv-header-test", "refs": [{"id": "042-sample-export", "kind": "follow-up-of"}]}]}"#,
                vec![],
            ),
            (404, "", vec![]),
        ]);
        let home = home_for("lookup-follow-ups-unknown", &origin);
        let refused = follow_ups_of(&home, "042-sample-export").unwrap_err();
        assert_eq!(refused.code, 4);
        assert_eq!(
            refused.stderr,
            "no job 042-sample-export on the board or in the archive. Nothing was written.\n"
        );
    }
}

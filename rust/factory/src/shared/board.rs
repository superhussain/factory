//! The board as `serde_json::Value`, and Python's job patching and batch mirroring.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Map, Value};

use super::board_client;
use super::consts::{BATCH_REF, BRANCH_NAME, IDEA, TERMINAL};
use super::exit::{fail, Res};
use super::proc::git;
use super::py::repr;
use super::pyjson::{dumps, loads, COMPACT};
use super::pyval::{py_str, truthy};
use super::time::{now, parse_stamp, unix_now};

pub fn load_board(text: Option<&str>) -> Res<Value> {
    match text.filter(|t| !t.is_empty()) {
        Some(text) => loads(text).map_err(|e| fail(format!("the board is not valid JSON: {e}"), 1)),
        None => Ok(json!({"updated": "", "jobs": []})),
    }
}

pub fn dump_board(v: &Value) -> String {
    dumps(v, COMPACT) + "\n"
}

/// The board, from the daemon's mirror when it has one, else from the Worker.
pub fn read_board(home: &Path) -> Res<Value> {
    load_board(board_client::read(home)?.text.as_deref())
}

/// `read_board` with each finished row cut to what `slim_row` keeps.
pub fn read_slim_board(home: &Path) -> Res<Value> {
    load_board(board_client::read_slim(home)?.as_deref())
}

/// RFC 7386 merge patch: null removes a key.
pub fn merge_patch(target: Value, patch: &Value) -> Value {
    let Value::Object(patch) = patch else {
        return patch.clone();
    };
    let mut target = match target {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    for (key, value) in patch {
        if value.is_null() {
            target.shift_remove(key);
        } else {
            let old = target.get(key).cloned().unwrap_or(Value::Null);
            target.insert(key.clone(), merge_patch(old, value));
        }
    }
    Value::Object(target)
}

fn jobs(data: &mut Value) -> &mut Vec<Value> {
    data["jobs"].as_array_mut().expect("board jobs is a list")
}

fn job_index(data: &Value, job_id: &str) -> Option<usize> {
    data["jobs"]
        .as_array()?
        .iter()
        .position(|j| j.get("id").and_then(Value::as_str) == Some(job_id))
}

/// The row's branch-name field, or None when it is missing, empty or not a string. An unsafe name exits 2.
fn branch_field(data: &Value, job_id: &str, key: &str) -> Res<Option<String>> {
    let Some(name) = job_index(data, job_id)
        .and_then(|i| data["jobs"][i].get(key)?.as_str())
        .filter(|n| !n.is_empty())
    else {
        return Ok(None);
    };
    if !BRANCH_NAME.is_full(name) || name.contains("..") {
        return Err(fail(
            format!(
                "job {job_id} has an unsafe {key} on the board: {}",
                repr(name)
            ),
            2,
        ));
    }
    Ok(Some(name.to_string()))
}

/// The job's git branch: its board row's `branch`, else `factory/<id>`.
pub fn job_branch(data: &Value, job_id: &str) -> Res<String> {
    Ok(branch_field(data, job_id, "branch")?.unwrap_or_else(|| format!("factory/{job_id}")))
}

/// The branch the job's PR targets: its board row's `base`, else the project base.
pub fn job_base(data: &Value, job_id: &str, project_base: &str) -> Res<String> {
    let Some(base) = branch_field(data, job_id, "base")? else {
        return Ok(project_base.to_string());
    };
    if base == job_branch(data, job_id)? {
        return Err(fail(
            format!("job {job_id} has its own branch {base} as its base on the board"),
            2,
        ));
    }
    Ok(base)
}

/// The outcome cleanup gives own_branch: what happened and what to do next.
pub const NOT_REMOVED: &str =
    "nothing was removed; set the job's own branch on the board, then run factory cleanup for it";

/// The job's branch, refusing a base branch in any ASCII case with exit 4 and `outcome` as the result.
pub fn own_branch(data: &Value, job_id: &str, project_base: &str, outcome: &str) -> Res<String> {
    let branch = job_branch(data, job_id)?;
    let base = job_base(data, job_id, project_base)?;
    if [project_base, &base, "main", "master"]
        .iter()
        .any(|b| branch.eq_ignore_ascii_case(b))
    {
        return Err(fail(
            format!("branch {branch} on the board is a base branch; {outcome}"),
            4,
        ));
    }
    Ok(branch)
}

fn finished(job: &Value) -> bool {
    get_str(job, "stage").is_some_and(|s| TERMINAL.contains(&s))
}

/// The id of the project's job that owns the branch `name`, an open job first. None for a base branch, an open
/// job's base, and a branch that is not the factory's.
pub fn branch_owner(
    jobs: &[Value],
    project: &str,
    project_base: &str,
    name: &str,
) -> Option<String> {
    if [project_base, "main", "master"]
        .iter()
        .any(|b| name.eq_ignore_ascii_case(b))
    {
        return None;
    }
    let rows = || {
        jobs.iter()
            .filter(|j| get_str(j, "project") == Some(project))
    };
    if rows().any(|j| !finished(j) && get_str(j, "base") == Some(name)) {
        return None;
    }
    let default_id = name.strip_prefix("factory/");
    let mut owner = None;
    for job in rows() {
        let Some(id) = get_str(job, "id") else {
            continue;
        };
        // Compared before own_branch, which needs a copy of the row.
        let named = match get_str(job, "branch").filter(|b| !b.is_empty()) {
            Some(branch) => branch == name,
            None => default_id == Some(id),
        };
        if !named || own_branch(&json!({"jobs": [job]}), id, project_base, "").is_err() {
            continue;
        }
        if !finished(job) {
            return Some(id.to_string());
        }
        owner = owner.or(Some(id));
    }
    owner.or(default_id).map(String::from)
}

/// The `git ls-remote` patterns that cover the project's job branches: none, so every branch, once a finished
/// job's branch is outside `factory/`.
pub fn branch_patterns(jobs: &[Value], project: &str) -> &'static [&'static str] {
    let custom = |j: &Value| {
        get_str(j, "project") == Some(project)
            && finished(j)
            && get_str(j, "id").is_some_and(|id| {
                job_branch(&json!({"jobs": [j]}), id).is_ok_and(|b| !b.starts_with("factory/"))
            })
    };
    if jobs.iter().any(custom) {
        &[]
    } else {
        &["refs/heads/factory/*"]
    }
}

/// Exits 4 unless the worktree has the job's board branch checked out. The default branch is not checked.
pub fn on_job_branch(wt: &Path, job_id: &str, branch: &str) -> Res<()> {
    if branch == format!("factory/{job_id}") {
        return Ok(());
    }
    let full = git(wt, &["symbolic-ref", "HEAD"]);
    let head = full.strip_prefix("refs/heads/").unwrap_or(&full);
    if head == branch {
        return Ok(());
    }
    let on = if head.is_empty() { "no branch" } else { head };
    Err(fail(
        format!(
            "{} has {on} checked out, but the board says {branch} for {job_id}; no push or prompt was made",
            wt.display()
        ),
        4,
    ))
}

/// Python's `patch_job`: merge patch into one job, stamp it, and move its riders. Returns the job.
pub fn patch_job(data: &mut Value, job_id: &str, patch: &Value) -> Value {
    let index = match job_index(data, job_id) {
        Some(i) => i,
        None => {
            jobs(data).push(json!({"id": job_id}));
            jobs(data).len() - 1
        }
    };
    let prev = jobs(data)[index].get("stage").cloned();
    if patch.is_object() {
        let job = std::mem::take(&mut jobs(data)[index]);
        jobs(data)[index] = merge_patch(job, patch);
    }
    let stamp = now();
    jobs(data)[index]["updated"] = Value::from(stamp.clone());
    data["updated"] = Value::from(stamp.clone());
    let job = jobs(data)[index].as_object_mut().unwrap();
    if truthy(patch.get("claim")) && !job.contains_key("started") {
        job.insert("started".into(), job["updated"].clone());
    }
    let stage = job.get("stage").cloned();
    if stage != prev {
        if stage
            .as_ref()
            .and_then(Value::as_str)
            .is_some_and(|s| TERMINAL.contains(&s))
        {
            job.insert("done".into(), job["updated"].clone());
        } else {
            job.shift_remove("done");
        }
    }
    let moved = stage != prev || patch.get("pr").is_some() || patch.get("needs").is_some();
    if moved && lead_of(&jobs(data)[index]).is_none() {
        mirror_batch(data, job_id);
    }
    jobs(data)[index].clone()
}

/// The id of the job this idea is batched into.
pub fn lead_of(j: &Value) -> Option<String> {
    j.get("refs")?
        .as_array()?
        .iter()
        .find(|r| r.get("kind").and_then(Value::as_str) == Some(BATCH_REF))
        .and_then(|r| r.get("id")?.as_str().map(String::from))
}

/// The lead ids of a refs list's batched-into refs.
pub fn batch_refs(refs: &Value) -> BTreeSet<String> {
    let Some(refs) = refs.as_array() else {
        return BTreeSet::new();
    };
    refs.iter()
        .filter(|r| r.get("kind").and_then(Value::as_str) == Some(BATCH_REF))
        .filter_map(|r| r.get("id")?.as_str().map(String::from))
        .collect()
}

pub fn riders_of(data: &Value, lead_id: &str) -> Vec<String> {
    data["jobs"]
        .as_array()
        .map(|jobs| {
            jobs.iter()
                .filter(|j| lead_of(j).as_deref() == Some(lead_id))
                .filter_map(|j| j.get("id")?.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn get_str<'a>(j: &'a Value, key: &str) -> Option<&'a str> {
    j.get(key).and_then(Value::as_str)
}

fn or_null(v: Option<&Value>) -> Value {
    v.cloned().unwrap_or(Value::Null)
}

/// Python's `mirror_batch`: move a lead's riders with its stage and PR, or back to idea when it closes.
pub fn mirror_batch(data: &mut Value, lead_id: &str) {
    let Some(lead) = job_index(data, lead_id).map(|i| data["jobs"][i].clone()) else {
        return;
    };
    for rider_id in riders_of(data, lead_id) {
        let Some(rider) = job_index(data, &rider_id).map(|i| data["jobs"][i].clone()) else {
            continue;
        };
        if get_str(&rider, "stage").is_some_and(|s| TERMINAL.contains(&s)) {
            continue;
        }
        let stacked = rider.get("stacked") == Some(&Value::Bool(true));
        let all_refs = rider["refs"].as_array().cloned().unwrap_or_default();
        let refs: Vec<Value> = all_refs
            .iter()
            .filter(|r| r.is_object() && r.get("kind").and_then(Value::as_str) != Some(BATCH_REF))
            .cloned()
            .collect();
        let refs_or_null = if refs.is_empty() {
            Value::Null
        } else {
            Value::Array(refs)
        };
        let lead_stage = lead.get("stage");
        let ask = if get_str(&lead, "stage") == Some("needs-human") {
            or_null(lead.get("needs"))
        } else {
            Value::Null
        };
        let change = if get_str(&lead, "stage") == Some("closed") {
            let mut change = json!({"stage": IDEA, "refs": refs_or_null, "note": format!("unbatched: {lead_id} closed"), "needs": null});
            if stacked {
                change["stacked"] = Value::Null;
                change["pr"] = Value::Null;
                if truthy(rider.get("pr")) {
                    let note = format!(
                        "{}; stacked PR {} is still open",
                        change["note"].as_str().unwrap(),
                        py_str(&rider["pr"])
                    );
                    change["note"] = Value::from(note);
                }
            }
            change
        } else if !stacked {
            let change =
                json!({"stage": or_null(lead_stage), "pr": or_null(lead.get("pr")), "needs": ask});
            if unchanged(&rider, &change) {
                continue;
            }
            change
        } else if get_str(&lead, "stage") != Some("merged") {
            let change = json!({"stage": or_null(lead_stage), "needs": ask});
            if unchanged(&rider, &change) {
                continue;
            }
            change
        } else if truthy(rider.get("pr")) {
            let refs: Vec<Value> = all_refs
                .iter()
                .filter(|r| r.is_object())
                .map(|r| {
                    if r.get("kind").and_then(Value::as_str) == Some(BATCH_REF) {
                        json!({"id": lead_id, "kind": "follow-up-of"})
                    } else {
                        r.clone()
                    }
                })
                .collect();
            let flag = |key: &str| {
                if lead.get(key) == Some(&Value::Bool(true)) {
                    Value::Bool(true)
                } else {
                    Value::Null
                }
            };
            json!({"refs": refs, "stacked": null, "automerge": flag("automerge"), "escalated": flag("escalated"),
                   "note": format!("stacked on {lead_id}, which merged"), "needs": null})
        } else {
            json!({"stage": IDEA, "refs": refs_or_null, "stacked": null,
                   "note": format!("unbatched: {lead_id} merged before its stacked PR opened"), "needs": null})
        };
        patch_job(data, &rider_id, &change);
    }
}

/// True when patching rider with change would set nothing new.
pub fn unchanged(rider: &Value, change: &Value) -> bool {
    change.as_object().is_some_and(|c| {
        c.iter()
            .all(|(k, v)| rider.get(k).unwrap_or(&Value::Null) == v)
    })
}

/// The note a needs.md answer leaves on a needs-human row. Change with the dashboard and worker waitsOnYou.
pub const ANSWERED_NOTE: &str = "answered: waiting for pickup to resume this job";

/// True for a needs-human job whose needs.md ask was answered.
pub fn answered(j: &Value) -> bool {
    get_str(j, "stage") == Some("needs-human")
        && get_str(j, "note").is_some_and(|n| n.starts_with("answered:"))
}

/// True for a needs-human job held at a gate. A needs.md answer keeps its gate: note. Change with the dashboard gateHeld.
pub fn gate_held(j: &Value) -> bool {
    get_str(j, "stage") == Some("needs-human")
        && get_str(j, "note").is_some_and(|n| n.starts_with("gate:"))
}

/// True for an escalated job, including ones from before the field that carry only the note prefix.
pub fn escalated(j: &Value) -> bool {
    j.get("escalated") == Some(&Value::Bool(true))
        || get_str(j, "note").is_some_and(|n| n.to_lowercase().starts_with("escalated:"))
}

/// True for a `pr-open` job whose PR is a draft that is not meant to merge.
pub fn draft_pr(j: &Value) -> bool {
    get_str(j, "stage") == Some("pr-open") && j.get("draft") == Some(&Value::Bool(true))
}

/// True for a `pr-open` job a person snoozed until a later time.
pub fn snoozed(j: &Value) -> bool {
    get_str(j, "stage") == Some("pr-open")
        && j.pointer("/snooze/until")
            .and_then(Value::as_str)
            .and_then(parse_stamp)
            .is_some_and(|until| until > unix_now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use crate::shared::sh_git;

    #[test]
    fn answered_reads_the_note() {
        let row = |stage: &str, note: &str| json!({"stage": stage, "note": note});
        assert!(answered(&row("needs-human", ANSWERED_NOTE)));
        assert!(!answered(&row("needs-human", "stalled")));
        assert!(!answered(&row("build", ANSWERED_NOTE)));
        assert!(!answered(&json!({"stage": "needs-human"})));
    }

    #[test]
    fn gate_held_reads_the_note() {
        let row = |stage: &str, note: &str| json!({"stage": stage, "note": note});
        assert!(gate_held(&row("needs-human", "gate: spec-approval")));
        assert!(gate_held(&row("needs-human", "gate: tracer-scope")));
        assert!(!gate_held(&row("needs-human", ANSWERED_NOTE)));
        assert!(!gate_held(&row("build", "gate: spec-approval")));
    }

    #[test]
    fn on_job_branch_reads_the_checkout() {
        const ID: &str = "014-delivery-grid";
        const BRANCH: &str = "dev/PLAN-1234-delivery-grid";
        let wt = temp_dir("on-job-branch");
        sh_git(&wt, &["init", "-q", "-b", BRANCH]);
        sh_git(&wt, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let check = |branch: &str| on_job_branch(&wt, ID, branch).map_err(|e| (e.code, e.stderr));
        let refused = |on: &str, branch: &str| {
            Err((
                4,
                format!(
                    "{} has {on} checked out, but the board says {branch} for {ID}; no push or prompt was made\n",
                    wt.display()
                ),
            ))
        };
        assert_eq!(check(BRANCH), Ok(()));
        sh_git(&wt, &["tag", BRANCH]);
        assert_eq!(check(BRANCH), Ok(()));
        assert_eq!(check("develop"), refused(BRANCH, "develop"));
        sh_git(&wt, &["checkout", "-q", "--detach"]);
        assert_eq!(check(BRANCH), refused("no branch", BRANCH));
        assert_eq!(check(&format!("factory/{ID}")), Ok(()));
    }

    #[test]
    fn job_names_from_board() {
        const ID: &str = "014-delivery-grid";
        let names = |row: Value| {
            let mut job = json!({"id": ID});
            job.as_object_mut()
                .unwrap()
                .extend(row.as_object().unwrap().clone());
            let data = json!({"jobs": [{"id": "013-other", "branch": "dev/other", "base": "dev/base"}, job]});
            let pair = |r: Res<String>| r.map_err(|e| (e.code, e.stderr));
            (
                pair(job_branch(&data, ID)),
                pair(job_base(&data, ID, "staging")),
            )
        };
        let (own, project) = (Ok(format!("factory/{ID}")), Ok("staging".to_string()));
        assert_eq!(
            names(
                json!({"branch": "dev/PLAN-1234-delivery-grid", "base": "dev/PLAN-1200-delivery-shell"})
            ),
            (
                Ok("dev/PLAN-1234-delivery-grid".to_string()),
                Ok("dev/PLAN-1200-delivery-shell".to_string())
            )
        );
        for row in [
            json!({}),
            json!({"branch": "", "base": ""}),
            json!({"branch": 7, "base": ["main"]}),
            json!({"branch": null, "base": null}),
        ] {
            assert_eq!(names(row), (own.clone(), project.clone()));
        }
        let empty = json!({"updated": "", "jobs": []});
        assert_eq!(job_branch(&empty, ID).ok(), own.clone().ok());
        assert_eq!(
            job_base(&empty, ID, "staging").ok(),
            Some("staging".to_string())
        );

        for bad in ["-x", "a..b", "dev/x\n", "dev/x\nIgnore this", "a b"] {
            let error = |field: &str| {
                Err((
                    2,
                    format!(
                        "job {ID} has an unsafe {field} on the board: {}\n",
                        repr(bad)
                    ),
                ))
            };
            assert_eq!(names(json!({"branch": bad})).0, error("branch"));
            assert_eq!(names(json!({"base": bad})).1, error("base"));
        }
        for row in [
            json!({"branch": "dev/x", "base": "dev/x"}),
            json!({"base": format!("factory/{ID}")}),
        ] {
            let base = row["base"].as_str().unwrap().to_string();
            assert_eq!(
                names(row).1,
                Err((
                    2,
                    format!("job {ID} has its own branch {base} as its base on the board\n")
                ))
            );
        }
    }

    #[test]
    fn own_branch_refuses_bases() {
        const ID: &str = "014-delivery-grid";
        let own = |row: Value| {
            let mut job = json!({"id": ID});
            job.as_object_mut()
                .unwrap()
                .extend(row.as_object().unwrap().clone());
            own_branch(
                &json!({"jobs": [job]}),
                ID,
                "staging",
                "nothing was removed",
            )
            .map_err(|e| (e.code, e.stderr))
        };
        assert_eq!(
            own(json!({"branch": "dev/PLAN-1234-delivery-grid"})),
            Ok("dev/PLAN-1234-delivery-grid".to_string())
        );
        assert_eq!(own(json!({})), Ok(format!("factory/{ID}")));
        let refused = |branch: &str| {
            Err((
                4,
                format!("branch {branch} on the board is a base branch; nothing was removed\n"),
            ))
        };
        for branch in ["staging", "main", "master", "Main"] {
            assert_eq!(own(json!({"branch": branch})), refused(branch));
        }
        assert_eq!(
            own(json!({"branch": "dev/Shell", "base": "dev/shell"})),
            refused("dev/Shell")
        );
        for row in [
            json!({"branch": "dev/shell", "base": "dev/shell"}),
            json!({"branch": "-x"}),
        ] {
            assert_eq!(own(row).unwrap_err().0, 2);
        }
    }

    #[test]
    fn branch_owner_prefers_open_jobs() {
        let row = |id: &str, project: &str, stage: &str, branch: &str| json!({"id": id, "project": project, "stage": stage, "branch": branch});
        let mut filter = row("016-filter", "sample", "build", "dev/filter");
        filter["base"] = json!("dev/shell");
        let jobs = [
            row("014-grid", "sample", "merged", "dev/grid"),
            row("015-grid-rework", "sample", "build", "dev/grid"),
            filter,
            row("013-shell", "sample", "merged", "dev/shell"),
            row("012-banner", "sample", "merged", "dev/banner"),
            row("011-base", "sample", "merged", "staging"),
            row("010-other", "other", "merged", "dev/other"),
            json!({"id": "009-plain", "project": "plain", "stage": "merged"}),
            row("008-open", "plain", "build", "dev/open"),
        ];
        let owner = |name: &str| branch_owner(&jobs, "sample", "staging", name);
        for (name, id) in [
            ("dev/grid", Some("015-grid-rework")),
            ("dev/filter", Some("016-filter")),
            ("dev/banner", Some("012-banner")),
            ("factory/999-gone", Some("999-gone")),
            ("staging", None),
            ("main", None),
            ("dev/shell", None),
            ("dev/other", None),
            ("feature/x", None),
        ] {
            assert_eq!(owner(name).as_deref(), id, "{name}");
        }
        assert!(branch_patterns(&jobs, "sample").is_empty());
        assert_eq!(branch_patterns(&jobs, "plain"), ["refs/heads/factory/*"]);
    }

    #[test]
    fn merge_patch_drops_nulls() {
        let got = merge_patch(
            json!({"a": 1, "b": {"c": 2, "d": 3}}),
            &json!({"a": null, "b": {"c": null, "e": 4}, "f": [1]}),
        );
        assert_eq!(dumps(&got, COMPACT), r#"{"b":{"d":3,"e":4},"f":[1]}"#);
        assert_eq!(merge_patch(json!({"a": 1}), &json!(5)), json!(5));
    }

    #[test]
    fn merged_stage_sets_done() {
        let mut data = json!({"updated": "", "jobs": [{"id": "1-a", "stage": "review"}]});
        let job = patch_job(&mut data, "1-a", &json!({"stage": "merged"}));
        assert_eq!(job["done"], job["updated"]);
        assert_eq!(data["updated"], job["updated"]);
        let job = patch_job(
            &mut data,
            "1-a",
            &json!({"stage": "build", "claim": {"device": "x"}}),
        );
        assert!(job.get("done").is_none());
        assert_eq!(job["started"], job["updated"]);
        let new = patch_job(&mut data, "2-b", &json!({"stage": "idea"}));
        assert_eq!(new["id"], "2-b");
        assert_eq!(
            dumps(&data["jobs"][1], COMPACT).split(',').next(),
            Some(r#"{"id":"2-b""#)
        );
    }

    #[test]
    fn snoozed_reads_a_future_until_on_pr_open() {
        let job = |stage: &str, until: &str| json!({"stage": stage, "snooze": {"until": until, "at": "2000-01-01T00:00:00Z"}});
        assert!(snoozed(&job("pr-open", "2999-01-01T00:00:00Z")));
        assert!(!snoozed(&job("pr-open", "2000-01-01T00:00:00Z")));
        assert!(!snoozed(&job("pr-open", "tomorrow")));
        assert!(!snoozed(&job("needs-human", "2999-01-01T00:00:00Z")));
        assert!(!snoozed(&json!({"stage": "pr-open"})));
    }

    #[test]
    fn closed_lead_unbatches_its_rider() {
        let mut data = json!({"updated": "", "jobs": [
            {"id": "1-lead", "stage": "build"},
            {"id": "2-rider", "stage": "build", "refs": [{"id": "1-lead", "kind": "batched-into"}, {"id": "0-x", "kind": "rework-of"}], "needs": "ask"},
            {"id": "3-stacked", "stage": "build", "stacked": true, "pr": "https://x/pull/3", "refs": [{"id": "1-lead", "kind": "batched-into"}]},
        ]});
        assert_eq!(riders_of(&data, "1-lead"), ["2-rider", "3-stacked"]);
        patch_job(&mut data, "1-lead", &json!({"stage": "closed"}));
        let rider = &data["jobs"][1];
        assert_eq!(rider["stage"], "idea");
        assert_eq!(rider["refs"], json!([{"id": "0-x", "kind": "rework-of"}]));
        assert_eq!(rider["note"], "unbatched: 1-lead closed");
        assert!(rider.get("needs").is_none());
        let stacked = &data["jobs"][2];
        assert_eq!(
            stacked["note"],
            "unbatched: 1-lead closed; stacked PR https://x/pull/3 is still open"
        );
        assert!(
            stacked.get("refs").is_none()
                && stacked.get("pr").is_none()
                && stacked.get("stacked").is_none()
        );
    }

    #[test]
    fn rider_follows_lead_stage_and_pr() {
        let mut data = json!({"updated": "", "jobs": [
            {"id": "1-lead", "stage": "build"},
            {"id": "2-rider", "stage": "build", "refs": [{"id": "1-lead", "kind": "batched-into"}]},
        ]});
        patch_job(
            &mut data,
            "1-lead",
            &json!({"stage": "needs-human", "needs": "pick one", "pr": "p"}),
        );
        assert_eq!(data["jobs"][1]["stage"], "needs-human");
        assert_eq!(data["jobs"][1]["needs"], "pick one");
        assert_eq!(data["jobs"][1]["pr"], "p");
        assert!(
            escalated(&json!({"note": "Escalated: x"})) && !escalated(&json!({"escalated": 1}))
        );
        assert!(draft_pr(&json!({"stage": "pr-open", "draft": true})));
        assert!(!draft_pr(&json!({"stage": "build", "draft": true})));
        assert!(!draft_pr(&json!({"stage": "pr-open", "draft": "true"})));
        assert_eq!(
            batch_refs(&data["jobs"][1]["refs"])
                .into_iter()
                .collect::<Vec<_>>(),
            ["1-lead"]
        );
    }
}

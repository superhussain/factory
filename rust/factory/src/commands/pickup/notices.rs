use super::*;
use crate::shared::consts::STEER_AT;
use crate::shared::project::safe_job_folder;

pub(super) const STEER_NOTICE: &str = "A person added a steering note to factory job {id} on the dashboard. The next builder dispatch carries it through factory prompt. If your turn ended while work on this job is still owed, continue with the next step now.";
pub(super) const ANSWERS_NOTICE: &str = "A person answered needs.md for factory job {id}. Pull the job, read answers.md as references/needs.md says, then continue with the next step now.";
pub(super) const RESUME_NOTICE: &str =
    "A person resumed pickup for factory job {id}. Continue with the next step now.";

static ANSWERS_LINE: Pattern = Pattern::new(
    r"For needs\.md sha256 ([0-9a-f]{12}), submitted (\S+) from",
    Re::ASCII,
);

/// The claim's session tag when the job's claim is this host's, its agent holds the Paseo claim
/// marker and the tag is six lowercase hex, else None. The claim's age does not matter.
pub(super) fn own_claim_tag(home: &Path, j: &Value, device: &str, agent: &str) -> Option<String> {
    let c = j.get("claim").filter(|c| c.is_object())?;
    let tag = get_str(c, "session")?;
    (get_str(c, "device") == Some(device)
        && paseo_claimed(home, get_str(j, "id")?, agent)
        && tag.len() == 6
        && tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then(|| tag.to_string())
}

/// The newest `at` of the job's agents rows with one of roles, "" when none.
pub(super) fn newest_row_at<'a>(j: &'a Value, roles: &[&str]) -> &'a str {
    j["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| get_str(r, "role").is_some_and(|role| roles.contains(&role)))
        .filter_map(|r| get_str(r, "at"))
        .max()
        .unwrap_or("")
}

/// True when the job's newest steering note is later than every build or steer row.
pub(super) fn steer_due(j: &Value) -> bool {
    let newest = j["steer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| get_str(n, "at"))
        .filter(|at| STEER_AT.is_full(at))
        .max();
    ["spec", "build", "review"].contains(&get_str(j, "stage").unwrap_or(""))
        && newest.is_some_and(|at| at > newest_row_at(j, &["build", "steer"]))
}

/// The job folder, needs.md sha and submitted stamp of the job's local answers.md, or None.
fn answers_line(home: &Path, j: &Value) -> Option<(PathBuf, String, String)> {
    let folder = safe_job_folder(home, get_str(j, "project")?, get_str(j, "id")?).ok()?;
    let text = fs::read_to_string(folder.join("answers.md")).ok()?;
    let found = text.lines().find_map(|l| ANSWERS_LINE.match_start(l))?;
    let (sha12, stamp) = (found.get(1)?.as_str(), found.get(2)?.as_str());
    STEER_AT
        .is_full(stamp)
        .then(|| (folder, sha12.to_string(), stamp.to_string()))
}

/// The submitted stamp of the job's local answers.md, or None.
pub(super) fn answers_stamp(home: &Path, j: &Value) -> Option<String> {
    answers_line(home, j).map(|(_, _, stamp)| stamp)
}

/// The submitted stamp of the job's local answers.md when it answers the local needs.md, or None.
pub(super) fn answered_stamp(home: &Path, j: &Value) -> Option<String> {
    let (folder, sha12, stamp) = answers_line(home, j)?;
    let needs = fs::read(folder.join("needs.md")).ok()?;
    (crate::shared::project::sha(&needs)[..12] == sha12).then_some(stamp)
}

/// <home>/paused-stops/<job-id>, the marker that this host's pickup stopped the job's agent on a pause.
pub(super) fn resume_marker_path(home: &Path, id: &str) -> Option<PathBuf> {
    (JOB_ID.is_full(id) && !id.contains("..")).then(|| home.join("paused-stops").join(id))
}

/// The agent id the job's pause-stop marker names, or None.
pub(super) fn resume_marker(home: &Path, id: &str) -> Option<String> {
    let text = fs::read_to_string(resume_marker_path(home, id)?).ok()?;
    Some(text.trim().to_string())
}

fn remove_resume_marker(home: &Path, id: &str) {
    if let Some(path) = resume_marker_path(home, id) {
        let _ = fs::remove_file(path);
    }
}

/// Send a short notice to the idle or closed linked agent that holds the job's claim on this host
/// for a due resume, needs answer or steering note, one per job per pass.
pub(super) fn notice_send_pass(
    io: &mut Io,
    home: &Path,
    data: &Value,
    device: &str,
    dry: bool,
    statuses: &mut Option<Option<Vec<(Value, Value)>>>,
) -> Res<()> {
    let all = jobs_of(data);
    if !dry {
        let names = fs::read_dir(home.join("paused-stops"))
            .into_iter()
            .flatten();
        for name in names
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
        {
            let gone = all
                .iter()
                .find(|j| get_str(j, "id") == Some(&name))
                .is_none_or(|j| get_str(j, "stage").is_some_and(|s| TERMINAL.contains(&s)));
            if gone {
                remove_resume_marker(home, &name);
            }
        }
    }
    for j in all {
        let (Some(id), Some(project)) = (
            safe_id(j),
            get_str(j, "project").filter(|p| SLUG.is_full(p)),
        ) else {
            continue;
        };
        if gated(j) || paused(j) || closing(j) || lead_of(j).is_some() {
            continue;
        }
        let Some(agent) = paseo_agent(j) else {
            continue;
        };
        let in_flight = get_str(j, "stage").is_some_and(|s| IN_FLIGHT.contains(&s));
        let (kind, notice) = if in_flight && resume_marker(home, id).as_ref() == Some(&agent) {
            ("resume", RESUME_NOTICE)
        } else if in_flight
            && answers_stamp(home, j).is_some_and(|s| s.as_str() > newest_row_at(j, &["answers"]))
        {
            ("answers", ANSWERS_NOTICE)
        } else if steer_due(j) {
            ("steer", STEER_NOTICE)
        } else {
            continue;
        };
        let Some(tag) = own_claim_tag(home, j, device, &agent) else {
            if j.get("claim").and_then(|c| get_str(c, "device")) == Some(device) {
                outln!(
                    io,
                    "skip {kind} {id} {project}: agent {agent} does not hold the claim on {device}"
                );
            }
            continue;
        };
        let agent = match ready_agent(home, j, statuses) {
            Ok(Some((agent, _))) => agent,
            Ok(None) => continue,
            Err(why) => {
                outln!(io, "skip {kind} {id} {project}: {why}");
                continue;
            }
        };
        if dry {
            outln!(io, "would send {kind} {id} {project} to agent {agent}");
            continue;
        }
        if paseo_send(&agent, &notice.replace("{id}", id)) {
            outln!(
                io,
                "sent {kind} {id} {project} to agent {agent} session {tag}"
            );
            record_launch(io, home, id, sent_row(j, &tag, kind));
            if kind == "resume" {
                remove_resume_marker(home, id);
            }
        } else {
            errln!(
                io,
                "pickup could not send {kind} {id} to agent {agent}: paseo send failed; the next run retries"
            );
        }
    }
    Ok(())
}

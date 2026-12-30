//! Earlier decision.md files, kept in the folder of the round each one judged.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::commands::claims::REVIEWERS;
use crate::commands::sync::job_lock;
use crate::shared::exit::Res;
use crate::shared::fs::io_fail;
use crate::shared::py::{splitlines, strip};

/// N in `<prefix>N`, written the way format! writes it, so `round-01` is not round 1.
fn number(name: &str, prefix: &str) -> Option<u32> {
    let n = name.strip_prefix(prefix)?.parse().ok()?;
    (name == format!("{prefix}{n}")).then_some(n)
}

/// Each archived decision as (round, copy, path), oldest first. A missing folder has none.
pub fn archived_decisions(folder: &Path) -> io::Result<Vec<(u32, u32, PathBuf)>> {
    let entries = match fs::read_dir(folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(round) = number(&entry.file_name().to_string_lossy(), "round-") else {
            continue;
        };
        if !entry.path().is_dir() {
            continue;
        }
        for file in fs::read_dir(entry.path())? {
            let file = file?;
            let name = file.file_name().to_string_lossy().into_owned();
            let copy = match name.strip_suffix(".md") {
                Some("decision") => Some(1),
                Some(stem) => number(stem, "decision-").filter(|m| *m >= 2),
                None => None,
            };
            if let Some(copy) = copy.filter(|_| file.path().is_file()) {
                found.push((round, copy, file.path()));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// The decision that counts now: decision.md, or the newest archived one when decision.md is missing
/// or is an archived copy that a pull restored. A decision.md that says ESCALATE or cannot be read
/// always counts.
pub fn decision_in_force(folder: &Path) -> io::Result<Option<PathBuf>> {
    let decision = folder.join("decision.md");
    let bytes = match fs::read(&decision) {
        Ok(bytes) if says_escalate(&String::from_utf8_lossy(&bytes)) => return Ok(Some(decision)),
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Ok(Some(decision)),
    };
    let archived = archived_decisions(folder)?;
    let mut superseded = bytes.is_none();
    for (_, _, path) in &archived {
        superseded = superseded || Some(fs::read(path)?) == bytes;
    }
    if superseded {
        return Ok(archived.into_iter().next_back().map(|(_, _, path)| path));
    }
    Ok(Some(decision))
}

/// The newest archived decision's path in the job folder, when it says ESCALATE.
pub fn archived_escalation(folder: &Path) -> io::Result<Option<String>> {
    let Some((round, _, path)) = archived_decisions(folder)?.pop() else {
        return Ok(None);
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(says_escalate(&String::from_utf8_lossy(&fs::read(&path)?))
        .then(|| format!("round-{round}/{name}")))
}

/// Whether a decision's first non-empty line says ESCALATE.
pub fn says_escalate(text: &str) -> bool {
    splitlines(text, false)
        .into_iter()
        .map(strip)
        .find(|l| !l.is_empty())
        .is_some_and(|l| l.starts_with("ESCALATE"))
}

/// The round a job's current decision.md judged: the newest passing round before the current one,
/// or the current round when that one already has an archived decision or when no earlier round passed.
fn judged_round(rounds: &[Value], archived: &[(u32, u32, PathBuf)]) -> u32 {
    let passed = |round: &Value| {
        REVIEWERS
            .iter()
            .all(|r| matches!(round[*r].as_str(), Some("PASS" | "SKIPPED")))
    };
    let current = rounds.len().max(1);
    let earlier = rounds[..current - 1].iter().rposition(passed);
    earlier
        .map(|i| i as u32 + 1)
        .filter(|p| archived.iter().all(|(round, ..)| round != p))
        .unwrap_or(current as u32)
}

/// Move decision.md into the folder of the round it judged. Returns the newest archived decision.
pub fn archive_decision(
    home: &Path,
    slug: &str,
    job_id: &str,
    job: &Value,
) -> Res<Option<PathBuf>> {
    let _lock = job_lock(home, slug, job_id)?;
    let folder = home.join("jobs").join(slug).join(job_id);
    let archived = archived_decisions(&folder).map_err(|e| io_fail(e, &folder))?;
    let newest = archived.last().map(|(_, _, path)| path.clone());
    let decision = folder.join("decision.md");
    if !decision.is_file() {
        return Ok(newest);
    }
    let bytes = fs::read(&decision).map_err(|e| io_fail(e, &decision))?;
    for (_, _, path) in &archived {
        if fs::read(path).map_err(|e| io_fail(e, path))? == bytes {
            fs::remove_file(&decision).map_err(|e| io_fail(e, &decision))?;
            return Ok(newest);
        }
    }
    let rounds = job["rounds"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let round_folder = folder.join(format!("round-{}", judged_round(rounds, &archived)));
    fs::create_dir_all(&round_folder).map_err(|e| io_fail(e, &round_folder))?;
    let mut target = round_folder.join("decision.md");
    let mut copy = 2;
    while target.exists() {
        target = round_folder.join(format!("decision-{copy}.md"));
        copy += 1;
    }
    fs::rename(&decision, &target).map_err(|e| io_fail(e, &decision))?;
    Ok(Some(target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;
    use serde_json::json;

    const JOB: &str = "001-sample-job";

    /// A home whose sample job holds these files, and the job's folder.
    fn job_home(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
        let home = temp_dir(name);
        let folder = home.join("jobs/sample").join(JOB);
        fs::create_dir_all(&folder).unwrap();
        for (rel, text) in files {
            let path = folder.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        (home, folder)
    }

    fn pass() -> Value {
        json!({"security": "PASS", "ux": "SKIPPED", "ui": "SKIPPED", "code": "PASS"})
    }

    fn archive(home: &Path, rounds: &[Value]) -> Option<PathBuf> {
        archive_decision(home, "sample", JOB, &json!({"rounds": rounds})).unwrap()
    }

    #[test]
    fn decision_archive_picks_the_judged_round() {
        let changes = json!({"security": "PASS", "ux": "PASS", "ui": "PASS", "code": "CHANGES"});
        let first = Some("round-1/decision.md");
        for (rounds, archived, want) in [
            (vec![pass(), pass()], None, "round-1/decision.md"),
            (vec![pass(), changes, pass()], None, "round-1/decision.md"),
            (vec![pass(), pass()], first, "round-2/decision.md"),
            (vec![pass()], first, "round-1/decision-2.md"),
            (vec![], None, "round-1/decision.md"),
        ] {
            let mut files = vec![("decision.md", "CHANGES\nnew\n")];
            files.extend(archived.map(|rel| (rel, "CHANGES\nold\n")));
            let (home, folder) = job_home("archive-round", &files);
            assert_eq!(archive(&home, &rounds), Some(folder.join(want)));
            assert_eq!(
                fs::read_to_string(folder.join(want)).unwrap(),
                "CHANGES\nnew\n"
            );
            assert!(!folder.join("decision.md").exists());
            if let Some(rel) = archived {
                assert_eq!(
                    fs::read_to_string(folder.join(rel)).unwrap(),
                    "CHANGES\nold\n"
                );
            }
            fs::remove_dir_all(home).unwrap();
        }
    }

    #[test]
    fn decision_archive_keeps_a_taken_name() {
        let (home, folder) = job_home(
            "archive-taken",
            &[
                ("decision.md", "third"),
                ("round-1/decision.md", "first"),
                ("round-1/decision-2.md", "second"),
            ],
        );
        let third = folder.join("round-1/decision-3.md");
        assert_eq!(archive(&home, &[pass()]), Some(third.clone()));
        for (rel, text) in [("decision.md", "first"), ("decision-2.md", "second")] {
            let path = folder.join("round-1").join(rel);
            assert_eq!(fs::read_to_string(path).unwrap(), text);
        }
        assert_eq!(fs::read_to_string(third).unwrap(), "third");
    }

    #[test]
    fn decision_archive_removes_a_restored_copy() {
        let (home, folder) = job_home(
            "archive-restored",
            &[
                ("decision.md", "first"),
                ("round-1/decision.md", "first"),
                ("round-2/decision.md", "second"),
            ],
        );
        let newest = Some(folder.join("round-2/decision.md"));
        assert_eq!(archive(&home, &[pass(), pass(), pass()]), newest);
        assert!(!folder.join("decision.md").exists());
        assert!(!folder.join("round-3").exists());
        assert_eq!(archived_decisions(&folder).unwrap().len(), 2);
    }

    #[test]
    fn decision_archive_names_the_newest_again() {
        let (home, folder) = job_home("archive-again", &[]);
        assert_eq!(archive(&home, &[pass()]), None);
        fs::write(folder.join("decision.md"), "CHANGES\n").unwrap();
        let moved = Some(folder.join("round-1/decision.md"));
        assert_eq!(archive(&home, &[pass(), pass()]), moved);
        assert_eq!(archive(&home, &[pass(), pass()]), moved);
    }

    #[test]
    fn decision_archive_orders_rounds_by_number() {
        let (_home, folder) = job_home(
            "archive-order",
            &[
                ("round-10/decision.md", "ESCALATE: needs a person\n"),
                ("round-9/decision-10.md", "x"),
                ("round-9/decision-2.md", "x"),
                ("round-9/decision.md", "x"),
                ("round-9/decision-1.md", "x"),
                ("round-9/decision-pre-rework.md", "x"),
                ("round-011/decision.md", "x"),
                ("rounds/decision.md", "x"),
            ],
        );
        let found: Vec<(u32, u32)> = archived_decisions(&folder)
            .unwrap()
            .into_iter()
            .map(|(round, copy, _)| (round, copy))
            .collect();
        assert_eq!(found, [(9, 1), (9, 2), (9, 10), (10, 1)]);
        let newest = decision_in_force(&folder).unwrap().unwrap();
        assert_eq!(newest, folder.join("round-10/decision.md"));
        assert!(says_escalate(&fs::read_to_string(&newest).unwrap()));
        assert!(archived_decisions(&folder.join("missing"))
            .unwrap()
            .is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn decision_archive_refuses_links() {
        use std::os::unix::fs::symlink;
        let job = json!({"rounds": [pass(), pass()]});
        let (home, folder) = job_home("archive-links", &[]);
        let outside = home.join("elsewhere");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("decision.md"), "CHANGES\n").unwrap();

        symlink(outside.join("decision.md"), folder.join("decision.md")).unwrap();
        let e = archive_decision(&home, "sample", JOB, &job).unwrap_err();
        assert_eq!(e.code, 6);
        assert!(folder.join("decision.md").is_symlink());
        assert!(!folder.join("round-1").exists());

        fs::remove_file(folder.join("decision.md")).unwrap();
        fs::write(folder.join("decision.md"), "ESCALATE\n").unwrap();
        symlink(&outside, folder.join("round-1")).unwrap();
        let e = archive_decision(&home, "sample", JOB, &job).unwrap_err();
        assert_eq!(e.code, 6);
        assert!(folder.join("decision.md").is_file());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }
}

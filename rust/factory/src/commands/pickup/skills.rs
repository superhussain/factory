//! The job skill allowlist: `<home>/job-settings.json` is the device's base Claude Code settings
//! with `skillOverrides` hiding every skill the stage notes do not name.

use super::*;
use std::collections::BTreeSet;

pub(super) const JOB_SETTINGS: &str = "job-settings.json";
pub(super) const JOB_SETTINGS_BASE: &str = "job-settings.base.json";

/// Folder names holding a SKILL.md under each root.
pub(super) fn skill_names(roots: &[PathBuf]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.path().join("SKILL.md").is_file() {
                if let Ok(name) = entry.file_name().into_string() {
                    names.insert(name);
                }
            }
        }
    }
    names
}

/// The known names the notes spell as whole tokens of [A-Za-z0-9_-], case-sensitive.
pub(super) fn named_skills(notes: &[String], known: &BTreeSet<String>) -> BTreeSet<String> {
    notes
        .iter()
        .flat_map(|n| n.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')))
        .filter(|t| known.contains(*t))
        .map(str::to_string)
        .collect()
}

/// (settings, allowed count, hidden count): base with skillOverrides mapping allowed names to
/// name-only and every other known name to user-invocable-only. `factory` keeps its full entry.
pub(super) fn build_job_settings(
    base: &Map<String, Value>,
    known: &BTreeSet<String>,
    allowed: &BTreeSet<String>,
) -> (Value, usize, usize) {
    let mut overrides = Map::new();
    let (mut shown, mut hidden) = (0, 0);
    for name in known.iter().filter(|n| *n != "factory") {
        let level = if allowed.contains(name) {
            shown += 1;
            "name-only"
        } else {
            hidden += 1;
            "user-invocable-only"
        };
        overrides.insert(name.clone(), json!(level));
    }
    let mut settings = base.clone();
    settings.insert("skillOverrides".into(), Value::Object(overrides));
    (Value::Object(settings), shown, hidden)
}

fn skill_roots() -> Vec<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(|h| {
            let h = PathBuf::from(h);
            vec![h.join(".agents/skills"), h.join(".claude/skills")]
        })
        .unwrap_or_default()
}

/// (written, allowed, hidden) after rewriting job-settings.json from the base, or None without one.
pub(super) fn refresh_job_settings(home: &Path) -> Res<Option<(bool, usize, usize)>> {
    let base_path = home.join(JOB_SETTINGS_BASE);
    let text = match read_text(&base_path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fail(os_error(&e, Some(&base_path)), 1)),
    };
    let malformed = || {
        fail(
            format!(
                "cannot read {}: it must be a JSON object with an optional skillOverrides object",
                base_path.display()
            ),
            2,
        )
    };
    let Ok(Value::Object(base)) = loads(&text) else {
        return Err(malformed());
    };
    let mut known = skill_names(&skill_roots());
    match base.get("skillOverrides") {
        None => {}
        Some(Value::Object(o)) => known.extend(o.keys().cloned()),
        Some(_) => return Err(malformed()),
    }
    let mut notes = Vec::new();
    for (slug, _) in paths_of(home)? {
        let Some(Value::Object(stages)) = view_field(home, &slug, "stage_notes")? else {
            continue;
        };
        for note in stages.values().filter_map(Value::as_array).flatten() {
            if let Some(t) = get_str(note, "text") {
                notes.push(t.to_string());
            }
        }
    }
    let allowed = named_skills(&notes, &known);
    let (settings, shown, hidden) = build_job_settings(&base, &known, &allowed);
    let out = home.join(JOB_SETTINGS);
    let new = dumps(&settings, INDENT2) + "\n";
    let written = fs::read(&out).ok().as_deref() != Some(new.as_bytes());
    if written {
        write_file(&out, &new)?;
    }
    Ok(Some((written, shown, hidden)))
}

/// `factory job-settings`: refresh job-settings.json and say what happened.
pub fn job_settings_cmd(_call: &Call) -> Res<()> {
    let home = factory_home()?;
    let Some((written, shown, hidden)) = refresh_job_settings(&home)? else {
        return Err(fail(
            format!(
                "no {}: copy your lean Claude Code settings there to turn on the job skill allowlist",
                home.join(JOB_SETTINGS_BASE).display()
            ),
            2,
        ));
    };
    let verb = if written { "wrote" } else { "unchanged" };
    println!(
        "{verb} {}: {shown} allowed, {hidden} hidden",
        home.join(JOB_SETTINGS).display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::fs::temp_dir;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn job_settings_maps_the_running_example() {
        let six = [
            "huss-mode",
            "ponytail",
            "principle-experience-first",
            "principle-model-the-domain",
            "clarity",
            "unslop",
        ];
        let mut known = set(&six);
        known.extend(set(&["factory", "deslop", "tdd"]));
        let note = "Skills: huss-mode, ponytail, principle-experience-first, \
                    principle-model-the-domain, clarity and unslop."
            .to_string();
        let allowed = named_skills(&[note], &known);
        assert_eq!(allowed, set(&six));
        let mut base = Map::new();
        base.insert("model".into(), json!("example"));
        base.insert("skillOverrides".into(), json!({"tdd": "name-only"}));
        let (settings, shown, hidden) = build_job_settings(&base, &known, &allowed);
        assert_eq!((shown, hidden), (6, 2));
        assert_eq!(settings["model"], json!("example"));
        let overrides = settings["skillOverrides"].as_object().unwrap();
        assert!(!overrides.contains_key("factory"));
        for name in six {
            assert_eq!(overrides[name], json!("name-only"));
        }
        assert_eq!(overrides["deslop"], json!("user-invocable-only"));
        assert_eq!(overrides["tdd"], json!("user-invocable-only"));
    }

    #[test]
    fn job_settings_splits_tokens_case_sensitively() {
        let known = set(&["clarity", "unslop", "tdd", "deslop", "ponytail"]);
        let notes = ["anthropic-skills:unslop,tdd/deslop ponytail Clarity".to_string()];
        assert_eq!(
            named_skills(&notes, &known),
            set(&["unslop", "tdd", "deslop", "ponytail"])
        );
    }

    #[test]
    fn job_settings_reads_skill_folders() {
        let root = temp_dir("job-settings-roots");
        fs::create_dir_all(root.join("clarity")).unwrap();
        fs::write(root.join("clarity/SKILL.md"), "x").unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        assert_eq!(
            skill_names(&[root.clone(), root.join("absent")]),
            set(&["clarity"])
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn job_settings_missing_base_writes_nothing() {
        let home = temp_dir("job-settings-missing");
        assert!(matches!(refresh_job_settings(&home), Ok(None)));
        assert!(!home.join(JOB_SETTINGS).exists());
        let _ = fs::remove_dir_all(&home);
    }
}

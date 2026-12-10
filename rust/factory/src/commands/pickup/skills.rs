//! The job skill allowlist: `<home>/job-settings.json` is the device's base Claude Code settings
//! with `skillOverrides` hiding every skill the stage notes do not name.

use super::*;
use crate::shared::home::runtime_path;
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

/// Claude Code's skillOverrides levels, from most shown to most hidden.
const LEVELS: [&str; 4] = ["on", "name-only", "user-invocable-only", "off"];

/// The base level when it is a known level that hides more than computed, else computed.
fn stricter<'a>(computed: &'a str, base: Option<&'a Value>) -> &'a str {
    let rank = |l: &str| LEVELS.iter().position(|x| *x == l);
    match base.and_then(Value::as_str) {
        Some(b) if rank(b) > rank(computed) => b,
        _ => computed,
    }
}

/// (settings, allowed count, hidden count): base with skillOverrides mapping allowed names to
/// name-only and every other known name to user-invocable-only, unless the base level is stricter.
/// A base `factory` entry is kept as is, and none is added. A `hooks.PostToolUse` entry running
/// nudge follows the base entries, unless an equal one is already there.
pub(super) fn build_job_settings(
    base: &Map<String, Value>,
    known: &BTreeSet<String>,
    allowed: &BTreeSet<String>,
    nudge: &str,
) -> (Value, usize, usize) {
    let empty = Map::new();
    let base_overrides = base
        .get("skillOverrides")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut overrides = Map::new();
    let (mut shown, mut hidden) = (0, 0);
    for name in known {
        if name == "factory" {
            if let Some(v) = base_overrides.get(name) {
                overrides.insert(name.clone(), v.clone());
            }
            continue;
        }
        let computed = if allowed.contains(name) {
            "name-only"
        } else {
            "user-invocable-only"
        };
        let level = stricter(computed, base_overrides.get(name));
        if level == "name-only" {
            shown += 1;
        } else {
            hidden += 1;
        }
        overrides.insert(name.clone(), json!(level));
    }
    let mut settings = base.clone();
    settings.insert("skillOverrides".into(), Value::Object(overrides));
    let entry = json!({
        "matcher": "Bash|Read|TaskOutput",
        "hooks": [{"type": "command", "command": nudge, "timeout": 10}]
    });
    let mut hooks = base
        .get("hooks")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut post = hooks
        .get("PostToolUse")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !post.contains(&entry) {
        post.push(entry);
    }
    hooks.insert("PostToolUse".into(), Value::Array(post));
    settings.insert("hooks".into(), Value::Object(hooks));
    (Value::Object(settings), shown, hidden)
}

pub(super) fn skill_roots() -> Vec<PathBuf> {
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
pub(super) fn refresh_job_settings(
    home: &Path,
    roots: &[PathBuf],
) -> Res<Option<(bool, usize, usize)>> {
    let base_path = home.join(JOB_SETTINGS_BASE);
    let text = match read_text(&base_path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fail(os_error(&e, Some(&base_path)), 1)),
    };
    let malformed = || {
        fail(
            format!(
                "cannot read {}: it must be a JSON object with an optional skillOverrides object and an optional hooks object whose PostToolUse is a list",
                base_path.display()
            ),
            2,
        )
    };
    let Ok(Value::Object(base)) = loads(&text) else {
        return Err(malformed());
    };
    let mut known = skill_names(roots);
    match base.get("skillOverrides") {
        None => {}
        Some(Value::Object(o)) => known.extend(o.keys().cloned()),
        Some(_) => return Err(malformed()),
    }
    match base.get("hooks") {
        None => {}
        Some(Value::Object(h)) if h.get("PostToolUse").is_none_or(Value::is_array) => {}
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
    let nudge = format!(
        "{} poll-nudge",
        shlex_quote(&runtime_path()?.to_string_lossy())
    );
    let (settings, shown, hidden) = build_job_settings(&base, &known, &allowed, &nudge);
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
    let Some((written, shown, hidden)) = refresh_job_settings(&home, &skill_roots())? else {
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
            "alpha-skill",
            "beta-skill",
            "gamma-skill",
            "delta-skill",
            "epsilon-skill",
            "zeta-skill",
        ];
        let mut known = set(&six);
        known.extend(set(&["factory", "deslop", "tdd"]));
        let note = "Skills: alpha-skill, beta-skill, gamma-skill, \
                    delta-skill, epsilon-skill and zeta-skill."
            .to_string();
        let allowed = named_skills(&[note], &known);
        assert_eq!(allowed, set(&six));
        let mut base = Map::new();
        base.insert("model".into(), json!("example"));
        base.insert("skillOverrides".into(), json!({"tdd": "name-only"}));
        let (settings, shown, hidden) = build_job_settings(&base, &known, &allowed, "f poll-nudge");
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
    fn job_settings_keeps_stricter_base_levels() {
        let known = set(&["alpha-skill", "beta-skill", "tdd", "factory"]);
        let allowed = set(&["alpha-skill", "tdd"]);
        let mut base = Map::new();
        base.insert(
            "skillOverrides".into(),
            json!({"alpha-skill": "off", "beta-skill": "on", "tdd": "bogus", "factory": "name-only"}),
        );
        let (settings, shown, hidden) = build_job_settings(&base, &known, &allowed, "f poll-nudge");
        assert_eq!((shown, hidden), (1, 2));
        assert_eq!(
            settings["skillOverrides"],
            json!({
                "alpha-skill": "off",
                "beta-skill": "user-invocable-only",
                "factory": "name-only",
                "tdd": "name-only"
            })
        );
    }

    #[test]
    fn job_settings_adds_poll_nudge_hook() {
        let kept = json!({"matcher": "Edit", "hooks": [{"type": "command", "command": "fmt"}]});
        let mut base = Map::new();
        base.insert(
            "hooks".into(),
            json!({"PostToolUse": [kept.clone()], "Stop": [kept.clone()]}),
        );
        let (settings, ..) = build_job_settings(&base, &set(&[]), &set(&[]), "'/opt/f' poll-nudge");
        let entry = json!({
            "matcher": "Bash|Read|TaskOutput",
            "hooks": [{"type": "command", "command": "'/opt/f' poll-nudge", "timeout": 10}]
        });
        assert_eq!(settings["hooks"]["PostToolUse"], json!([kept, entry]));
        assert_eq!(settings["hooks"]["Stop"], json!([kept]));
        let again = settings.as_object().unwrap();
        let (twice, ..) = build_job_settings(again, &set(&[]), &set(&[]), "'/opt/f' poll-nudge");
        assert_eq!(twice["hooks"], settings["hooks"]);
        let (fresh, ..) = build_job_settings(&Map::new(), &set(&[]), &set(&[]), "f poll-nudge");
        assert_eq!(fresh["hooks"]["PostToolUse"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn job_settings_splits_tokens_case_sensitively() {
        let known = set(&["clarity", "unslop", "tdd", "deslop", "beta-skill"]);
        let notes = ["anthropic-skills:unslop,tdd/deslop beta-skill Clarity".to_string()];
        assert_eq!(
            named_skills(&notes, &known),
            set(&["unslop", "tdd", "deslop", "beta-skill"])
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
        assert!(matches!(refresh_job_settings(&home, &[]), Ok(None)));
        assert!(!home.join(JOB_SETTINGS).exists());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn job_settings_malformed_base_exits_2() {
        let home = temp_dir("job-settings-malformed");
        for base in [
            "[1]",
            r#"{"skillOverrides": 1}"#,
            r#"{"hooks": []}"#,
            r#"{"hooks": {"PostToolUse": {}}}"#,
        ] {
            fs::write(home.join(JOB_SETTINGS_BASE), base).unwrap();
            let e = refresh_job_settings(&home, &[]).unwrap_err();
            assert_eq!(e.code, 2, "{base}");
            assert!(e.stderr.contains("must be a JSON object"), "{base}");
        }
        assert!(!home.join(JOB_SETTINGS).exists());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn job_settings_writes_then_leaves_unchanged() {
        let home = temp_dir("job-settings-unchanged");
        fs::create_dir_all(home.join("skills/alpha-skill")).unwrap();
        fs::write(home.join("skills/alpha-skill/SKILL.md"), "x").unwrap();
        let roots = [home.join("skills")];
        fs::write(home.join(JOB_SETTINGS_BASE), r#"{"model": "example"}"#).unwrap();
        let (written, shown, hidden) = refresh_job_settings(&home, &roots).unwrap().unwrap();
        assert_eq!((written, shown, hidden), (true, 0, 1));
        let text = fs::read_to_string(home.join(JOB_SETTINGS)).unwrap();
        let settings = loads(&text).unwrap();
        assert_eq!(settings["model"], json!("example"));
        assert_eq!(
            settings["skillOverrides"],
            json!({"alpha-skill": "user-invocable-only"})
        );
        let command = settings["hooks"]["PostToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(command.ends_with(" poll-nudge"), "{command}");
        assert_eq!(
            refresh_job_settings(&home, &roots).unwrap(),
            Some((false, shown, hidden))
        );
        assert_eq!(fs::read_to_string(home.join(JOB_SETTINGS)).unwrap(), text);
        let _ = fs::remove_dir_all(&home);
    }
}

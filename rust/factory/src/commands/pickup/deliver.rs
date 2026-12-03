use super::*;

/// The job's linked Paseo agent and its state: "foreign" on another server, "unanswered" when
/// paseo ls failed, else its status here. statuses caches the paseo ls answer for one pass.
pub(super) fn linked_agent(
    j: &Value,
    statuses: &mut Option<Option<Vec<(Value, Value)>>>,
) -> (Option<String>, Option<String>) {
    let Some(agent) = paseo_agent(j) else {
        return (None, None);
    };
    let same = match (j["paseo"].get("server"), host_paseo_server()) {
        (None | Some(Value::Null), None) => true,
        (Some(Value::String(s)), Some(here)) => *s == here,
        _ => false,
    };
    if !same {
        return (Some(agent), Some("foreign".into()));
    }
    let known = statuses.get_or_insert_with(paseo_statuses);
    let state = match known {
        None => Some("unanswered".into()),
        Some(list) => status_of(list, &agent),
    };
    (Some(agent), state)
}

/// The JSON rows a paseo listing prints, or None when paseo can't answer.
fn paseo_rows(args: &[&str]) -> Option<Vec<Value>> {
    let exe = paseo_bin()?;
    let home = std::env::var("PASEO_HOME").unwrap_or_default();
    let mut argv = vec![exe.as_str()];
    argv.extend(args);
    if !home.is_empty() {
        argv.extend(["--home", home.as_str()]);
    }
    let r = paseo_capture(&argv, Duration::from_secs(20)).ok()?;
    loads(&r.stdout)
        .ok()
        .filter(|_| r.code == 0)?
        .as_array()
        .cloned()
}

/// The job's active Paseo workspace: the linked agent's, else that of the first agent labelled
/// with the job, or None.
pub(super) fn job_workspace(job_id: &str, linked: Option<&str>) -> Option<String> {
    #[cfg(test)]
    if let Some(f) = fake!(job_workspace) {
        return f(job_id, linked);
    }
    let active: Vec<Value> = paseo_rows(&["workspace", "ls", "--json"])?
        .iter()
        .filter_map(|w| w.get("workspaceId").cloned())
        .collect();
    let agents = paseo_rows(&["ls", "-a", "-g", "--json"])?;
    let workspace_of = |a: &Value| {
        get_str(a, "workspaceId")
            .filter(|w| active.iter().any(|x| x == w))
            .filter(|w| PASEO_ID.is_full(w) && !w.starts_with('-'))
            .map(String::from)
    };
    linked
        .and_then(|l| agents.iter().find(|a| get_str(a, "id") == Some(l)))
        .and_then(workspace_of)
        .or_else(|| {
            agents
                .iter()
                .filter(|a| a["labels"]["factory-job"] == job_id)
                .find_map(workspace_of)
        })
}

/// A `paseo run --new-workspace` argv rewritten to run in workspace wks, or None for any other.
pub(super) fn in_workspace(argv: &[String], wks: &str) -> Option<Vec<String>> {
    let run = argv.iter().position(|a| a == "run")?;
    if basename(&argv[0]) != "paseo" || !argv.iter().any(|a| a == "--new-workspace") {
        return None;
    }
    let dropped = [
        "--new-workspace",
        "--worktree-mode",
        "--worktree-slug",
        "--new-branch",
        "--base",
        "--branch",
        "--cwd",
    ];
    let mut out = argv[..=run].to_vec();
    out.extend(["--workspace".to_string(), wks.to_string()]);
    let mut rest = argv[run + 1..].iter();
    while let Some(a) = rest.next() {
        if dropped.contains(&a.as_str()) {
            rest.next();
        } else {
            out.push(a.clone());
        }
    }
    Some(out)
}

/// launch_idea in the job's active workspace when it has one, plus the workspace it reused.
pub(super) fn launch_job(
    home: &Path,
    entry: &Entry,
    route: &str,
    argv: &[String],
    env: &[(String, String)],
    linked: Option<&str>,
) -> Res<(bool, Option<String>, PathBuf, Option<String>)> {
    let reused =
        job_workspace(&entry.id, linked).and_then(|wks| Some((in_workspace(argv, &wks)?, wks)));
    let (argv, wks) = match reused {
        Some((argv, wks)) => (argv, Some(wks)),
        None => (argv.to_vec(), None),
    };
    let (ok, detail, log_path) = launch_idea(home, entry, route, &argv, env)?;
    Ok((ok, detail, log_path, wks))
}

/// A launch row marked with how it was delivered: in workspace wks, or in a new one.
pub(super) fn delivered(mut row: Value, wks: &Option<String>) -> Value {
    match wks {
        Some(wks) => {
            row["delivery"] = "workspace".into();
            row["workspace"] = wks.clone().into();
        }
        None => row["delivery"] = "new".into(),
    }
    row
}

/// The launched-line tail for a reused workspace.
pub(super) fn in_workspace_tail(wks: &Option<String>) -> String {
    wks.as_ref()
        .map_or(String::new(), |w| format!(" in workspace {w}"))
}

/// The agents row for a command sent to the job's own Paseo agent.
pub(super) fn sent_row(job: &Value, tag: &str, role: &str) -> Value {
    let link = json!({"server": job["paseo"]["server"], "agent": job["paseo"]["agent"]});
    let prior = job
        .get("agents")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().rev().find(|r| r.get("paseo") == Some(&link)));
    let mut row = json!({"role": role});
    for k in ["harness", "model", "effort"] {
        if let Some(v) = prior.and_then(|p| p.get(k)).filter(|v| v.is_string()) {
            row[k] = v.clone();
        }
    }
    row["via"] = "paseo".into();
    row["session"] = tag.into();
    row["paseo"] = link;
    row["delivery"] = "sent".into();
    row
}

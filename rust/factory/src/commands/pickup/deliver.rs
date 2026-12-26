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

/// linked_agent, except that an agent on this server without the job's paseo-claims marker reads as no linked agent.
pub(super) fn claimed_linked_agent(
    home: &Path,
    j: &Value,
    statuses: &mut Option<Option<Vec<(Value, Value)>>>,
) -> (Option<String>, Option<String>) {
    let (agent, state) = linked_agent(j, statuses);
    let Some(name) = agent.as_deref() else {
        return (None, None);
    };
    let claimed = get_str(j, "id").is_some_and(|id| paseo_claimed(home, id, name));
    if state.as_deref() == Some("foreign") || claimed {
        (agent, state)
    } else {
        (None, None)
    }
}

/// The linked agent that may take a send and whether it is idle (else closed), None when the job
/// has no linked agent here, or the skip reason when its agent can't take one.
pub(super) fn ready_agent(
    home: &Path,
    j: &Value,
    statuses: &mut Option<Option<Vec<(Value, Value)>>>,
) -> Result<Option<(String, bool)>, String> {
    let (Some(agent), state) = claimed_linked_agent(home, j, statuses) else {
        return Ok(None);
    };
    match state.as_deref() {
        None | Some("foreign") => Ok(None),
        Some("unanswered") => Err("paseo ls failed".into()),
        Some("closed") => Ok(Some((agent, false))),
        Some("idle") => match awaits_permission(&agent) {
            Some(false) => Ok(Some((agent, true))),
            Some(true) => Err(format!("agent {agent} waits at a permission dialog")),
            None => Err(format!("agent {agent} permission state unknown")),
        },
        Some(other) => Err(format!("agent {agent} is {other}")),
    }
}

/// Send each approved start whose linked agent holds its claim to that agent, and print a skip
/// line for each whose linked agent holds its claim but can't take a send. Returns those ids;
/// pickup_pass leaves them out.
#[allow(clippy::too_many_arguments)]
pub(super) fn approved_send_pass(
    io: &mut Io,
    home: &Path,
    data: &Value,
    device: &str,
    minutes: u32,
    paths: &[(String, String)],
    settings: &mut Cache,
    dry: bool,
    statuses: &mut Option<Option<Vec<(Value, Value)>>>,
    hosts: &HostWatch,
) -> Res<Vec<String>> {
    let all = jobs_of(data);
    let mut acted = Vec::new();
    for j in all.iter().filter(|j| approved_start(j)) {
        let (Some(id), Some(project), Some(agent)) = (
            safe_id(j),
            get_str(j, "project").filter(|p| !p.is_empty()),
            paseo_agent(j),
        ) else {
            continue;
        };
        if gated(j)
            || paused(j)
            || closing(j)
            || tracer_building(j)
            || waiting_until(j).is_some()
            || waiting_on(j, all).is_some()
            || pickup_reason(io, home, project, paths, settings, device, dry)?.is_some()
        {
            continue;
        }
        let claim = claims::blocking(Some(j), device, "", minutes)?;
        let own = claim.as_ref().is_some_and(|c| {
            get_str(c, "device") == Some(device) && paseo_claimed(home, id, &agent)
        });
        if claim.is_some() && !own || hosts.holds(j)?.is_some() {
            continue;
        }
        let (agent, idle) = match ready_agent(home, j, statuses) {
            Ok(Some(ready)) if own => ready,
            Ok(_) => continue,
            Err(why) => {
                if own {
                    outln!(io, "skip {id} {project}: {why}");
                    acted.push(id.to_string());
                }
                continue;
            }
        };
        acted.push(id.to_string());
        // Pickup mints six lowercase hex; any other tag on the board stays out of the prompt.
        let tag = get_str(claim.as_ref().unwrap(), "session").unwrap_or_default();
        if tag.len() != 6 || !tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            outln!(io, "skip {id} {project}: claim session tag is malformed");
            continue;
        }
        if idle && already_sent(j, tag) {
            outln!(
                io,
                "skip {id} {project}: recover already sent to agent {agent} session {tag}"
            );
            continue;
        }
        if dry {
            outln!(io, "would send {id} {project} to agent {agent}");
            continue;
        }
        if !send_recover(io, home, j, project, &agent, idle, tag) && !idle {
            recover_launch(io, home, j, device, paths, tag)?;
        }
    }
    Ok(acted)
}

/// Send `/factory recover <id> --session <tag>` to the job's agent and record the sent row, or
/// print why the send failed and what follows. True when it was sent.
pub(super) fn send_recover(
    io: &mut Io,
    home: &Path,
    j: &Value,
    project: &str,
    agent: &str,
    idle: bool,
    tag: &str,
) -> bool {
    let id = get_str(j, "id").unwrap();
    if paseo_send(
        agent,
        &launch_prompt(&format!("/factory recover {id} --session {tag}")),
    ) {
        outln!(io, "sent {id} {project} to agent {agent} session {tag}");
        record_launch(io, home, id, sent_row(j, tag, "orchestrator"));
        return true;
    }
    let next = if idle {
        "the next run retries"
    } else {
        "launching a new session"
    };
    errln!(
        io,
        "pickup could not send {id} to agent {agent}: paseo send failed; {next}"
    );
    false
}

/// Launch /factory recover for an approved start under the claim tag it already holds.
fn recover_launch(
    io: &mut Io,
    home: &Path,
    j: &Value,
    device: &str,
    paths: &[(String, String)],
    tag: &str,
) -> Res<()> {
    let id = get_str(j, "id").unwrap();
    let Some(route) = pick_route(home)? else {
        outln!(io, "{}", no_route_line(home)?);
        return Ok(());
    };
    let template = route_launcher(home, &route)?;
    let (experiment, limited) = load_experiment(home)?;
    let project = get_str(j, "project").unwrap();
    if let (Some(e), Some(until)) = (&experiment, &limited) {
        if job_arm(Some(j), Some(e)).as_deref() == Some("b") {
            outln!(
                io,
                "skip {id} {project}: experiment {} limited until {until}",
                e.name
            );
            return Ok(());
        }
    }
    let entry = Entry {
        id: id.into(),
        project: project.into(),
        repo_path: lookup(paths, project).unwrap().into(),
        session: tag.into(),
    };
    let mut release = || release_pickup_claim(home, id, device, tag);
    launch_entry(
        io,
        home,
        Some(j),
        &entry,
        &route,
        &template,
        experiment.as_ref(),
        launch_prompt(&format!("/factory recover {id} --session {tag}")),
        device,
        &mut release,
        false,
    )?;
    Ok(())
}

/// True when a person's board action put this job in pickup's queue.
pub(super) fn action_row(j: &Value, device: &str) -> bool {
    approved_start(j) || moved_here(j, device) || prioritized(j)
}

/// Print `wait <id> <project>: <reason>` for each of rows not in done: its project's pickup
/// setting when the project is not eligible here, else reason(project).
pub(super) fn wait_lines(
    io: &mut Io,
    rows: &[&Value],
    done: &[String],
    eligible: &[String],
    settings: &Cache,
    device: &str,
    reason: &dyn Fn(&str) -> String,
) {
    for j in rows {
        let (id, slug) = (text_of(j.get("id")), text_of(j.get("project")));
        if done.contains(&id) {
            continue;
        }
        let why = if eligible.contains(&slug) {
            reason(&slug)
        } else {
            settings_reason(&settings[&slug], device).unwrap_or_default()
        };
        outln!(io, "wait {id} {slug}: {why}");
    }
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

/// The job's active Paseo workspace, as pick_workspace chooses it from paseo's lists, or None.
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
    pick_workspace(job_id, linked, &active, &agents)
}

/// The workspace to reuse for job_id: the linked agent's when that agent is labelled
/// factory-job=job_id, else the first labelled agent's, kept only when active lists it.
pub(super) fn pick_workspace(
    job_id: &str,
    linked: Option<&str>,
    active: &[Value],
    agents: &[Value],
) -> Option<String> {
    let workspace_of = |a: &Value| {
        get_str(a, "workspaceId")
            .filter(|w| active.iter().any(|x| x == w))
            .filter(|w| PASEO_ID.is_full(w) && !w.starts_with('-'))
            .map(String::from)
    };
    linked
        .and_then(|l| agents.iter().find(|a| get_str(a, "id") == Some(l)))
        .filter(|a| a["labels"]["factory-job"] == job_id)
        .and_then(workspace_of)
        .or_else(|| {
            agents
                .iter()
                .filter(|a| a["labels"]["factory-job"] == job_id)
                .find_map(workspace_of)
        })
}

/// Where `run` sits in a `paseo run --new-workspace` argv, or None for any other.
fn new_workspace_run(argv: &[String]) -> Option<usize> {
    let run = argv.iter().position(|a| a == "run")?;
    (basename(&argv[0]) == "paseo" && argv.iter().any(|a| a == "--new-workspace")).then_some(run)
}

/// A `paseo run --new-workspace` argv, with `run` at index run, rewritten to run in workspace wks.
fn in_workspace(argv: &[String], run: usize, wks: &str) -> Vec<String> {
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
    out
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
    let reused = new_workspace_run(argv).and_then(|run| {
        let wks = job_workspace(&entry.id, linked)?;
        Some((in_workspace(argv, run, &wks), wks))
    });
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

/// The job's Paseo link as an agents row stores it.
fn paseo_link(job: &Value) -> Value {
    json!({"server": job["paseo"]["server"], "agent": job["paseo"]["agent"]})
}

/// True when the job's agents already record recover sent under tag to its linked agent. Pickup
/// checks it only for an idle agent, so a closed agent is sent again.
fn already_sent(j: &Value, tag: &str) -> bool {
    let link = paseo_link(j);
    j["agents"].as_array().is_some_and(|rows| {
        rows.iter().any(|r| {
            r["role"] == "orchestrator"
                && r["delivery"] == "sent"
                && r["session"] == tag
                && r["paseo"] == link
        })
    })
}

/// The agents row for a command sent to the job's own Paseo agent.
pub(super) fn sent_row(job: &Value, tag: &str, role: &str) -> Value {
    let link = paseo_link(job);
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

/// `<home>/logs/daemon/actions.lock`, held until the file drops, so a pass and an `--actions` run
/// never act on the board at once. Blocks while the other holds it.
pub(super) fn actions_lock(home: &Path) -> Res<fs::File> {
    let dir = daemon::lock_dir(home);
    let path = dir.join("actions.lock");
    let file = fs::create_dir_all(&dir)
        .and_then(|_| {
            fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)
        })
        .map_err(|e| fail(os_error(&e, Some(&path)), 1))?;
    file.lock()
        .map_err(|e| fail(os_error(&e, Some(&path)), 1))?;
    Ok(file)
}

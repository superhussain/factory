use super::*;

/// A pass that launches at most one session per run: deny notes, close-out, resolve or answers.
pub(super) struct OneLaunch<'a> {
    pub(super) noun: &'a str,
    /// The command's own name in the one-per-run line: deny-notes, close-out, resolve or answers.
    pub(super) command_name: &'a str,
    /// The agents row role of a send to the linked agent: deny-notes, close-out, resolve or answers.
    pub(super) role: &'a str,
    pub(super) jobs: Vec<Value>,
    pub(super) skip: &'a dyn Fn(&mut Io, &Value, &mut Cache) -> Res<Option<String>>,
    pub(super) command: &'a dyn Fn(&Value) -> String,
    pub(super) claim: &'a dyn Fn(&str) -> Res<Option<String>>,
    /// Undoes claim after a failed delivery, given the job id and the tag claim returned.
    pub(super) release: &'a dyn Fn(&str, &str) -> Res<Parked>,
    /// The agents row role of a new session, or None to record no row.
    pub(super) launch_role: Option<&'a str>,
}

pub(super) fn one_launch_pass(
    io: &mut Io,
    home: &Path,
    paths: &[(String, String)],
    settings: &mut Cache,
    dry: bool,
    pass: OneLaunch,
) -> Res<()> {
    let noun = pass.noun;
    let values = |j: &Value, session: &str, route: &Route| {
        let id = get_str(j, "id").unwrap();
        let project = get_str(j, "project").unwrap();
        let entry = Entry {
            id: id.into(),
            project: project.into(),
            repo_path: lookup(paths, project).unwrap().into(),
            session: session.into(),
        };
        Given::new(
            &entry,
            route_values(route),
            launch_prompt(&format!(
                "/factory {} {id} --session {session}",
                (pass.command)(j)
            )),
        )
    };
    let launch = |io: &mut Io, j: &Value, tag: &str, route: &Route| -> Res<()> {
        let (id, project) = (get_str(j, "id").unwrap(), get_str(j, "project").unwrap());
        let template = match route_launcher(home, route) {
            Ok(t) => t,
            Err(e) => {
                (pass.release)(id, tag)?;
                return Err(e);
            }
        };
        let given = values(j, tag, route);
        let argv = launcher_argv(&template, &given);
        let env = launch_env(&given, &route.provider, &route.model);
        let launched = launch_job(
            home,
            &given_entry(&given),
            &route.name,
            &argv,
            &env,
            paseo_agent(j).as_deref(),
        );
        if launched.is_err() {
            (pass.release)(id, tag)?;
        }
        let (ok, detail, log_path, wks) = launched?;
        if ok {
            outln!(
                io,
                "launched {noun} {id} {project} on {} session {tag}{}",
                route.name,
                in_workspace_tail(&wks)
            );
            if let Some(role) = pass.launch_role {
                let mut row = delivered(launch_row(&given, &argv, tag), &wks);
                row["role"] = role.into();
                record_launch(io, home, id, row);
            }
        } else {
            let mut release = || (pass.release)(id, tag);
            let failed = launch_failed(
                io,
                home,
                &route.name,
                id,
                &detail.unwrap_or_default(),
                &log_path,
                &mut release,
                false,
                false,
                None,
            );
            // It can fail on the log or the limits file before it releases.
            if failed.is_err() {
                (pass.release)(id, tag)?;
            }
            failed?;
        }
        Ok(())
    };
    let mut statuses = None;
    let mut ready = false;
    for j in &pass.jobs {
        let id = get_str(j, "id").unwrap();
        let mut line = (pass.skip)(io, j, settings)?;
        if line.is_none() && ready {
            line = Some(format!(
                "wait {noun} {id} {}: one {} launch per run",
                text_of(j.get("project")),
                pass.command_name
            ));
        } else if line.is_none() {
            let project = get_str(j, "project").unwrap();
            match ready_agent(home, j, &mut statuses) {
                Err(why) => {
                    outln!(io, "skip {noun} {id} {project}: {why}");
                    continue;
                }
                Ok(Some((agent, idle))) => {
                    ready = true;
                    if dry {
                        outln!(io, "would send {noun} {id} {project} to agent {agent}");
                        continue;
                    }
                    let Some(tag) = (pass.claim)(id)? else {
                        continue;
                    };
                    let command = format!("/factory {} {id} --session {tag}", (pass.command)(j));
                    if paseo_send(&agent, &launch_prompt(&command)) {
                        outln!(
                            io,
                            "sent {noun} {id} {project} to agent {agent} session {tag}"
                        );
                        record_launch(io, home, id, sent_row(j, &tag, pass.role));
                        continue;
                    }
                    let next = if idle {
                        "the next run retries"
                    } else {
                        "launching a new session"
                    };
                    errln!(
                        io,
                        "pickup could not send {noun} {id} to agent {agent}: paseo send failed; {next}"
                    );
                    if idle {
                        (pass.release)(id, &tag)?;
                        continue;
                    }
                    let picked = pick_route(home);
                    if !matches!(picked, Ok(Some(_))) {
                        (pass.release)(id, &tag)?;
                    }
                    let Some(route) = picked? else {
                        outln!(io, "{}", no_route_line(home)?);
                        continue;
                    };
                    launch(io, j, &tag, &route)?;
                    continue;
                }
                Ok(None) => {}
            }
            ready = true;
            let route = pick_route(home)?;
            let Some(route) = route else {
                outln!(io, "{}", no_route_line(home)?);
                continue;
            };
            let template = route_launcher(home, &route)?;
            if dry {
                outln!(
                    io,
                    "would launch {noun} {id} {project} on {}: {}",
                    route.name,
                    shlex_join(&launcher_argv(&template, &values(j, "<session>", &route)))
                );
                continue;
            }
            let Some(tag) = (pass.claim)(id)? else {
                continue;
            };
            launch(io, j, &tag, &route)?;
            continue;
        }
        outln!(io, "{}", line.unwrap());
    }
    Ok(())
}

pub(super) fn given_entry(given: &Given) -> Entry {
    Entry {
        id: given.id.clone(),
        project: given.project.clone(),
        repo_path: given.repo_path.clone(),
        session: given.session.clone(),
    }
}

/// The skip line shared by the one-launch passes: no project, no checkout, a gate, a fresh claim.
#[allow(clippy::too_many_arguments)]
pub(super) fn one_launch_skip(
    io: &mut Io,
    home: &Path,
    j: &Value,
    noun: &str,
    device: &str,
    minutes: u32,
    paths: &[(String, String)],
    settings: &mut Cache,
    dry: bool,
    pause_and_close: bool,
    problem: Option<String>,
) -> Res<Option<String>> {
    let id = get_str(j, "id").unwrap();
    let Some(project) = get_str(j, "project").filter(|p| !p.is_empty()) else {
        return Ok(Some(format!("skip {noun} {id}: no project")));
    };
    let head = format!("skip {noun} {id} {project}");
    if !has_checkout(paths, Some(project)) {
        return Ok(Some(format!("{head}: no checkout on this host")));
    }
    if gated(j) {
        return Ok(Some(format!("{head}: waiting on a human")));
    }
    if pause_and_close && paused(j) {
        return Ok(Some(format!("{head}: paused")));
    }
    if pause_and_close && closing(j) {
        return Ok(Some(format!("{head}: closing")));
    }
    if let Some(c) = claims::blocking(Some(j), device, "", minutes)? {
        return Ok(Some(format!("{head}: {}", claimed_by(&c))));
    }
    if let Some(problem) = problem {
        return Ok(Some(format!("{head}: {problem}")));
    }
    let s = cached_settings(
        io,
        home,
        project,
        lookup(paths, project).unwrap(),
        settings,
        device,
        dry,
    )?;
    Ok(settings_reason(&s, device).map(|r| format!("{head}: {r}")))
}

/// Launch at most one session for a denied job whose notes nobody has read yet.
#[allow(clippy::too_many_arguments)]
pub(super) fn deny_notes_pass(
    io: &mut Io,
    home: &Path,
    data: &mut Value,
    device: &str,
    minutes: u32,
    paths: &[(String, String)],
    settings: &mut Cache,
    dry: bool,
) -> Res<()> {
    let jobs: Vec<Value> = jobs_of(data)
        .iter()
        .filter(|j| deny_notes_due(j) && safe_id(j).is_some())
        .cloned()
        .collect();
    let skip = |io: &mut Io, j: &Value, settings: &mut Cache| {
        let problem = deny_notes_problem(j).map(|p| format!("deny notes {p}"));
        one_launch_skip(
            io,
            home,
            j,
            "deny notes",
            device,
            minutes,
            paths,
            settings,
            dry,
            false,
            problem,
        )
    };
    let claim = |id: &str| claim_deny_notes(home, id, device, minutes, paths);
    one_launch_pass(
        io,
        home,
        paths,
        settings,
        dry,
        OneLaunch {
            noun: "deny notes",
            command_name: "deny-notes",
            role: "deny-notes",
            jobs,
            skip: &skip,
            command: &|_| "deny-notes".into(),
            claim: &claim,
            release: &|id, tag| release_pickup_claim(home, id, device, tag),
            launch_role: None,
        },
    )
}

/// Launch at most one session for a job a person merged that still owes its rollout or questions.
#[allow(clippy::too_many_arguments)]
pub(super) fn close_out_pass(
    io: &mut Io,
    home: &Path,
    data: &mut Value,
    device: &str,
    minutes: u32,
    paths: &[(String, String)],
    settings: &mut Cache,
    dry: bool,
) -> Res<()> {
    let jobs: Vec<Value> = jobs_of(data)
        .iter()
        .filter(|j| close_out_due(j))
        .cloned()
        .collect();
    let skip = |io: &mut Io, j: &Value, settings: &mut Cache| {
        let line = one_launch_skip(
            io,
            home,
            j,
            "close-out",
            device,
            minutes,
            paths,
            settings,
            dry,
            false,
            None,
        )?;
        if line.is_some() {
            return Ok(line);
        }
        let (id, project) = (get_str(j, "id").unwrap(), get_str(j, "project").unwrap());
        let head = format!("skip close-out {id} {project}");
        if project_files(home, project).is_ok_and(|f| !f.0.exists()) {
            return Ok(Some(format!("{head}: no project file on this host")));
        }
        match close_out_owed(home, project, id) {
            Err(e) => Ok(Some(format!(
                "{head}: cannot read its close-out state: exit {}",
                e.code
            ))),
            Ok(true) => Ok(None),
            Ok(false) => {
                if !dry {
                    clear_close_out(home, id)?;
                }
                Ok(Some(format!("{head}: nothing left to close out")))
            }
        }
    };
    let claim = |id: &str| take_close_out(home, id, device, minutes, paths);
    one_launch_pass(
        io,
        home,
        paths,
        settings,
        dry,
        OneLaunch {
            noun: "close-out",
            command_name: "close-out",
            role: "close-out",
            jobs,
            skip: &skip,
            command: &|_| "close-out".into(),
            claim: &claim,
            release: &|id, tag| untake_close_out(home, id, tag),
            launch_role: Some("close-out"),
        },
    )
}

/// True when a needs-human job carries a dashboard Rework or Approve as is press.
pub(super) fn resolve_due(j: &Value) -> bool {
    get_str(j, "stage") == Some("needs-human") && dated(j, "resolve") && safe_id(j).is_some()
}

/// Why a due job's resolve may not reach a session, or None.
pub(super) fn resolve_problem(j: &Value) -> Option<String> {
    let r = &j["resolve"];
    let action = get_str(r, "action").filter(|a| ["rework", "approve"].contains(a));
    let Some(action) = action else {
        return Some("action must be rework or approve".into());
    };
    let note_ok =
        get_str(r, "note").is_some_and(|n| (1..=2000).contains(&strip(n).chars().count()));
    (action == "rework" && !note_ok).then(|| "rework note must be 1 to 2000 characters".into())
}

/// Launch at most one /factory rework or approve session for a dashboard Rework or Approve as is press.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_pass(
    io: &mut Io,
    home: &Path,
    data: &mut Value,
    device: &str,
    minutes: u32,
    paths: &[(String, String)],
    settings: &mut Cache,
    dry: bool,
) -> Res<()> {
    let jobs: Vec<Value> = jobs_of(data)
        .iter()
        .filter(|j| resolve_due(j))
        .cloned()
        .collect();
    let skip = |io: &mut Io, j: &Value, settings: &mut Cache| {
        one_launch_skip(
            io,
            home,
            j,
            "resolve",
            device,
            minutes,
            paths,
            settings,
            dry,
            true,
            resolve_problem(j),
        )
    };
    let claim = |id: &str| {
        claim_for(home, id, device, minutes, paths, &|j| {
            resolve_due(j) && resolve_problem(j).is_none()
        })
    };
    let command = |j: &Value| get_str(&j["resolve"], "action").unwrap().to_string();
    one_launch_pass(
        io,
        home,
        paths,
        settings,
        dry,
        OneLaunch {
            noun: "resolve",
            command_name: "resolve",
            role: "resolve",
            jobs,
            skip: &skip,
            command: &command,
            claim: &claim,
            release: &|id, tag| release_pickup_claim(home, id, device, tag),
            launch_role: None,
        },
    )
}

/// True when a needs-human job's local answers.md answers its local needs.md later than its newest
/// agents row of any role. A session started after the answer has already read it. A job still
/// waiting on a human or held at a gate is not due.
pub(super) fn answers_wake_due(home: &Path, j: &Value) -> bool {
    let newest = j["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| get_str(r, "at"))
        .max()
        .unwrap_or("");
    get_str(j, "stage") == Some("needs-human")
        && safe_id(j).is_some()
        && !dated(j, "resolve")
        && !gated(j)
        && !crate::shared::board::gate_held(j)
        && answered_stamp(home, j).is_some_and(|s| s.as_str() > newest)
}

/// Launch at most one /factory recover session for a needs-human job whose needs.md was answered.
#[allow(clippy::too_many_arguments)]
pub(super) fn answers_wake_pass(
    io: &mut Io,
    home: &Path,
    data: &mut Value,
    device: &str,
    minutes: u32,
    paths: &[(String, String)],
    settings: &mut Cache,
    dry: bool,
) -> Res<()> {
    let jobs: Vec<Value> = jobs_of(data)
        .iter()
        .filter(|j| answers_wake_due(home, j))
        .cloned()
        .collect();
    let skip = |io: &mut Io, j: &Value, settings: &mut Cache| {
        one_launch_skip(
            io, home, j, "answers", device, minutes, paths, settings, dry, true, None,
        )
    };
    let claim = |id: &str| {
        claim_for(home, id, device, minutes, paths, &|j| {
            answers_wake_due(home, j)
        })
    };
    one_launch_pass(
        io,
        home,
        paths,
        settings,
        dry,
        OneLaunch {
            noun: "answers",
            command_name: "answers",
            role: "answers",
            jobs,
            skip: &skip,
            command: &|_| "recover".into(),
            claim: &claim,
            release: &|id, tag| release_pickup_claim(home, id, device, tag),
            launch_role: Some("answers"),
        },
    )
}

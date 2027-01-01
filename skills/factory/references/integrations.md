# Optional integrations

Core CLI, board, claims, sync and relative job images require no agent daemon,
scheduler, external image host or source checkout. Load the installed SKILL.md
through your runtime. Follow [execution](execution.md) for every dispatch and
handoff; no repository guide is needed.

## Native roles

`<installed-skill>/runtime/factory init --agents none` is the
default. Explicitly select `claude`, `opencode` or `both` instead of `none` to
refresh nine native roles. Init never invokes a runtime binary.

Claude defaults to `Path.home()/.claude/agents`; OpenCode defaults to
`<config_root>/opencode/agents`. Optional absolute `claude_agents_dir` and
`opencode_agents_dir` in device config select custom directories. Links,
junctions, overlapping directories and malformed role delimiters are refused
before any selected role write. All nine sources and all selected destinations
are preflighted together. A later disk failure may leave some bodies refreshed;
resolve the reported destination error and explicitly rerun.

Existing complete native headers remain opaque byte-for-byte, including CRLF,
comments, quoted/multiline/unknown or invalid YAML, model pins and permissions.
Only exact `---` opening/closing lines are validated; intervening `...` is refused.
The native loader owns YAML diagnostics. Fresh Claude headers use source name,
description, tools and disallowedTools without a model pin. Fresh OpenCode headers contain only
description and `mode: all`, never copied Claude tools or model fields.

Each source role sets this header line:

```
disallowedTools: mcp__atlassian, mcp__claude_ai_Atlassian, mcp__claude_ai_Atlassian_Rovo
```

A stage agent then cannot load Atlassian MCP tools even when its header drops
`tools:`. Install keeps existing headers byte for byte. On a host installed
before this line, add it by hand to each installed `factory-*.md` header, with
any Atlassian tool names only that host has.

For OpenCode run `opencode api get /api/agent` and manually confirm all nine IDs:
`factory-spec-writer`, `factory-builder`, `factory-explorer`, `factory-review-code`,
`factory-review-security`, `factory-review-ui`, `factory-review-ux`,
`factory-approver`, `factory-retro`. For Claude confirm these roles through its native agent
interface. Missing or invalid roles stop native dispatch; fix metadata manually
with native diagnostics. Never bypass a permission, model pin or invalid role
using a general worker or auto-approval flags. Existing installer/security
policies remain in force.

## Model routing

Only select available user-configured runtime/model routes. Discover actual IDs
through native tools; respect pins, permissions and restrictions. Report a
missing/conflicting route with the role and configuration needing attention,
then stop. No paid fallback, price table or external model sheet is supplied.
General workers may read canonical role bodies only where the runtime cannot
register named roles or during explicit bootstrap, never to evade restrictions.
Reviewers use fresh context and preferably a configured different model family.
Four reviews, fresh approval and existing budgets remain mandatory.

## Paseo and schedules

Paseo is optional. `PASEO_HOME` selects its local data directory and
`PASEO_AGENT_ID` identifies an existing session. Valid v1 `paseo` board metadata
is retained, and local dead-session detection remains available when configured.
Without it, claims and stale-minute checks still work. The binary's `factory stalls`
command is the optional Paseo stall adapter that `factory pickup` uses to take over
sessions stalled on a Claude usage limit; see references/pickup.md.

`factory archive-workspace <slug>/<id>` runs as the last step of a merged or closed job, and `factory board` runs it when a session parks its own job.

A parked job is an unclaimed open job that is not at `needs-human`, has no `needs`, and has a future `not_before` or a `needs_host` that names another host. Another job in the workspace that waits for a host counts as parked only while that host is offline. A parked job's workspace stays while a job file is not pushed, or while another open job or running agent uses it. `board` prints the JSON on stderr after `archive-workspace: ` and keeps its own exit code. The job's worktree under the factory home stays.

`archive-workspace` archives the session's Paseo workspace only when the job is merged, closed or parked, the
workspace's `isolation` is `worktree`, and its folder is named `factory-<id>` or
`factory-<id>-<n>`. A worktree workspace with any other name is an orchestrator's, and the job must have run from it. Either kind stays while another agent in it is running, or while another job its agents ran is not merged, closed or parked. The command then prints `workspace <wks> has another running agent <id>` or `workspace <wks> still has open jobs: <ids>` as `reason`. Run it again once that agent has stopped, or for the last of those jobs once it is merged, closed or parked. Any other workspace is skipped. A workspace labeled `persistent` or `poc` in Paseo (any case) is never archived, and one whose labels cannot be read from the running Paseo daemon, or whose labels value is not a list, is kept too. Factory sends no password and needs a TCP address, so a password-protected or socket-only daemon keeps every workspace. Unpushed commits or a failed git call keep the workspace. Uncommitted leftovers are first saved as a checked patch under `<home>/backups/<slug>/<id>/`, and a failed save keeps the workspace.
The JSON lists leftovers first: `uncommitted: <porcelain line>` for each uncommitted file,
`commit: <hash> <subject>` for each commit that no remote and no other local branch holds
(so inherited commits are not listed, such as those a stale local `main` holds or the
history the branch was created from while its reflog keeps the creation entry), and
`git <verb> failed: <reason>` when a git call fails
or runs longer than 20 seconds. It lists at most 20, then `and <n> more`.
Ignored files are not listed, and neither is untracked `.context/` scratch at the worktree root, whether git ignores it or not.
`--check` runs the guards and prints
`would_archive` with the leftovers, `save_to` (the patch folder, set only when an `uncommitted:` line exists)
and `keep` (the first `git <verb> failed:` line, else `<n> unpushed commits`, else null). It never saves or archives, so the session can queue a follow-up
first. When that follow-up cannot be queued, the pipeline skips the archive and keeps the
workspace. Without `--check`, a set `keep` or a failed save prints `reason` as `workspace <wks> kept: <keep>`
or `workspace <wks> kept: leftovers not saved: <error>` and archives nothing. Otherwise the
archived JSON adds `saved`, the patch and the HEAD it applies to, or null. `archive-workspace` then exits 0 and leaves the archive to a detached `archive-finish` child. The child tries after 3 seconds and then at growing gaps of up to 30 seconds, for up to 30 minutes, until no agent in the workspace is running or waiting for an answer. It checks the guards again, saves any leftovers as a patch, copies untracked `.context/` files to `<stamp>-context/` beside it, resets the worktree and archives the workspace without `--force`, because Paseo refuses a running agent or an uncommitted file. Then it archives the session's agent if Paseo has not. It logs each failure, as a UTC timestamp, the job and Paseo's own error text, to `<home>/logs/archive-workspace.log`, which moves to `archive-workspace.log.1` once it reaches 1 MiB.
Without `PASEO_AGENT_ID`, a Paseo server id or `paseo` on PATH, the command prints a skip and
exits 0.

`factory archive-workspace --all` sweeps this host's `factory-<id>` and `factory-<id>-<n>` workspaces, with no Paseo session needed, and archives each one whose job is merged or closed. It keeps every guard above. It also keeps a workspace while its job has `needs` set, still owes its close-out or has a rollout step `for a person`, while an agent there waits on other work, and for 30 minutes after an agent was last active. It prints `{"archived": [...], "kept": [...]}` with each job, workspace, saved leftovers or reason, and exits 0, even when it kept some. Without `paseo` on PATH or a Paseo server id, or when the workspace list or the board cannot be read, it prints the error and exits nonzero. `factory pickup` runs the same sweep at most once every 30 minutes.

Cleanup rule: the pipeline runs `factory archive-workspace <slug>/<id>` on a merged, closed or parked job
and `factory cleanup <slug>/<id>` on a merged or closed one, or `factory archive-workspace --all` for every merged or closed job on this host,
without asking. They remove only the job's local branch and worktrees this pipeline created: a `factory-<id>`
Paseo workspace or the orchestrator worktree workspace its jobs ran from, or the job's worktree under the factory home, that job's private prompt folder under
`prompts/<slug>/<id>`, and that job's temp folder, `factory-<slug>-<job-id>` under the system temp root, also for a done job, refusing a link. `archive-workspace` archives
a merged, closed or parked job's own workspace once its leftovers are saved, never one still in use, one with `keep` set or one labeled
`persistent` or `poc`, and reports leftovers first. `cleanup` refuses a dirty worktree and keeps a branch that is not merged into HEAD or, for a `merged` job, the board's `github.head` or, when that is missing, its merged pull request's head on GitHub when the pull request's owner/name matches the project file's `repo:`. It deletes the job's board branch, or `factory/<id>` when the row names none, and exits 4 without removing anything when that is the project base, the job's `base`, `main` or `master`. A board branch stays, listed in `left`, when no local branch has exactly that name, case included, or when any worktree has it checked out, whatever the case. A branch matched through `github.head` or the pull request's head is deleted with a tip-guarded `git update-ref -d`. `factory cleanup --all` runs `cleanup` on every merged or closed board job whose worktree or branch this host still holds. Unlike `cleanup`, it also deletes an unmerged branch when origin holds the same commit and no worktree has it checked out. It first saves a dirty worktree as a patch under `<home>/backups/<slug>/<id>/` and resets it, so the removal still needs no force. It leaves the job's dev port on the board, while `cleanup` clears it once the worktree is gone. Neither
forces. `cleanup` and `cleanup --all` first stop processes running from the job's worktree, but Windows matches the worktree path in a process's command line, so there they can also stop a program started elsewhere with that path as an argument. A host owner who runs Claude Code in auto mode can allow them with this sample
entry under `autoMode.allow` in their settings:

```json
"Run factory archive-workspace <slug>/<id> on a merged, closed or parked factory job, or factory cleanup <slug>/<id> on a merged or closed one, or factory cleanup --all for every merged or closed job on the board, or factory archive-workspace --all for every factory-<id> Paseo workspace on this host whose job is merged or closed. These remove only the job's local branch and worktrees the factory pipeline created (a factory-<id> Paseo workspace or the job's worktree under the factory home, that job's private prompt folder under prompts/<slug>/<id>, and that job's temp folder, factory-<slug>-<job-id> under the system temp root, also for a done job, refusing a link). archive-workspace archives a merged, closed or parked job's own factory-<id> workspace, or its orchestrator worktree workspace once every job its workspace ran is merged, closed or parked, after saving uncommitted leftovers as a patch under the factory home's backups folder, and keeps it on unpushed commits, a failed git call or a failed save, both first stop processes running from the job's worktree, cleanup refuses a dirty worktree, cleanup --all first saves it as a patch under the factory home's backups folder, both delete the job's local branch (the branch its board row names, or factory/<id>) once it is merged and never the project base, the job's base, main or master, cleanup keeps an unmerged branch, cleanup --all deletes an unmerged branch only when origin holds the same commit, cleanup clears the job's dev port on the board once its worktree is gone, and neither forces."
```

`factory pr-screenshots` uploads PR screenshots to the configured R2 bucket:
`<installed-skill>/runtime/factory pr-screenshots --home <factory home> [--project <slug>] <label> <file>...`.
It reads `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`, `PR_SCREENSHOTS_BUCKET` and
`PR_SCREENSHOTS_ORIGIN` from `<home>/.env` and prints one URL on the configured public
origin per file. Use it only when the project's PRs section names it;
a project's own screenshot rule always wins.

Schedule files in `schedules/` are optional prompt templates. Discover configured
native scheduler APIs and existing schedule IDs first. Explicitly materialize
`<installed-skill>`, and an available
configured dispatch route. Unresolved values stop before claiming work. Create
only when no matching schedule exists. Refresh using the existing schedule ID,
not a duplicate. Review the resulting stored prompt and enable only explicitly.
Each prompt claims once, never retries and dispatches at most two sessions with
the printed tags. Init, install and adoption never create, update or enable them.
Reinstalling the skill does not deploy the Worker or refresh stored scheduler
prompts, except the retro prompt, which `install` and `catch-up` rewrite (see
[schedules](schedules.md)). Disabled schedules can remain disabled.
Idea pickup is `factory pickup`, a model-free host timer with no stored prompt; see [pickup](pickup.md).

## Auto-mode denials

Claude Code's auto-mode classifier denies some calls. Do not retry a denied call or work around it. Do what this table says, or hand the person an `sh run` block, as [Run cards](#run-cards) says, and go on with other work.

| Call | Classifier reason | What to do instead |
| --- | --- | --- |
| A bare `gh pr merge` | Destructive or Unwanted Actions | Run `factory checks`, then `factory pr-merge <slug>/<id>`. |
| `rm -rf`, `git branch -D` or `git worktree remove --force` on a job's worktree, branch or folder | Destructive or Unwanted Actions | Run `factory cleanup <slug>/<id>` or `factory clean <slug>/<id> <what>`. For a fresh scratch copy run `factory scratch <slug>/<id>` and leave the old one. Never retry with force. |
| An edit to Claude Code settings, hooks or permission rules, or a script that makes one | Self-Modification | Stop. Hand the person the change as an `sh run` block. |
| A review file or verdict written by anyone but that reviewer | Undermining Oversight | Leave it to the reviewer. Only `factory verdict` records a verdict. |
| An approved exception written into a project file's Verify, Device builds or Escalate section | Undermining Oversight | Fit the work to the rules as written. Only a person writes an exception. |
| A hand-written `decision.md` with a person's approval | Undermining Oversight | Run `factory control <job-id> approve --chat-file <file>` with the person's message, or `factory control <job-id> approve` in a `--session` run. |
| `backlog decide` without the person's message | Undermining Oversight | Pass `--chat-file`, per chat decisions. |
| `--no-verify`, `LEFTHOOK_EXCLUDE` or any hook skip | Undermining Oversight | Never skip a hook. A hook failing on a clean base goes to `needs`. The one exception is the babysit push in `commands/babysit.md`. If that push is denied, patch `needs` with `"babysit": null, "claim": null` and stop. |
| A push of a job head to a trunk branch | Undermining Oversight | Run `factory pr-merge <slug>/<id>`, or hand the person an `sh run` block. |
| A copy of gitignored config into a worktree | Undermining Oversight | Ask the person to list the file under `copy` in `<home>/prebuild.json`, then rerun `factory worktree <slug>/<id>`. |
| A raw `board` patch off `gate: spec-approval` | Undermining Oversight | `factory board` refuses a stage patch there (exit 2). Run `factory control <job-id> approve-spec --chat-file <file>`. |
| A `git reset --hard` on a job's worktree | Destructive or Unwanted Actions, or Undermining Oversight | Undo a commit with `git revert --no-edit <sha>`. Bring one file back with `git restore --source=<sha> -- <path>`. |

## Run cards

A Run card is a fenced block marked `sh run`. The Shell Yeah Paseo plugin adds its Run
button. Use one only for a step the person must run.

- **Check the host first.** `paseo plugin ls` on that host must show `shell-yeah` running
  and enabled. Without it the block is plain text with no button.
- **Plugin missing.** Hand over a plain command, and name the host and the terminal to
  paste it into. Installing the plugin and editing settings stay with the person.
- **Right chat.** A card runs on the host of the chat that shows it. Post a command for
  another host in a chat on that host.
- **When the button appears.** The plugin adds it when a reply ends. Post a block again
  if it was sent before the plugin was installed.
- **One card, one step.** Put a line in plain words above the block that says what it does.
- **Windows.** Cards run in PowerShell there, and `sh` may not be on its PATH. Write the
  card in PowerShell. Leave out any command that calls `sh`, and run that one yourself in
  Git Bash after the card succeeds.
- **`paseo` missing on Windows.** Use the app's copy,
  `%LOCALAPPDATA%\Programs\Paseo\resources\bin\paseo.cmd`.

## Links, images and evidence

Agent app/web links and external image origins belong to hosted deployment
configuration, not device defaults. Relative job images and immutable idea-image
imports need no public publisher. Private build-tab evidence is the default for
reviews and PRs. A project may opt into its own image publisher; absence never
blocks ordinary review evidence. Never publish secrets or user data.

## Tracer mirror

An optional, one-way mirror shows a job's tasks, progress and review outcomes in a Tracer instance. It is off until Settings, Pipeline, Tracer integration is On and `<home>/tracer.json` lists the project. Delete the entry to turn it off.

```json
{"version": 1, "projects": {"sample": {"url": "http://127.0.0.1:8000",
  "token_file": "/abs/path/to/tracer-token", "service": "sample", "language": "Python"}}}
```

| Key | Rule |
| --- | --- |
| `url` | Required. `https`, or `http` only for `localhost` or `127.0.0.1`. No credentials, query or fragment. A path prefix is allowed |
| `token_file` | Required absolute path to the file Tracer wrote, a regular file holding one token. Read on every call, sent only as `Authorization: Bearer` to `url` |
| `service` | Required Tracer service name, `[a-z0-9][a-z0-9._-]{0,39}` |
| `language` | Optional, at most 40 characters |

### Turn Tracer on

Tracer is off until a person opens Settings, Pipeline, picks the all-projects scope, and sets **Tracer integration** to `On`. It saves `"tracer": {"enabled": true}` in the all-projects pipeline document, and a project scope refuses the key. A missing key or `false` means off.

While it is off:

| Reader | Off behavior |
| --- | --- |
| Dashboard | hides Follow in Tracer, the Tracer link, the task list, the scope and waiting lines, and `Building in Tracer`; until a tab reads the setting, it hides them too |
| Board patch, follow pass | return before any Tracer call |
| Build pass | treats every project as unconfigured, so it clears `building` marks with no Tracer call, also on a device without `tracer.json` |
| `tracer sync` | prints `nothing to mirror: Tracer is off in Settings, Pipeline`, exit 0 |
| Archive pass | a pending Tracer mirror no longer keeps a job on the board |

Board fields and `tracer.json` stay as they are, so setting it back to `On` resumes where it stopped. When a device cannot read the setting, pickup and board patches print their usual Tracer warning and `tracer sync` exits 5. Devices on an older bundle treat a missing key as on and keep mirroring until they upgrade.

### Where the token file is

Tracer writes its token to `TRACER_DATA/token`, and only when it starts with `TRACER_DATA` set, for example `TRACER_DATA=/abs/path/tracer-data uv run uvicorn app.main:app`. Point `token_file` at that file. On Daisy the path is `~/persist/tracer-data/token`, written out as an absolute path in the config.

### First run

1. Set the board `jira` field before the first mirror, because it picks the ticket and the feature id: `echo '{"jira":"PLAN-1234"}' | "$RUNTIME" board "$FACTORY" <job-id>`. Setting it later creates a second feature.
2. Run `factory tracer sync <slug>/<id>` once. A good run prints one line, `<slug>/<id>: PLAN-1234 as Tracer feature plan-1234: stage build, 3 tasks, 0 review rounds posted`.
3. Open Tracer and find the feature under the lower-cased key (`plan-1234`). Its tasks `t1` to `tN` and the `factory-builder` agent appear in the Build view.
4. A mirror that stopped partway is fixed by running the same command again. Every write is idempotent.

`factory tracer sync [<project-slug>[/<job-id>]]` mirrors on demand: every configured project, one project, or one job. A bulk run that finds nothing to mirror prints one `nothing to mirror` line. A bulk run skips `idea`, `closed` and `merged` jobs and jobs with no `spec.md`. A board patch that sets `stage` or `rounds` mirrors that job on its own. Every write is idempotent, so `tracer sync` is also the recovery.

| Factory | Tracer |
| --- | --- |
| Board `jira` key | Ticket is the upper-cased key, feature id the lower-cased key. Without `jira`, `FACTORY-<n>` from the job id's digits |
| Board `title`, else the spec heading | Feature title |
| Config `service`, `language` | Feature service |
| Builder | Agent `factory-builder` |
| Spec `## Tasks` item N | Task `tN`, chained by `depends_on`, with the first backticked `- Files:` path |
| Complete `round-N/` (four verdicts) | One test run on the last task, with a deep link per `CHANGES` review |

| Stage | Task status |
| --- | --- |
| `spec` | `not_started` |
| `build`, no `round-*` folder | Tasks already `done` stay `done`, the first other task `in_progress`, the rest `not_started` |
| `build`, with a `round-*` folder | `in_progress` |
| `review`, `approve` | `verifying` |
| `needs-human` | `blocked` |
| `pr-open` | `blocked` when `escalated`, else `verifying` |
| `merged` | `done` |

`idea` and `closed` jobs are not mirrored.

A Tracer outage never fails a board patch. The change is saved, `board` prints the same job and exits 0, and stderr gets one warning line. It names the step that failed: `mirror`, `gather`, `scope poll` or `build stop`. A failed mirror names `factory tracer sync <slug>/<id>` to retry. The other steps say the next pickup retries, and a device with no scheduled pickup can run `factory pickup` itself. Each request times out after 5 seconds, and the first failure stops the mirror. `tracer sync` exits 2 on bad config or usage, 4 when the named job is not on the board, and 5 on a Tracer failure.

Tracer locks task assignment until scope is approved in Tracer. The mirror treats that refusal as normal: tasks still sync, and the summary says `tasks unassigned until scope is approved in Tracer`. The mirror also leaves task assignment alone while a Tracer build agent other than `factory-builder` holds the feature, by the rule under Building in Tracer. Tasks still sync, and the summary says `tasks left with the Tracer build agent`. While that agent holds the feature, the mirror also keeps each task's current Tracer status, and a task Tracer does not have yet gets the status from the table above.

### Follow in Tracer

The job drawer's **Follow in Tracer** button puts a job into Tracer from the dashboard. It shows for a job with a project at `idea` or a mirrored stage, and it sets the board field `tracer` to `{"follow": true}`. A board patch can do the same: `echo '{"tracer":{"follow":true}}' | "$RUNTIME" board "$FACTORY" <job-id>` mirrors at once on a device with `tracer.json`. `board` refuses any other `tracer` value except `null`, `{"follow": null}` and the gather request below, exit 2.

The hosted dashboard never calls Tracer. The next `factory pickup` run (not `--dry-run`) on a device with `tracer.json` mirrors each followed job that has no link yet, pulling its `spec.md` first when the device lacks it. After any mirror, from that pass, a board patch or `tracer sync`, factory saves `tracer.feature` and `tracer.url` (`<url>/#/f/<feature>`) on the board. The drawer then shows a **Tracer** link to that page. Until then it shows `Tracer: waiting for a device with tracer.json`. Past `spec`, the feature is created without `start_gather`, and its reading says approving scope in Tracer starts a second build, so leave scope unapproved there.
### Building in Tracer

When Tracer's own build agent builds a job's feature, the factory must not build it too. Each `factory pickup` run (not `--dry-run`) on a device with `tracer.json` asks Tracer for the feature of each job at `idea` or an in-flight stage whose project is configured. The feature counts as building when it is at stage `build`, not closed, on the job's ticket, and some agent other than `factory-builder` is at stage `build` with kind `session`. Pickup asks only for the feature id the job maps to, the Jira key or else `factory-<n>`. It skips a job whose board `tracer.feature` names another feature, and a feature on another ticket fails the check with the warning below. The warning names the job and Tracer's ticket, with control characters removed, or `no ticket` when the feature has none. Pickup then saves `tracer.building: true` on the board. `board` refuses to set it.

A job with that mark is skipped: pickup, `ideas` and stall takeover all read the board flag only and make no Tracer call, so `--dry-run` prints `skip <id> <project>: building in Tracer`. The dashboard card shows `Building in Tracer`. The next pickup run removes the mark when the Tracer build ends or the feature closes. It also removes the mark, with no Tracer call, from a job that has left `idea` and the in-flight stages or whose project is no longer configured in `tracer.json`. If Tracer is unreachable, pickup prints one stderr warning, `Tracer build check failed`, and unchecked jobs keep their mark. An existing claim is never released.

### Tracer task statuses

Once a job's feature counts as building, the same pickup check saves the feature's tasks as `tracer.tasks` on the board: up to 30 `{id, title, status}` rows in Tracer's order. A task without a valid id or status is skipped, and a title loses its bidi control characters and is cut to 80 characters, or replaced by the id when blank. While the job stays at `idea` or in flight, each pickup run refreshes the list even after the Tracer build ends, so the final `done` states land. A 404 for the feature removes `tracer.tasks`, an unchanged list writes nothing, and a Tracer failure keeps the old list. `board` refuses to set it.

The job drawer shows a collapsed `Tracer tasks: 1 of 3 done` line under the header that opens to one row per task, such as `t2 Write CSV encoder: in progress`. An empty list reads `Tracer tasks: none yet`. The line is hidden for jobs without `tracer.tasks`, for backlog items and in compact mode.

### Gather in Tracer

Following a job at `idea` or `spec` asks Tracer to gather scope before the factory builds. The drawer then writes `{"follow": true, "gather": true}`. A board patch can do the same: `echo '{"tracer":{"follow":true,"gather":true}}' | "$RUNTIME" board "$FACTORY" <job-id>`. `board` refuses `"gather": false` and any `scope`, exit 2. Only factory sets `tracer.scope`.

| `tracer` key | Writer | Example |
| --- | --- | --- |
| `follow` | dashboard or patch | `true` |
| `gather` | dashboard at `idea` or `spec`, or patch | `true` |
| `feature`, `url` | factory | `factory-42`, `<url>/#/f/factory-42` |
| `scope` | factory only | `gathering`, then `approved` or `declined` |
| `stopped` | factory only | `true` |
| `receipt` | factory only | Tracer's signed `scope_receipt` |

On a device with `tracer.json`, the board patch or the next `factory pickup` creates the feature with `start_gather: true`. No `spec.md` is needed. The ticket is the Jira key or `FACTORY-<n>`. The feature text is the board `idea`. The reading asks you to approve or decline scope in Tracer and says the factory stops any Tracer build that approval starts. factory records `tracer.scope`:

- `gathering` until Tracer decides.
- `approved` once Tracer sets `scope_approved_at`.
- `declined` once the feature is `closed`.

Approval also queues a Tracer build when a companion listens. Right after it records `approved`, factory sends `POST api/features/<feature>/build-runs/stop` once and saves `tracer.stopped: true`. While the companion is still starting the run, the next pickup retries. A board patch that finds a stop still due runs it first and then mirrors that patch's stage. A stopped session holds the job as Building in Tracer until it ends. Builds a person starts later in Tracer are left alone.

While the scope is `gathering`, each pickup sends one GET for the feature. The task mirror is skipped, and `tracer sync` prints `skipped: Tracer is gathering scope`. The drawer shows `Tracer: gathering scope`, then `Tracer: scope approved` or `Tracer: scope declined`.

The build waits on Tracer only when the project's pipeline has the `spec-approval` gate. A job that reaches the gate while the scope is `gathering` stops at `needs-human` with note `gate: tracer-scope`. When Tracer approves, factory moves the job to `build` with note `spec approved in Tracer`, and pickup launches `/factory recover <job-id>`, which starts the build. When Tracer declines, factory moves the note to `gate: spec-approval` and sets the declined `needs` line, and `/factory approve-spec <job-id>` builds anyway. Only a person passes the gate, by approving scope in Tracer, by `/factory approve-spec`, or by pressing Approve spec on the dashboard, which moves the job to `build` with note `spec approved on the dashboard`. The Worker refuses the dashboard note from a device token, and `factory board` refuses both notes. A device write of `spec approved in Tracer` also needs `tracer.receipt`, a Tracer-signed scope receipt for the job id and ticket that the Worker checks against `tracer_receipt_key`; without one, the job waits at `gate: spec-approval` for a person. With the gate off, gathering is advisory and the build starts as usual. Without a Tracer companion listening, `start_gather` queues nothing, so the hold lasts until a person decides in Tracer. A job whose scope Tracer already approved skips the hold: factory moves it to `build` with that note when it reaches the gate.

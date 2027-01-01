# Integrations

All integrations are optional. The complete installed-only guide is
[skills/factory/references/integrations.md](../skills/factory/references/integrations.md);
dispatch, handoff and resume tables are in the adjacent execution.md. Users of a
copied bundle read those installed references without opening this repository.

## Native roles and activation

Explicit `init --agents claude|opencode|both` installs only selected native
destinations; default is `none`. No runtime binary is needed for installation.
Optional absolute device config fields `claude_agents_dir` and
`opencode_agents_dir` override native defaults. All nine sources and selected
destinations are preflighted before any role write. Later disk failures can leave
some bodies refreshed; they report the destination and stop, not a false
multi-file-transaction success.

Existing complete headers are opaque and byte-preserved, including CRLF,
comments, quotes, multiline/unknown/invalid YAML, model pins and permissions.
Only exact opening/closing `---` lines are validated; intervening `...` is refused.
Fresh Claude roles preserve source name/description/tools/disallowedTools, without a model pin;
fresh OpenCode roles get only description and `mode: all`. Native loader
diagnostics own YAML validation. Unrelated roles are never modified.

Each source role sets this header line:

```
disallowedTools: mcp__atlassian, mcp__claude_ai_Atlassian, mcp__claude_ai_Atlassian_Rovo
```

A stage agent then cannot load Atlassian MCP tools even when its header drops
`tools:`. Install keeps existing headers byte for byte. On a host installed
before this line, add it by hand to each installed `factory-*.md` header, with
any Atlassian tool names only that host has.

Run `opencode api get /api/agent` and manually confirm all nine `factory-*` IDs
before native OpenCode dispatch. For Claude confirm installed role availability
through its native agent interface; no activation CLI is assumed. Missing or
invalid roles stop dispatch. Never bypass model pins, permissions, interactive
installation policies or invalid metadata with general workers or auto-approval.

## Configured model selection

Discover available IDs with the active runtime's tools. Use only user-configured
available routes, never a selected paid fallback, copied price table or private
model sheet. Honor native pins and restrictions. Report the role and missing or
conflicting configuration and stop when it cannot dispatch. General workers may
read canonical role bodies only when a runtime cannot register named roles or
during explicit bootstrap, not to evade restrictions. Four independent fresh
reviews and a fresh approver remain required; a runtime change resets no budgets.

## Paseo and explicit schedules

Optional `PASEO_HOME`, `PASEO_AGENT_ID` and valid v1 `paseo` board metadata remain
supported. Local dead-session detection is optional; core operations need no
daemon or executable. Agent app/web links are hosted deployment configuration,
disabled unless configured, not device defaults.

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
`persistent` or `poc`, and reports leftovers first. `cleanup` refuses a dirty worktree and keeps a branch that is not merged into HEAD or, for a `merged` job, the board's `github.head` or, when that is missing, its merged pull request's head on GitHub when the pull request's owner/name matches the project file's `repo:`. It deletes the job's board branch, or `factory/<id>` when the row names none, and exits 4 without removing anything when that is the project base, the job's `base`, `main` or `master`. A board branch stays, listed in `left`, when no local branch has exactly that name, case included, or when any worktree has it checked out, whatever the case. `factory cleanup --all` runs `cleanup` on every merged or closed board job whose worktree or branch this host still holds. Unlike `cleanup`, it also deletes an unmerged branch when origin holds the same commit and no worktree has it checked out. It first saves a dirty worktree as a patch under `<home>/backups/<slug>/<id>/` and resets it, so the removal still needs no force. It leaves the job's dev port on the board, while `cleanup` clears it once the worktree is gone. Neither
forces. `cleanup` and `cleanup --all` first stop processes running from the job's worktree, but Windows matches the worktree path in a process's command line, so there they can also stop a program started elsewhere with that path as an argument. A host owner who runs Claude Code in auto mode can allow them with this sample
entry under `autoMode.allow` in their settings:

```json
"Run factory archive-workspace <slug>/<id> on a merged, closed or parked factory job, or factory cleanup <slug>/<id> on a merged or closed one, or factory cleanup --all for every merged or closed job on the board, or factory archive-workspace --all for every factory-<id> Paseo workspace on this host whose job is merged or closed. These remove only the job's local branch and worktrees the factory pipeline created (a factory-<id> Paseo workspace or the job's worktree under the factory home, that job's private prompt folder under prompts/<slug>/<id>, and that job's temp folder, factory-<slug>-<job-id> under the system temp root, also for a done job, refusing a link). archive-workspace archives a merged, closed or parked job's own factory-<id> workspace, or its orchestrator worktree workspace once every job its workspace ran is merged, closed or parked, after saving uncommitted leftovers as a patch under the factory home's backups folder, and keeps it on unpushed commits, a failed git call or a failed save, both first stop processes running from the job's worktree, cleanup refuses a dirty worktree, cleanup --all first saves it as a patch under the factory home's backups folder, both delete the job's local branch (the branch its board row names, or factory/<id>) once it is merged and never the project base, the job's base, main or master, cleanup keeps an unmerged branch, cleanup --all deletes an unmerged branch only when origin holds the same commit, cleanup clears the job's dev port on the board once its worktree is gone, and neither forces."
```

`schedules/resume.md`, `schedules/explore.md` and `schedules/retro.md` are prompt templates, not executables. Ideas are picked up by `factory pickup` instead (see Automatic pickup below and `references/pickup.md` in the installed skill).
Using the scheduler's native tools, discover existing IDs and configured routes.
Materialize `<installed-skill>` and the available dispatch
route before explicitly creating or refreshing a stored prompt. Unresolved
values stop before claiming. Refresh using the existing schedule ID, never a
duplicate. Inspect the stored prompt, then enable only explicitly. Each prompt
claims once, never retries and dispatches at most two sessions using printed tags;
preserve `needs-human` summaries. Pass `--project <slug>` to claim only that
project's ideas; with it, the `--max-inflight N` cap counts and applies only to
that project's jobs. The cap counts fresh in-flight jobs (spec/build/review/approve,
and unescalated open PRs) and freshly claimed ideas — scoped to the selected
project with `--project`, across all projects without it; closed jobs,
unclaimed ideas and jobs waiting on a human never count. The slug
must be a registered project with an existing local checkout (see paths.md); the
run exits 3 without claiming once the cap is reached. Init/install/adoption never
manage schedules.
Reinstalling the skill does not deploy the Worker or refresh stored scheduler prompts.

### Dispatch routes and usage limits

Each host lists its own dispatch routes in `<home>/routes.md`, primary first, one `<name>: <provider> <model> [<effort>]` frontmatter line each, where the optional effort token is passed to launchers that use `{effort}`. Copy the provider and model from your own routing configuration; the repository ships none. `routes pick` prints the first route not marked limited, with `runtime`, its provider's base runtime: the end of the provider's `extends` chain in `$PASEO_HOME/config.json` (default `~/.paseo/config.json`), else the provider itself. `routes limit <name> [--minutes N]` marks one limited for N minutes (default 60, at most 1440) in `<home>/route-limits.json`, `routes clear <name>` lifts the mark, and `routes list` shows every route with its limit. When `routes.md` carries the optional `experiment:` line, `routes list` ends with an experiment row (`experiment`, `provider`, `model`, optional `effort`, `percent`, `limited_until`), `routes limit` and `routes clear` also accept the experiment name, and an arm `b` launch that hits a usage limit prints `limited experiment <name> until <ts>`. Without that line the output is unchanged. Both files stay on their host; never copy them, or any credential, to another host. A host picks ideas only for projects in its own `paths.md`, and the board claim stops two hosts taking one idea. The `--max-inflight` cap counts the whole board, so every host's pickup shares one cap. When no route is available the run claims nothing. `unclaim <id> --session <tag>` returns an idea that a failed dispatch left claimed. Two optional lines, `review-low: <provider> <model> [<effort>]` and `review-medium: ...`, route reviewers by the spec's review tier through `review-plan`. They are not pickup routes, and `routes list` omits them. Without them every reviewer uses the default.

### Automatic pickup

Instead of a stored scheduler prompt, a host can run `<installed-skill>/runtime/factory pickup` on a timer every 5 minutes. A registered host's `max_inflight`, set in Settings, Hosts, caps its in-flight claims across projects. A `max_inflight` of 0 pauses pickup on that host, stall takeover included; jobs already in flight and deny-notes launches keep running. The lower of it and `--max-inflight` wins. Pickup is model-free, silent when there is nothing to do, claims one idea at a time through the board compare-and-swap, and launches each through a host-local `<home>/launchers.json`. Enable it per project or globally with the pipeline `pickup` key, which lists the host names allowed to pick up. The installed reference has the launcher examples, cron, launchd and Task Scheduler setup and the steps for moving off a stored scheduler prompt: see `references/pickup.md` in the installed skill. When `<home>/stalls.json` names an adapter, pickup also takes over a session stalled on a usage limit whose reset is more than `takeover_minutes` (default 30) away, launching the recover flow on the next route. Resets 30 minutes away or closer are left to the host's limit-resume sweep, so the two never act on the same session; the installed reference has the setup. The dashboard shows the same scheduler and launcher setup under Settings, Scheduler.

### Operating schedules

Cadence is the operator's choice: set the cron in the scheduler's own tooling when
creating the stored schedule; no default cadence is shipped. To pause, disable the
stored schedule in the scheduler — disable, do not delete, so the existing ID stays
reusable for the next refresh. Run results are read in the scheduler's run history,
matched to dispatched sessions by the tags printed in each prompt. When a run finds
nothing to do it exits 3 (`no ideas`) without retrying, as specified above.

### Buildkite logs in pr-state

When a PR's CI runs on Buildkite, `factory pr-state` can add the failed job's log tail
to a `fix-ci` reading as `ci_log`, so a babysit session can fix CI without the Buildkite MCP.
The token is optional. Create a Buildkite API access token with the `read_builds` and
`read_build_logs` scopes and store it as `BUILDKITE_API_TOKEN` in `<home>/.env`, never in
`config.md`, argv or the environment. It is sent only to `https://api.buildkite.com`.
Without it, `ci_log.problem` says what to set and the reading is otherwise unchanged.
Add `buildkite_org: <org slug>` to the project file's frontmatter. `pr-state` reads a log
only when the failing check's link names that org. Without the key, or for a link to
another org, `ci_log.problem` says why and nothing is sent to Buildkite.

## Private evidence and images

Private build-tab evidence is the default for reviews and PRs. Relative job images
and immutable idea-image imports work without publication. External image origins
and agent app/web links belong to hosted deployment configuration, not fresh
device config. A project may opt into its own image publisher; absence never
blocks ordinary review/PR evidence. Never publish secrets or user data.

`factory pr-screenshots` uploads PR screenshots on any host with the installed skill:
`<installed-skill>/runtime/factory pr-screenshots --home <factory home> [--project <slug>] <label> <file>...`.
It reads `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`, `PR_SCREENSHOTS_BUCKET` and
`PR_SCREENSHOTS_ORIGIN` (an `https://` origin) from `<home>/.env`, stores each image in that
bucket as `<project>/<label>/<12 hex>-<name>` (project `other` when `--project` is omitted)
and prints one `<file>` and URL on the configured public origin per line. Any failure exits 1,
and build-tab evidence stays the fallback. The [device token](cloudflare.md#device-token) covers these uploads.

## Paseo plugin

The `factory` Paseo plugin in `paseo-plugin/` adds a Factory row to the Paseo sidebar. The row opens your dashboard on a Paseo screen, and a Session app link in it opens the agent in the same Paseo window.

| Setting | Where | Owner |
| --- | --- | --- |
| Factory dashboard URL | Paseo, Settings, Plugins, Factory | Paseo user, per host |
| `embed_origins` | `deploy/profile.json` | Server operator |
| SameSite None on the Access cookie | Cloudflare Access application, set by `factory bootstrap up` with the [device token](cloudflare.md#device-token) | Server operator |

1. Install the plugin on the daemon host: `paseo plugin install <checkout>/paseo-plugin`.
   Check it with `paseo plugin ls`, which shows `factory running`.
2. In Paseo, open Settings, Plugins, Factory and enter your dashboard origin, such as
   `https://factory.example.com`.
3. For Paseo web, add each Paseo origin that frames the board to `embed_origins` in
   `deploy/profile.json`, for example `"embed_origins": ["https://app.paseo.sh"]`, then render
   and deploy as [config-changes.md](config-changes.md) describes. The dashboard sends
   `frame-ancestors 'self'` plus these origins, so no other site can frame it.
   Job walkthroughs send the same list, because a browser checks every frame above a walkthrough, Paseo included.
   The Paseo desktop app needs no `embed_origins` entry, because it opens the board in a browser tab.

   Listing an origin trusts that host's operator. Code served from `https://app.paseo.sh` could
   frame your signed-in board and click its buttons, so list only origins whose operator you
   trust with the board.

4. Rerun `up` with the [device token](cloudflare.md#device-token) loaded from the factory home `.env`, or ask an agent
   on that device to do it. With `embed_origins` set, `up` sets the Access application's cookie SameSite
   attribute to `None`. With the default Lax cookie, the frame gets the Access login page, not the board.
   If bootstrap did not create your Access application, set the attribute to `None` by hand in its
   cookie settings.

On Paseo desktop, the Factory screen shows a card. **Open board** opens the board as a browser tab in your latest workspace, and you sign in there once. Each press adds a tab, a workspace must exist first, and the desktop app needs no `embed_origins` entry. The desktop screen shows no frame, so the badge uses the daemon's inbox count. Session links inside the tab do nothing, because Paseo's browser opens only web links. The card lists the open jobs with a Paseo session on a host this app knows, each with an **Open session** button that opens its agent. A job whose host is offline shows "(offline)", one that is connecting shows "(connecting)", and one in error shows "(unreachable)"; none has a button. The card refreshes the list once a minute. The board tab keeps your Access sign-in in Paseo's shared browser storage, the `persist:paseo-browser` partition. Every local Paseo browser tab and Paseo's agent browser tools use that storage, so an agent that drives Paseo's browser can reach the board as you.

On Paseo web the board appears in a frame. On iOS and Android the screen links to
the dashboard in the browser instead. On Paseo web, a browser that blocks third-party cookies cannot show the
frame; the screen then offers **Sign in**, **Reload** and a button that opens the board outside Paseo. The first time, the screen shows a card with sign-in steps. The first step points Safari users to **Open in a browser tab**. Once the board has loaded on that device, it shows a short card instead. Sign in opens the dashboard in a small popup inside Paseo. When the board loads there, the popup closes and the frame reloads. In Safari, or another browser that blocks third-party cookies, the frame cannot load even after sign-in. Use **Open in a browser tab** there. It opens the board, or the linked job, in a normal tab outside Paseo.

On Paseo web, leave the Factory screen and come back within 4 hours, and the board is as you left it, with the same page, scroll and unsent text. Come back with a click on the Factory row, and the cursor goes back to where you were typing. Come back with the keyboard or a notification, and focus stays where it is. Until then the hidden board keeps running and uses memory. After 4 hours away, or in an older browser that cannot move the hidden board back without reloading it (it needs `Element.moveBefore`), the screen loads the dashboard page you were on. A notification opens its job instead. Press the Factory row while the screen shows to reload it.

With the plugin on several hosts, the Factory screen and row appear on one host per dashboard URL, so hosts that share a URL show one Factory entry. If that host goes offline, another host with the same URL takes over within a minute. A new dashboard URL applies as soon as you save it. Hosts with different URLs each keep an entry in the screen header's host picker, and the Factory screen's title names its dashboard host, such as `factory.example.test`.

On Paseo web, if your Access sign-in expires while the board is open or waiting hidden, the screen shows Your sign-in has expired with a Sign in button. Signing in reloads the board. If the board recovers without a reload, for example after you sign in from another Paseo window, the card clears on its own. If keyboard focus was on the card, it moves to the board.

Turn on Open in Factory buttons under Agent replies in these settings. When an agent's reply links to your dashboard URL, an Open in Factory button under the reply opens that page on the Factory screen.

### Inbox badge

The Factory row shows the same number as the dashboard's Inbox badge: jobs waiting on you plus
unchecked backlog lines. On Paseo web, while the Factory screen shows your board, the framed dashboard sends its
own Inbox count to the Paseo origin that framed it, so the badge matches what you see, including
the per-browser project filter. Otherwise the plugin runs `factory inbox` from the installed
factory skill (`~/.claude/skills/factory` or `~/.agents/skills/factory`) once a minute. That count
covers all projects and can trail the dashboard by up to a minute. A host without the factory
skill, or with a skill older than `factory inbox`, shows a badge only while the board is open.

On Windows the plugin runs `runtime\factory.exe` from the installed skill.

### Needs-you alerts

`factory inbox` also lists the jobs waiting on you, by id, project and title, in board order.
It lists the open backlog lines too, by key, project, feature and link. For the desktop card it also lists each open job whose board row names a Paseo session, by id, project, title, server and agent. Alerts cover jobs only.
When a job joins that list, Paseo web and desktop show a notification such as
"Needs you: 042-sample-links". Clicking it opens the Factory screen at that job. The first list
after Paseo starts raises no alerts, so only jobs that start waiting while Paseo runs notify you.
At most three alerts fire per minute; the badge still counts the rest.

- Turn notifications on in Settings, Plugins, Factory, Notifications. The browser or desktop app
  asks for permission once. If you blocked notifications, allow them in the site settings.
- Alerts come from the same once-a-minute poll, so one can arrive up to a minute late.
- They fire only while a Paseo window is open. iOS and Android get no alerts; the dashboard's
  own Web Push still covers them and closed windows.
- Each host needs the factory skill reinstalled, then `paseo plugin update factory`, before alerts
  start. Two hosts that report the same job show one notification, because both use the tag
  `factory-needs-<job-id>`.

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
| Dashboard | hides Follow in Tracer, the Tracer link, the task list, the scope and waiting lines, and `Building in Tracer` |
| Board patch, follow pass | return before any Tracer call |
| Build pass | treats every project as unconfigured, so it clears `building` marks with no Tracer call |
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

A Tracer outage never fails a board patch. The change is saved, `board` prints the same job and exits 0, and stderr gets one warning line. Pickup treats a Worker error inside its Tracer passes the same way. A 503 on `PUT /api/board`, for example, prints the error and "Tracer build pass stopped; Building in Tracer marks wait for the next pickup run" (or "Tracer follow pass stopped; followed jobs wait for the next pickup run"), and pickup still claims and launches ideas. The board patch warning line names the step that failed: `mirror`, `gather`, `scope poll` or `build stop`. A failed mirror names `factory tracer sync <slug>/<id>` to retry. The other steps say the next pickup retries, and a device with no scheduled pickup can run `factory pickup` itself. Each request times out after 5 seconds, and the first failure stops the mirror. `tracer sync` exits 2 on bad config or usage, 4 when the named job is not on the board, and 5 on a Tracer failure.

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

The build waits on Tracer only when the project's pipeline has the `spec-approval` gate. A job that reaches the gate while the scope is `gathering` stops at `needs-human` with note `gate: tracer-scope`. When Tracer approves, factory moves the job to `build` with note `spec approved in Tracer`, and pickup launches `/factory recover <job-id>`, which starts the build. When Tracer declines, factory moves the note to `gate: spec-approval` and sets the declined `needs` line, and `/factory approve-spec <job-id>` builds anyway. Only a person passes the gate, by approving scope in Tracer, by `/factory approve-spec`, by a chat approval through `factory control <job-id> approve-spec`, or by pressing Approve spec on the dashboard, which moves the job to `build` with note `spec approved on the dashboard`. The chat path moves the job to `build` with note `spec approved in chat` and records `spec_approval` with `via: "chat"` and the person's `quote`. The Worker refuses the dashboard note from a device token, and `factory board` refuses both notes. A device write of `spec approved in Tracer` also needs `tracer.receipt`, a Tracer-signed scope receipt for the job id and ticket that the Worker checks against `tracer_receipt_key`; without one, the job waits at `gate: spec-approval` for a person. With the gate off, gathering is advisory and the build starts as usual. Without a Tracer companion listening, `start_gather` queues nothing, so the hold lasts until a person decides in Tracer. A job whose scope Tracer already approved skips the hold: factory moves it to `build` with that note when it reaches the gate.

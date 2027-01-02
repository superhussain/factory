# Device setup

## Prerequisites and copy installation

Use a Rust toolchain (rustup) and Git. Install rustup from https://rustup.rs. The installer builds the factory binary with cargo from PATH or
`~/.cargo/bin`, and stops with an install hint when cargo is missing. No Python, pip, npm or native agent runtime is required
for the device CLI. The repository installer copies only the self-contained skill.
Choose an absolute skills root, then run from this checkout:

```text
sh tools/install.sh <absolute-directory>
```

The installed skill is `<absolute-directory>/factory`. Load its SKILL.md through
your agent runtime, or invoke its binary directly from any working directory:

```text
<installed-skill>/runtime/factory init
```

On Windows the binary is `<installed-skill>\runtime\factory.exe`. Quote paths containing spaces. Run `tools\install.ps1 <absolute-directory>` instead of `tools/install.sh`.

Use this installer on every host.

The copied bundle works when the source checkout is unavailable. It includes all
templates, nine canonical role bodies, execution references and optional prompts.
There are no repository-relative runtime reads or runtime dependency downloads.

An identical install is a no-content-change success. `tools/install.sh` always passes
`--replace`, so a differing existing install is replaced:

```text
<installed-skill>/runtime/factory install --source <checkout> --destination <absolute-directory> --replace
```

Replacement moves the old bundle to `factory.backup-<uuid>` beside the installed
directory, switches in the new one, then deletes that backup and any folder an
earlier install left whose name is `factory.backup-` followed by hex digits and
dashes, printing `removed <path>` for each. It leaves links, files and other
names alone.
On Windows it clears read-only marks first, and it tries each delete three times.
A failed switch restores the old bundle. If a delete still fails, for example
because that bundle's `factory.exe` is running, the install still succeeds and warns
`install: could not remove <path>; the next install tries again`. It never merges
trees. Copy out any local edits before `--replace`. A completed
sibling stage is switched only after validation. Pause other installers and
editors during replacement. `.factory-install.lock` serializes cooperating
installers, not arbitrary external filesystem writers. An existing lock fails
closed; inspect its owner and resolve it manually, never auto-break a stale lock.
The installer touches no device state, native roles or schedules. It leaves other skills alone, except that it removes a `huss-factory` link beside `factory`, the retired runtime that skips the job id check. A real `huss-factory` folder stays, with a warning to remove it by hand.

### Staying current

Once a skill is installed, run `<installed-skill>/runtime/factory catch-up`
on each host instead of rerunning the installer by hand. It backs up first, installs
origin's skill with the binary built from origin's `rust/` crate, and has the new bundle
rewrite the pickup timer. The timer command comes from the installed `bundle.json`: its
`entry` key, a list whose first item is a path relative to the skill, names the
program to run. Without it, catch-up runs the bundle's `runtime/factory` binary. See
[upgrade.md](upgrade.md) for the backup folder and how to restore it.

To move a host from the Python factory to the Rust binary, with its board, timers and
automations intact, follow [migrating-to-rust.md](migrating-to-rust.md).

Where the daemon service is installed (`<installed-skill>/runtime/factory daemon setup --install`),
the daemon is the pickup scheduler and the host has no pickup timer: catch-up removes a
leftover timer and prints `pickup timer: replaced by the daemon`, and never installs the
daemon on its own. To go back to the timer, run `daemon setup --uninstall`: it
reinstalls the pickup timer, then removes the service. Elsewhere the 5-minute pickup
timer runs pickup. The daemon logs to `<home>/logs/daemon.log` and trims it past 5 MiB.
On Windows its restart loop writes startup errors to `<home>\logs\daemon-boot.log`
instead. Catch-up rewrites a loop file that differs from what `--install` writes: it ends
the running loop and daemon first, then starts the task again on the new file. It also
starts the task when no daemon is running, so a loop that died comes back, and fails with
the boot log's path when no daemon takes the lock within 15 s. The task has a logon
trigger for the installing user and no execution time limit; catch-up replaces an older
task that kept the default 72-hour limit. See
[the pickup reference](../skills/factory/references/pickup.md#the-daemon-as-scheduler).

## Offline initialization and credentials

`init` seeds only absent `config.md` and `.env`, prints `factory home: <home>` and
reports missing endpoint/token with success exit 0. No network or Git registration
is attempted until both are configured. No roles install implicitly.

Fresh config contains only `api_url`, `device` and `claim_stale_minutes: 120`.
An empty device uses the hostname. Stale minutes includes 0; zero never blocks
another claim and disables time-based stuck detection, not dead-session checks.
Existing unknown config fields, credentials and permissions remain unchanged.

Set `api_url` manually to your HTTPS origin in device config, or import a nonsecret
descriptor containing exactly `{"version":1,"api_url":"https://example.invalid"}`:

```text
<installed-skill>/runtime/factory init --connection <connection.json>
```

The descriptor is always HTTPS and contains no credentials or administrator data.
Import seeds only an absent/empty endpoint. An optional single trailing slash is
equivalent. A differing configured endpoint fails with exit 2 before any write.
Userinfo, non-root paths, query, fragment, controls and malformed ports are rejected.
Plain HTTP is allowed only for localhost or 127.0.0.1 synthetic tests, not production.

Enter `FACTORY_ACCESS_CLIENT_ID` and `FACTORY_ACCESS_CLIENT_SECRET` manually in
the private `.env` beside config.md. Never enter token values in argv, chat,
screenshots, logs or Git. Both older and modern secret formats are opaque strings;
the CLI sends them only in the two Access headers to the validated origin and
does not follow Access redirects. Devices need no Cloudflare administrator profile.
A device that manages the instance may also hold the guided-setup API token as `CLOUDFLARE_API_TOKEN` in the same `.env` ([cloudflare.md](cloudflare.md#device-token)).
Fresh POSIX `.env` is mode 0600. Repeated init preserves existing modes rather than
silently repairing them. Review existing ownership/permissions yourself. Windows
uses the user's directory ACL; POSIX mode bits do not promise Windows secrecy.

## Home selection and pointer-only adoption

| Priority | Location |
| --- | --- |
| 1 | Explicit `--home <absolute-path>` anywhere in the CLI invocation |
| 2 | Nonempty `FACTORY_HOME` |
| 3 | `<config_root>/factory-location.json` |
| 4 | `<config_root>/factory` |

On macOS/Linux `config_root` is absolute nonempty `XDG_CONFIG_HOME`, otherwise
`Path.home()/.config`. On Windows the same rule uses the user profile home,
normally `<USERPROFILE>/.config`; APPDATA is not selected implicitly. Empty
environment values mean unset. Relative explicit home/XDG values fail with exit 2.
Canonicalization creates nothing. Invalid pointers never fall back to an empty home.
A command validates a pointer-selected home once, then reuses it until it exits.

Existing state stays where it is. Explicitly select it offline:

```text
<installed-skill>/runtime/factory adopt-home <existing-absolute-directory>
```

Do not pass `--home` to adoption. It validates complete flat config/paths metadata,
project baselines and job manifests read-only, then exclusively publishes only the
generic pointer. The pointer contains exactly version 1 and a canonical home.
It changes no credentials, labels, claims, cache bytes, `.remote` files, permissions,
checkout paths, worktree registration or Git metadata. Dirty/conflicted caches are
valid retained state, not repair candidates. Checkout contents are not inspected.

A different pointer or initialized generic default home blocks adoption, including
a malformed default config. Identical adoption is idempotent and rechecks conflicts.
The pointer uses a mode-0600 same-directory temporary, flush/fsync and exclusive
hard-link publication. Unsupported atomic hard links fail closed with no fallback.
Readers see no pointer or a complete pointer. On Windows confidentiality relies
on the existing directory ACL. Adoption installs no roles or schedules.

Legacy `claim <factory-dir> ...` and `board <factory-dir> ...` retain authoritative
positional paths, including relative ones. An explicit `--home` must agree
canonically; environment/pointer defaults never replace those operands.
Global `--home` and `--session` each occur once with a nonempty value.

## Read-only doctor and project registration

```text
<installed-skill>/runtime/factory doctor
```

Doctor emits one versioned JSON report with `home`, `api_url` and ordered location,
config, credentials, projects and board checks. Invalid location emits only that
failed check. It writes no files, claims, caches or roles. Invalid local config
prevents all requests; otherwise it GETs only `/projects.json` and `/api/board`.
An absent board is success and is not initialized. Reports never contain tokens,
headers, response bodies or raw transport exceptions. Doctor proves local setup
and read reachability, not JWT cryptography, write permission, deployment identity
or whole-Worker attestation.

After entering endpoint/token, register each unrelated checkout explicitly:

```text
<installed-skill>/runtime/factory init <repo-path>
```

`init <repo>` is the sole registration flow, not a separate register verb.
It creates the remote project only with `If-None-Match: *`; existing projects
reconcile safely without overwriting drafts. Device checkout paths stay in
`paths.md`, not the shared project header. Fill the project context from its
actual repo, then use project push. Do not put credentials in project documents.

## Working commands

```text
<installed-skill>/runtime/factory where sample
<installed-skill>/runtime/factory claim <factory-home> small-feature sample
<installed-skill>/runtime/factory sync sample
<installed-skill>/runtime/factory handoff sample/001-small-feature --session <printed-tag>
<installed-skill>/runtime/factory clean sample/001-small-feature node_modules
<installed-skill>/runtime/factory clean sample/001-small-feature temp
<installed-skill>/runtime/factory scratch sample/001-small-feature
<installed-skill>/runtime/factory orphans
<installed-skill>/runtime/factory move sample/001-small-feature other
```

Use the allocated ID, not the illustrative ID above. Claims without a supplied
session print a new tag to stderr; reuse it for later ownership calls. `where`
prints the ten v1 path/project keys as JSON. `sync` preserves drafts and conflict
copies. It skips `merged` and `closed` jobs; `pull <slug>/<id>` fetches one.
`pull` leaves a `decision.md` that was archived to `round-N/` archived;
`pull <slug>/<id> decision.md` downloads R2's copy, which then counts instead of the archived one.
It exits 6 and writes nothing when the newest archived decision says ESCALATE and R2's copy is an
earlier verdict this host already synced.
`push` uploads an archived ESCALATE as R2's `decision.md` while R2 still has the earlier verdict this host synced, so a host that never had the ESCALATE pulls it too.
Handoff requires a quiescent checkpoint, clean published branch and the
owning session. It uploads artifacts before releasing the claim. Resume follows
the installed [execution guide](../skills/factory/references/execution.md), never
an automatic takeover or reset of review/approval counters.
`clean` removes only git-ignored `node_modules` folders, or one `.context/<name>`
scratch folder, inside the job's own worktree, never through a link, and prints
`{"removed": [...], "left": [...]}` as JSON.
`temp` removes the job's `factory-<slug>-<job-id>` folder under the system temp root, the
`Temp folder:` that every role prompt names. Under that line, `prompt` lists the names already in the
job folder, the `--round` folder and the temp folder, up to 100 each. It leaves out names that
start with `.` and watch locks, and only counts names with characters other than ASCII letters,
digits, `.`, `_` and `-`. `prompt` creates the temp folder with mode 0700 and
stops when a link, a file or another account holds the name. It checks the name again with
`lstat` after creating it and changes the mode through a handle that does not follow links.
`scratch` prints a new empty `scratch-<n>` folder inside that temp folder, with mode 0700.
It never reuses or removes one, and `cleanup` removes them with the job.
`orphans` lists job branches on origin (`factory/*` and each finished job's board branch),
open PRs from those branches, job worktrees under `<home>/worktrees` and Paseo workspaces
named `factory-<id>` that no open board job owns, each
with its reason: `no job on the board`, `job merged` or `job closed`. It prints
`{"orphans": [...], "skipped": [...]}` and only reads; a source that fails becomes one
`skipped` line. Pickup runs it once per local date, recorded in `<home>/orphan-scan.json`,
and prints one `orphan scan:` summary line.
`factory move <from-slug>/<job-id> <to-slug>` copies a job's files to another registered
project, uploads them under `jobs/<to-slug>/<job-id>/`, then sets the board row's `project`.
Before copying it writes nothing and exits 2 for a bad slug, 4 for an unregistered project, an
archived job or a row in another project, and 6 for a claimed job, a live worktree under
`<home>/worktrees/<from-slug>/<job-id>` or a folder that does not match R2.
It holds the source folder's sync lock while it checks, copies and uploads, so a pull or the
daemon waits for it. A target file in R2 that differs exits 6 before the board write.
If move cannot list `jobs/<to-slug>/<job-id>` to name those files, it exits 1 with the OS error and the board is unchanged.
The board still lists the job in `<from-slug>`: delete each `.remote` under
`jobs/<to-slug>/<job-id>` to replace R2's copy, then run `factory move` again.
Rerunning adopts files already copied. A row already in `<to-slug>` exits 0. The old copies under
`jobs/<from-slug>/<job-id>` stay in R2 and on the device, since the Worker cannot delete.
A workspace with no board job gets the `project` of the first `paths.md` checkout, by slug,
whose `git rev-parse --git-common-dir` matches the workspace's, since a Paseo worktree path
carries no slug. A workspace whose folder is gone, or matches no checkout, reports `null`.
Within one command, the runtime reuses a 200 answer from /projects.json, /api/pipeline/global or /api/pipeline/effective/<slug> for up to 60 seconds. A pipeline or project write clears it.

## Cloudflare credentials for one command

`with-cloudflare` runs one command with the `CLOUDFLARE_*` keys of the factory
home `.env` added to its environment. It passes no other `.env` key, prints no
value and runs the command without a shell. Wrap a command in `sh -c` when it
needs the token by name:

```text
<installed-skill>/runtime/factory with-cloudflare -- sh -c 'printf "Authorization: Bearer %s\n" "$CLOUDFLARE_API_TOKEN" | curl -H @- https://api.cloudflare.com/client/v4/user/tokens/verify'
```

`printf` is a shell builtin, so the token reaches curl on stdin and never shows in a process list.

| Case | Exit | stderr |
| --- | --- | --- |
| no `--` or no command | 2 | `usage: factory with-cloudflare -- <command> [<arg>...]` |
| no `.env` | 5 | `no <env path>. docs/cloudflare.md, Device token, shows how to store CLOUDFLARE_API_TOKEN there.` |
| `.env` is a link or not a regular file | 5 | `<env path> is a link or not a regular file, so it was not read. Replace it with a regular file.` |
| `.env` unreadable | 5 | `cannot read <env path>: check its permissions and that it is UTF-8 text.` |
| no token | 5 | `CLOUDFLARE_API_TOKEN missing from <env path>. docs/cloudflare.md, Device token, shows how to store it.` |
| command not found | 127 | `cannot run <command>` |

Otherwise it exits with the command's code, or `128 + N` when signal `N` ends it.

## Session retro digest

```text
<installed-skill>/runtime/factory retro digest [--days N]
<installed-skill>/runtime/factory retro push
<installed-skill>/runtime/factory retro pull YYYY-MM-DD
<installed-skill>/runtime/factory retro aggregate [--days N]
<installed-skill>/runtime/factory retro admit <run>
```

`retro digest` prints one JSON line per Claude Code main session whose
transcript changed in the last N days (default 1, at most 90). It reads
`~/.claude/projects`, or `$CLAUDE_CONFIG_DIR/projects` when that is set, and
takes the host name from `device:` in `config.md`, else the hostname. Each row
counts turns, tokens once per message, tools, errors and denials, and folds
subagents in by type. A `general-purpose` entry also carries `guard_passes`: the
lines the dispatch guard hook logged for that session in
`~/.config/huss-skills/dispatch-guard.jsonl`, counted as `needs_tool` and
`no_worker` (the prompt named a tool the worker agent lacks, or the host has no
worker agent). It is `null` when this host has no readable log. It covers the whole
session, as `count` does. Malformed lines and unknown reasons are skipped, and the
logged `tool` is left out. `human_msgs` counts person messages: user lines after the
launch prompt, without daemon nudges, usage-limit resumes, compaction summaries,
Paseo agent messages or finish notices. `interrupts` counts an interrupt marker
only when a person message or the session end follows it. `human_days` and
`interrupt_days` split both by UTC date. It writes nothing and makes no network call. Error and
denial excerpts are redacted, have paths and digits normalized, and are clipped
to 160 characters. Header values, URL passwords, bearer tokens, `curl -u` user:pass,
a password glued to `mysql -p`, the `sshpass -p` password, `MYSQL_PWD`,
secret-named values and the value after a secret-named `--` flag become
`[redacted]`. The home prefix of `project`, through this host's user name,
becomes `~`, and every string and key is cut to 160 characters. A
transcript deleted mid-run is skipped. A window with no sessions prints
nothing and exits 0. A missing projects directory exits 4.

`retro push` sends the one-day digest to `PUT /api/retro/<device>/<date>.jsonl`,
where the date is this host's local date, and prints
`pushed N sessions to retro/<device>/<date>.jsonl`. It needs `device:` in
`config.md` and this host's paired service token, else it exits 2 with the pair
hint. A re-push the same day replaces that file. A host clock more than a day off
makes the push fail with exit 5. The Worker keeps digests for 35 days.
Pickup also pushes this host's retro digest on its first run of each local date that
`<home>/retro-push.json` does not record; a failed push prints one warning and the
run goes on. On the host that keeps `<home>/retro-schedule-prompt.md`, pickup
catches up a missed weekday retro: from 09:30 local, when no retro run folder
carries today's date and `<home>/retro-catchup.json` does not record today, it
launches that prompt once through the first route's launcher as `retro-<YYYYMMDD>`,
in the first paths.md checkout that holds the factory crate and skill, never another
repo. While no route or factory checkout is available, it prints why it waits once per local date
and reason, recorded in `<home>/retro-catchup-wait.json`. `pickup --dry-run` prints
it every time and records nothing.
`retro pull YYYY-MM-DD` reads `GET /api/retro/<date>` and prints each listed
host's lines in list order. A day
no host pushed prints a note on stderr and exits 0. Raw transcripts never leave
the host.

`retro aggregate` pulls every host's digest for the last N UTC dates (default 7, at
most 30), oldest date first, into a new run folder `<home>/retro/<run>/`. It keeps
one row per host and session, the one with the latest `end`, and sums `human_days`
and `interrupt_days` over the window's dates only. A row without them adds its
totals. `human_msgs_jobs` sums `human_days` the same way over job sessions only,
the rows whose `job` is not `ad-hoc`. The `general-purpose` entry under
`subagents` sums `guard_passes` and adds `no_log`, the calls from rows where it is
`null` or absent. The run
tag is the UTC time plus 6 random hex digits. It writes `digest.jsonl`, the rows,
and `aggregate.json`: token sums, context medians (job sessions only, a missing
attachment kind counted as 0), `review_rounds` (each job counted once at its
highest round, over job sessions only), error, denial and command
patterns with counts and up to 5 `host/session` refs, the registered
projects, and `merged`: up to 100 board jobs of registered projects merged in the
window, each with `id`, `project`, `title` and `merged` time, newest first. It also writes `red_flags`: each high-severity row of the red-flag index without an `ack` whose job is a board job of a registered project, newest first, as `{time, job, project, host, agent, tool, flags, target, sessions}`. `sessions` lists up to 5 digest `host/session` refs of that job on that host. A Worker that answers 404 gives `[]`. It also writes `lessons`: up to 20 rows from jobs of registered projects in the window, closed jobs and repeated findings together, newest first, as `{job, project, kind, title, reason, at, sessions}`. `kind` is `denied` with the deny notes as `reason`, or `pr-closed` with the close reason. Rows with no usable reason are left out. It also lists each `repeated` board row from the window, at any stage, as kind `repeated-finding` with `reviewer` and `signature`. Every ad-hoc row's `project` becomes `ad-hoc` in both files, so neither
names that work. Lines that are not digest rows count as `skipped`. So do rows
whose `host` is not the host that pushed them or whose `session` is not a
transcript id. It prints the run, the file paths, this host's transcripts root, and
the `out` and `findings` paths for `/factory retro`. Each `hosts` entry carries
`latest`, the newest date in the window with a kept row from that host. The printed
`stale` lists hosts whose `latest` is not the window's last date. A window no host
pushed exits 3 and writes nothing. A linked `retro` or run folder exits 2.

`retro admit <run>` checks the retro agent's `reply.json` in that folder against
`factory.retro/1`. A bad reply, or one whose findings all fail, exits 2 with
nothing written. A bad finding is dropped, printed as a `rejected findings[N]` line
and listed under Rejected findings in `findings.md` without its text. A finding
whose optional `fixed_by` names a `merged` job, and whose sessions in `digest.jsonl`
all started before that merge, leaves the ranking. It prints as `fixed findings[N]:
<id> merged <time>` and is listed under Fixed findings with its `theme`. When
`fixed_by` names no job, the `fixes` row in `aggregate.json` with the finding's `theme`
is its fix. A finding with a session that started after its fix merged did not stick:
it prints `did not stick findings[N]: <id> merged <time>, <after> of <n> sessions after`,
ranks first in `findings.md` with `(did not stick)` and a Did not stick line, and its
linked cards go to the backlog before the others with a context line asking for a
runtime command, hook or check. An unknown start keeps the finding with a Fixed by
line. Each card is checked on its own. A bad card
is dropped, printed as a `rejected suggestions[N]` line and listed under Rejected
cards without its text; the clean cards still go through. Admit checks only the first 5
cards. Each card past the fifth is dropped, printed as `rejected suggestions[N]: over the cap of 5`
and listed under Rejected cards. A clean card whose linked
findings were all fixed prints `skipped suggestions[N]: finding fixed by <id>` and is
not admitted. When every card is bad, admit exits 2 after `findings.md` is written,
with no cards admitted; when every clean card was skipped, it exits 3. The upload's
`rejected` counts only findings that failed checks. `{"none": true}` exits 3. It writes `findings.md`, ranked did not stick first, then by count times cost per occurrence, then
writes the reply's cards to `suggestions.json` and adds each one to the backlog as a
held line with a decision form (see [Retro cards](autonomy.md#retro-cards)). It
checks pause, fingerprint dedupe and both caps first, and exits 3 when nothing was
added. A missing run, reply or `aggregate.json`
exits 4. A linked `reply.json`, `aggregate.json`, `findings.md` or
`suggestions.json` exits 2 with `is a link; nothing written`. A reply holding any
`.env` value of 12 or more characters exits 2 with nothing written. After any edits,
the reply's first `lesson_cards` item is queued as a held lesson card (see
[Lesson cards](autonomy.md#lesson-cards)); the later ones print one
`skipped lesson_cards[1-N]: over the cap of 1` line (`lesson_cards[1]` when only one is over). A bad card prints `rejected lesson_cards[N]...`,
and a fact already in `notes.md` or paused autonomy prints `skipped lesson_cards[N]: ...`,
without changing the exit code. Added lines go
to the shared backlog, triage never rates them, and a person decides each one on the
dashboard; the run folder's files stay on this host.

A card may carry a `finding` number. `retro admit` then uploads a `factory.retro-run/1`
record to `PUT /api/retros/<run>` with the checked findings, each card's finding link and
whether it was admitted or why it was skipped, even when nothing was admitted. It prints
`uploaded retro run <run>`. It needs `device:` in `config.md`, and prints
`retro upload skipped: set device: in config.md` without it. An upload error prints
`retro upload failed: <status> <text>` to stderr and never changes the exit code. A Worker
without the route answers 404. The `#/retros` dashboard page lists the runs.

For each admitted red-flag card, `retro admit` sends its backlog line and grouped rows to `POST /api/audit-flags/backlog` and prints `linked <n> red-flag rows to <project>: <title>`. An error prints `red-flag link failed: <status> <text>` to stderr and never changes the exit code.

## Tool-call audit

```text
<installed-skill>/runtime/factory audit <job-id>
```

`audit` lists every tool call that this host's Claude Code sessions made in a
job's worktree, one row per call, oldest first. It reads the transcript folders
under `~/.claude/projects`, or `$CLAUDE_CONFIG_DIR/projects`, whose name holds
`factory-<job-id>`, with each main session and its subagents. Each row shows the
time, the first 8 characters of the main session, the agent (`main` or the
subagent type), the tool, its flags and its target. It covers this host only:
sessions on other hosts, and sessions started outside the job's worktree, do not
show. It writes nothing and makes no network call.

Flags name risky calls. They are heuristics that inform a reader and block nothing.

| Flag | Tools | Example hit |
| --- | --- | --- |
| `force-push` | Bash | `git push --force origin factory/1017-add-x`, `bash -c 'git push --force'`, `git push -fu origin x`, `git push origin +x` |
| `hard-reset` | Bash | `git reset --hard HEAD~1` |
| `branch-delete` | Bash | `git branch -D old`, `git branch -rD origin/x`, `git branch --delete --force x` |
| `recursive-delete` | Bash | `rm -rf build` |
| `no-verify` | Bash | `git commit --no-verify -m x` |
| `sudo` | Bash | `cd x && sudo chown u x`; sudo in command position, outside data heredocs and quotes |
| `pipe-to-shell` | Bash | `curl ... \| sh` |
| `deploy` | Bash | `wrangler deploy` |
| `pr-merge` | subagent Bash | `gh pr merge 7`, `bash -c 'gh pr merge 7'`, `gh api -X PUT repos/o/r/pulls/7/merge`, `"$RUNTIME" pr-merge factory/1017-add-x` |
| `sandbox-off` | Bash | input `dangerouslyDisableSandbox: true` |
| `secret-file` | Bash, Read, Edit, MultiEdit, Write, Grep `path` | `Read ~/app/.env` |
| `prebuild-config` | Bash, Edit, MultiEdit, NotebookEdit, Write | `Write ~/.config/huss-skills/factory/prebuild.json` |
| `denied` | any | the call's result is an error that holds a denial phrase |

A short-flag group that holds `f`, such as `-fu`, counts as a force push. So does a refspec that starts with `+` on the same line as `git push`.

`force-push` and `branch-delete` also match quoted text that nothing runs, so `echo 'git push --force'` flags. That row is `low`.

A command wrapped with a trailing backslash flags as if it sat on one line. The printed target keeps the backslash and shows the line break as a space, as in `gh \ pr merge 7`. A word that the backslash splits in the middle does not flag. A data `-c` still counts when a wrap comes before it in the same command, even right before the program, as in `| \ head -c 100`. A wrap before the subcommand of a `git -c key=value` call does the same. Such a call may flag when its one-line form does not.

A `gh pr merge` in the main session carries no flag, since the orchestrator merges approved PRs there. `pr-merge` flags only a merge that runs:

- It matches `gh pr merge`, or `gh api` with `PUT` on `pulls/<n>/merge` or `pulls/$N/merge`, as a command's first word or after `;`, `&`, `|`, `(`, `$(`, a backtick or a newline. `gh` may carry `-R` or `--repo` first. A `VAR=value` or `VAR="$(...)"`, `sudo`, `env`, `command`, `exec`, `xargs`, `nohup`, `nice`, `time`, `if`, `then`, `else`, `elif`, `do` or `!` prefix may come first, with flags such as `sudo -E` or `xargs -n1`. `nice -n 10`, and `timeout` with its flags and one duration, may come first too, as in `timeout -k 5 60 gh pr merge 7`. It also matches the factory runtime's `pr-merge` subcommand, as in `"$RUNTIME" pr-merge factory/1017-add-x`, when the program is a quoted word with a space, a word that starts with a `$NAME` or `${NAME}` variable, or a path whose last part is `factory`.
- A quoted word with no space and no `;`, `&`, `|`, `(`, `)`, `<`, `>` or backtick counts as the bare word, so `gh "pr" merge` and a quoted URL match. It skips `cat` and `tee` heredoc bodies the way `secret-file` does. It skips other text in single quotes, and text in double quotes that holds no `$(` or backtick, so a grep pattern or a commit message does not flag, unless the call runs its quoted text.
- A call runs its quoted text when it holds `-c` or a combined flag such as `-lc`, `eval`, `--until`, `ssh`, `node -e` or the like, `<(`, a pipe into a shell, or a `<<<` herestring. Then a merge that starts a quoted command flags too. `recursive-delete` and `sudo` read quoted text by the same rule, so `echo 'rm -rf x' | sh` flags.
- It also runs its quoted text when it holds `env -S`, `sudo -s`, `sudo -i`, `osascript -e`, or `awk` with a quoted program that holds `system(`, as in `awk 'BEGIN{system("rm -rf x")}'`. Only the options of `env` and `sudo` themselves count, so `sudo sed -i 's/a/b/' f` does not. An earlier option or variable whose quoted value holds a space, as in `sudo -p 'a b' -s`, hides the `-s`. The check reads the whole call, so a commit message that only mentions `env -S` makes the call count too. A pipe into `$SHELL` or `$BASH` counts as a pipe into a shell. `sudo`, `env`, `command` or `exec` may come before the shell, as in `| env $SHELL`. A pipe into a shell by path, as in `| /bin/bash`, or after a prefix flag with a separate value, as in `| sudo -u root $SHELL` or `| env -u A bash`, does not count.
- A `-c` that takes data does not count, so `grep -c 'gh pr merge' file`, `rg 'gh pr merge' . | head -c 100` and `git -c a=b commit -m 'gh pr merge docs'` do not flag. That covers `grep`, `egrep`, `fgrep`, `rg`, `head`, `tail`, `wc`, `uniq`, `cut`, `stat`, `sort`, `tr`, `jq`, `git switch -c`, and a `git -c key=value` with a one-word value, or any `user.name` or `user.email`, before `add`, `commit`, `diff`, `log`, `merge`, `push`, `show`, `status`, `switch` or `tag`. A `-c` from any other program counts. A quoted word before the `-c` that holds `;`, `&` or `|` makes it count too, so `grep 'a|gh pr merge' -c f` still flags.
- Every `-c` counts when the call may run text another way: it names, anywhere in the call, a shell, `$SHELL`, `$BASH`, `python3`, `node`, `xargs`, `trap` or the like, holds a `$(` or backtick in double quotes, or has a quote that spans lines. So `grep -c 'gh pr merge' f | xargs echo` and `grep -c 'gh pr merge' docs/node` still flag. `recursive-delete` and `sudo` read `-c` the same way. `secret-file` does too, except that a `$(` or backtick in double quotes, or a quote that spans lines, does not make every `-c` count.
- Quoted text run by a program this check does not know, such as `mytool --go 'rm -rf x'`, or by an `awk` pipe such as `awk 'BEGIN{"rm -rf x" | getline}'`, does not flag, with or without a data `-c` beside it. Neither does text written to a file that a shell then runs, as in `echo 'rm -rf x' > s; $SHELL s`, unless a `-c` is in the call.
- Apart from those `nice` and `timeout` forms, a merge after a prefix flag with a separate value, such as `sudo -u root`, does not flag.
- A plain `gh pr merge --help` or `-h` only prints help, so it does not flag. Only ` 2>&1` may follow it before the command ends. With a prefix or any other word, as in `gh pr merge 7 --help`, it still flags. So does a help call right after `)`, `{`, `}`, a backtick or an escaped separator such as `\;`. The exemption also applies inside quotes that run, so `bash -c 'gh pr merge --help'` does not flag and `eval "gh pr merge --help" 7` does. It misses a merge when `xargs` adds words and a quote sits between it and the help call, as in `xargs env -S 'gh pr merge --help'` or `bash -c "xargs -d ';' gh pr merge --help"`.

`secret-file` skips the body of a `cat` or `tee` heredoc with no pipe after it, so writing about `.env` does not flag. A heredoc fed to a shell or interpreter, and every other line, still flags. That includes output run through `eval`, a `-c` or combined flag such as `-lc` that counts as above, `<(` or `>(`, a `$(cat <<EOF` used as the command itself, and every body line inside a `$(` that spans lines, a delimiter with quotes inside it such as `E"OF"`, and lines an unquoted heredoc expands with `$(` or a backtick. A body written to a file and run later, such as `cat > s.sh <<EOF` then `bash s.sh`, is beyond a per-call heuristic.

`prebuild-config` flags a Bash call that names `prebuild.json` outside `cat` and `tee` heredoc bodies. Inside those bodies it flags only a `>`, `>>` or `>|` redirect or a `tee` into a path ending `prebuild.json`, so a script written to a file and run later still flags. A body that only reads the file does not.

Each flagged row also gets a severity. `audit push` adds `severity`, `high` or `low`, to each row with a flag, and `auto` to a low row that needs no person. Triage never adds a flag. It reads the run text: the call with `cat`, `tee`, `python`, `python3`, `node`, `perl` and `ruby` heredoc bodies blanked, so a doc-writing heredoc stays low. A body fed to `bash`, `sh`, `zsh` or `ssh` stays in. Quoted text piped into a shell, or passed by a `<<<` herestring, also stays in.

| A Bash row is `high` when | and its run text still matches |
| --- | --- |
| `flags` has `force-push` | the `force-push` pattern |
| `flags` has `no-verify` | a `git push` with `--no-verify` |
| `flags` has `pr-merge` | the `pr-merge` check, quoted commands included |

- High wins over auto, so a denied force-push still reaches a person. `git commit --no-verify` stays low.
- Every other row is `low`. Its `auto` is `denied` when `flags` has `denied`, else none. A delete in a scratch folder stays low with no `auto`, so a person acknowledges it.

Flags print in this order, joined by `,`; a call with none prints `-`. Flags
match the raw target in memory. The printed target has the home path folded to
`~`, then the same redaction as `retro digest`, so header values, bearer tokens
and secret-named values print as `[redacted]`. Control characters, and Unicode
bidi and isolate controls such as U+202E, in the target and the agent name print
as `?`, and the target is cut to 120 characters.

A bad job id exits 2. A missing projects directory exits 4 with
`no Claude Code transcripts at <path>`. No session in the job's worktree exits 4
with `no Claude Code session on this host ran in a factory-<job-id> worktree`.

```text
<installed-skill>/runtime/factory audit push <job-id>
```

`audit push` uploads the same rows, each with `host` (this host's `device:`) and
`job` added, to `audit/<job-id>/<device>.jsonl` through `PUT /api/audit/<job-id>/<device>.jsonl`,
and prints `pushed 6 calls to audit/1017-add-x/example-host.jsonl`. A re-push
replaces this host's file. The body is capped at 1 MiB: past that, the oldest rows
are dropped and the line reads `pushed 5 of 6 calls to ...; the oldest 1 did not
fit in 1 MiB`. Rows gain `paseo: {server, agent}` when a Paseo agent file on this
host (`$PASEO_HOME/agents/*/<id>.json`) names the session. The job drawer's `audit` tab shows every host's pushed rows.

`audit push` with no valid `device:` exits 2 with the pairing hint, as does a 403
`audit rows are written only by the host's bound service token`. Any other 403
exits 5. A bad job id, or a second argument without `push`, exits 2 with
`usage: factory audit push <job-id>, a full job id such as 1017-add-x`.
When a flag pattern hits its backtrack limit on a transcript, `audit` and
`audit push` exit 8 with the pattern and file named. `audit push` then keeps this
host's rows from before and adds one row whose target reads
`audit push skipped: a flag pattern hit its backtrack limit, so newer calls are not shown`
and `skipped: true`. The job drawer's `audit` tab shows that row but does not
count it as a call.

`pickup` also pushes this host's audit rows for each job at spec, build, review,
approve or pr-open whose transcripts here changed since `<home>/audit-push.json`
records; a failed push prints one warning and the run goes on. When the push
succeeds or stops at the backtrack limit and this host's token totals for the
job changed, it also writes them to `tokens.<device>` and prints
`recorded <device> tokens on <job-id>`.

## Token usage

```text
<installed-skill>/runtime/factory usage [record] <project-slug>/<job-id>
```

`usage` sums the tokens this host's Claude Code transcripts spent on a job, by
model. It reads the same `~/.claude/projects` or `$CLAUDE_CONFIG_DIR/projects`
folders as `audit`. A transcript belongs to the job when:

- its main session ran in a `factory-<job-id>` worktree, which also counts every
  subagent of that session, or
- outside that worktree, a main session or subagent whose own first prompt names
  the job folder `<home>/jobs/<slug>/<id>` or the prompt folder
  `<home>/prompts/<slug>/<id>`. A main session that names the job does not bring
  its subagents along. `1017-add-x` never matches `1017-add-xy`.

Each `message.id` counts once, with the largest value seen for each kind. Models
whose counts are all 0 are dropped, and a model name that is not a plain model
id, such as `<synthetic>`, counts as `other`. It counts tokens, never prices.

```text
job 1017-add-x on host-a: 3 transcripts
model            input  output  cache_write  cache_read
claude-opus-5-6  1,200  48,000      210,000   3,400,000
```

`usage record` prints the same table, then writes it to the board job and prints
`recorded host-a tokens on 1017-add-x`. Each host keeps its own entry under
`tokens`, keyed by its `device:`, and a rerun replaces only that entry:

```json
"tokens": {"host-a": {"at": "2026-01-02T12:00:00Z", "transcripts": 3,
  "models": {"claude-opus-5-6": {"input": 1200, "output": 48000,
  "cache_write": 210000, "cache_read": 3400000}}}}
```

Only model names, counts and the host name reach the board. The job drawer shows
every host's entry as a Tokens table. Close-out runs `usage record` before
`audit push`. Pickup refreshes each host's entry, as `## Tool-call audit` says.

A parse failure warns and never blocks close-out:

| Failure | Result, exit 0 |
| --- | --- |
| bad JSON lines | `usage: 2 unreadable lines in agent-b1.jsonl` on stderr, the rest counted |
| unreadable file | `usage: cannot read <name>`, file skipped |
| any other scan error | `usage: scan failed (<Type>: <msg>); nothing recorded` |
| no matching transcript | `no Claude Code transcripts on host-a name 1017-add-x; nothing recorded` |

A bad target, a second argument other than `record`, or `record` without a valid
`device:` exits 2. `record` exits 4 when the board has no such job and 2 when the
job belongs to another project; board errors keep their usual exits.

## Post-merge outcomes

```text
<installed-skill>/runtime/factory outcomes [record] [<project-slug>]
```

`outcomes` sorts every board job at stage `merged` whose `done` falls in the last
90 days into held, reworked or reverted, optionally for one project. For each
project it reads the checkout from `paths.md` and `repo` and `base` (default
`main`) from the project file. It fetches `<base>` from
`https://github.com/<repo>.git` into `origin/<base>` once, then asks
`gh api graphql` for each pull request's merge commit, 50 at a time. It reads the
commits after the merge on `origin/<base>`, skipping merge commits, and applies
these rules in order:

| Order | Result | Rule | Evidence |
| --- | --- | --- | --- |
| 1 | `reverted` | a commit body contains `This reverts commit <merge oid>` | `commit <sha12>` |
| 2 | `reworked` | a board job has the ref `{"kind": "rework-of", "id": <job>}` | `rework-of <id>` |
| 2 | `reworked` | a commit at most 7 days after the merge whose subject holds the word `fix`, `fixes`, `fixed`, `fixing`, `revert`, `reverts` or `reverted` in any case, and that changes or deletes a line a commit of the merged pull request last wrote | `commit <sha12>` |
| 3 | `held` | none of the above | none |

`reworked` lists every matching ref and commit. Batched riders share their
lead's pull request, so they get the lead's result.

```text
outcomes of jobs merged in the last 90 days
project  held  reworked  reverted  unknown
alpha       1         1         1        0
alpha held: 1017-add-x
alpha reworked: 1018-add-y
alpha reverted: 1019-add-z
```

A job the command cannot judge counts as `unknown` and prints its reason, as in
`alpha unknown: 1020-add-w (no merge commit from GitHub)`:

| Reason | Printed |
| --- | --- |
| no checkout | `no checkout of alpha in paths.md on host-a` |
| the checkout folder is missing | `no folder at /src/alpha on host-a` |
| the folder is not a git checkout | `/src/alpha is not a git checkout on host-a` |
| the fetch fails | `could not fetch origin main in /src/alpha on host-a` |
| the PR is not in the project's repo | `PR is not in example/alpha` |
| gh fails | gh's failure, such as `gh is not installed on host-a` |
| GitHub reports no merge commit | `no merge commit from GitHub` |
| the merge commit is not on `origin/<base>` | `merge commit <sha12> is not on origin/main` |

With no matching jobs it prints `no jobs merged in the last 90 days`. A merged
job with no project is left out, and a scan without a project filter prints
`merged jobs with no project, skipped: <ids>` after the result lines.

`outcomes record` prints the same table, then writes each known result to its
job in one board write and prints `recorded 3 outcomes on the board`:

```json
"outcome": {"result": "reworked", "at": "2026-01-09T12:00:00Z",
  "evidence": ["commit 3c4d5e6f7a8b", "rework-of 1021-fix-y"]}
```

It changes a job only when its result or evidence differs from what is stored,
never touches the job's `updated`, and skips the write with
`outcomes unchanged; nothing written` when nothing differs. An `unknown` job is
never recorded. To clear a value, set `{"outcome": null}` with `factory board`.
Bad arguments exit 2 with `usage: factory outcomes [record] [<project-slug>]`.
The only git write is the `origin/<base>` remote-tracking ref, and a failed fetch
exits 5.

Pickup runs `outcomes record <slug>` on its first run of each local date that
`<home>/outcomes-record.json` does not record, for each project whose `paths.md`
checkout folder exists, and prints one line such as
`outcomes record alpha: recorded 1 outcomes on the board`. When a job comes back
unknown, it also prints the first one on stderr, such as
`outcomes record alpha: 1017-add-x is unknown: no merge commit from GitHub`.

The Retros page's Cost per merged PR section shows recorded outcomes as a revert
count beside tokens per merged PR.

## Reviewer benchmark

```text
<installed-skill>/runtime/factory bench score <cases-file> <arm-folder>...
<installed-skill>/runtime/factory bench cases <project-slug>
```

`bench score` compares reviewer prompts or models, called arms, on past pull
requests with known defects. It reads a hand-labeled cases file and one folder of
saved review files per arm, and prints severity-weighted recall, tokens and
seconds per arm as JSON. It is offline: it reads only the paths you pass, never
the home, board, R2 or network, and writes no file. It never gates a job.

Cases hold instance data, since they name real pull requests and defects. Keep
them in the factory home, such as `<home>/bench/reviewer-cases.json`, never in
the repository.

```json
{"cases": [{"id": "1018-add-y", "pr": "https://github.com/example/alpha/pull/18",
  "head": "3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d", "source": "reworked",
  "defects": [{"path": "worker/export.js", "lines": [40, 52], "severity": "high", "note": "optional"}]}]}
```

`bench cases` drafts this file. It reads the board for the project's jobs whose
recorded outcome is `reverted` or `reworked`, asks GitHub for each pull request's
head commit, and prints one case per job with an empty `defects` list. Redirect it
to `<home>/bench/reviewer-cases.json`, then add each defect by hand. A redirect
replaces the file even when the command fails, so once you have labeled cases,
draft into a new file and copy over the cases you want. `bench score`
refuses a case with no defects, so delete any case you cannot label.

`bench cases` errors:

| Input | Exit | Message |
| --- | --- | --- |
| not exactly one project slug | 2 | `usage: factory bench cases <project-slug>` |
| no `projects/<slug>.md` | 4 | `bench: no project file for <slug>` |
| GitHub lookup fails | 5 | `bench: <why>` |
| nothing drafted | 3 | `bench: no reverted or reworked jobs to draft in <slug>` |

`source` is not scored. `bench replay` uses `pr` and `head`. Severity weights are
high 3, medium 2 and low 1.

An arm folder's name is the arm name. It holds one `<case-id>/` folder per case,
with any `review-*.md` files and an optional `run.json` in the shape
`usage_totals` prints:

```json
{"seconds": 300, "models": {"<model>": {"input": 200000, "output": 20000, "cache_write": 30000, "cache_read": 0}}}
```

### Replay

```text
<installed-skill>/runtime/factory bench replay <cases-file> <arm-folder> --role <reviewer> [--model <model>]
```

`bench replay` fills an arm folder for `bench score`. `--role` is
`review-security`, `review-ux`, `review-ui` or `review-code` (or its
`factory-review-*` name). It needs `claude` and `gh` on PATH, each case's job
folder pulled into the home with its `spec.md`, and a checkout of the job's
project in `paths.md`. The project file's `repo` must match each case's `pr`.
Every case is checked, and GitHub is asked once per repo for the merge commits,
before any reviewer runs.

For each case, one at a time, it:

1. Fetches the head and merge commits from `origin` when the checkout lacks
   them, and takes the base as `git merge-base <merge>^1 <head>`.
2. Adds a detached scratch worktree at the head under a temp folder, and copies
   the job's `spec.md` and `build.md` into a scratch job folder with an empty
   `round-1/`.
3. Runs the `factory-<role>` agent through `claude -p` in the scratch worktree.
   The agent file must be at `factory-<role>.md` in `claude_agents_dir` from
   `config.md`, or in `~/.claude/agents`, with a `description`; without it bench
   exits 4 before any case runs. `--setting-sources ""` loads no settings files,
   so their hooks and allow rules cannot widen the grant, and `--agents` passes
   the agent file inline, with its `tools:` line as a list and its `model`.
   `--strict-mcp-config` with no `--mcp-config` starts no MCP servers, so a
   `.mcp.json` in the reviewed worktree cannot run.
   `--permission-mode dontAsk` and `--allowedTools` allow
   only Read, Grep, Glob, `git diff`, `git log`, `git show` and `git blame` in
   Bash, and `Edit(//<scratch job>/round-1/<reviewer>.md)`, which lets Write
   create that one file. A bare `Write` let the reviewer write outside the
   worktree, so every other write is denied. On Windows the rule takes the
   `//c/...` form. `--disallowedTools "Bash(git *--out*)"` stops
   `--output`. `--add-dir` names the scratch job folder, and `--model` is passed
   when given. Its output goes to `<arm>/<case-id>/replay.log`, and it stops
   after an hour.
4. Copies the review to `<arm>/<case-id>/<reviewer>.md` when its first line
   starts `VERDICT: `, and writes `run.json` with role, model, head, base, exit,
   wall seconds and the session's token totals. `run.json` and `replay.log` stay
   even when the case fails.
5. Removes the scratch worktree without `--force`. When that fails it names the
   folder on stderr for you to remove.

Before each case it runs, it prints `<case-id>: running <reviewer> ...`. It
then prints one line per case and a total, and exits 1 when any case failed:

```text
1018-add-y: running review-code ...
1018-add-y: wrote review-code.md (VERDICT: CHANGES), 300 s, 250000 tokens
1019-add-z: skipped, review-code.md already exists
replayed 1, skipped 1, failed 0 of 2 cases into opus-medium
```

A failed case prints `<case-id>: failed: <reason>`. A rerun skips cases that
already have the review, so it resumes after a failure.

### By hand

Without `claude`, fill a case folder by hand:

1. In the project checkout, run `git worktree add --detach <scratch> <head>`.
2. Run the arm's reviewer there with its prompt and model.
3. Save its review as `<arm>/<case-id>/review-code.md`, and its wall seconds and
   `factory usage` totals as `<arm>/<case-id>/run.json`.
4. Run `git worktree remove <scratch>`.

Matching rule, for the defect `worker/export.js:40-52`:

| Review file | Cite | Result |
| --- | --- | --- |
| `VERDICT: CHANGES` | `worker/export.js:44` | caught |
| `VERDICT: CHANGES` | `export.js:50` (bare name) | caught |
| `VERDICT: CHANGES` | `worker/export.js:60` | missed |
| `VERDICT: PASS` | `worker/export.js:44` | missed |

Only review files whose first line is `VERDICT: CHANGES` count. A cite hits when
its path equals the defect path, or has no `/` and equals the defect's file name,
and a cited line or span overlaps the defect's lines. A missing case folder misses
every defect and lists the case under `missing`, so arms keep the same
denominator. A missing or invalid `run.json` lists the case under `no_run` and
adds no tokens or seconds. `tokens` counts input, output and cache_write;
`seconds` sums and rounds to a whole number; `weighted_recall` rounds to 2 places.

For two cases with three defects of total weight 6, and arms `opus-medium` and
`sonnet-low`, it prints (arms in argument order, second arm cut):

```json
{"cases": 2, "defects": 3, "weights": {"high": 3, "medium": 2, "low": 1}, "arms": [
 {"arm": "opus-medium", "weighted_recall": 0.83, "caught": 2,
  "severity": {"high": {"caught": 1, "of": 1}, "medium": {"caught": 1, "of": 1}, "low": {"caught": 0, "of": 1}},
  "missed": ["1018-add-y docs/device.md:12-12"], "tokens": 413000, "seconds": 540, "runs": 2,
  "missing": [], "no_run": []}, ...]}
```

The command checks the cases file and every arm folder before reading any review,
so a bad input prints nothing on stdout. Errors print on stderr:

| Input | Exit | Message |
| --- | --- | --- |
| wrong arguments | 2 | `usage: factory bench score <cases-file> <arm-folder>... \| bench replay <cases-file> <arm-folder> --role <reviewer> [--model <model>] \| bench cases <project-slug>` |
| no cases file | 4 | `bench: no cases file at <path>` |
| not `{"cases": [non-empty list]}` | 2 | `bench: <path> is not a cases file: needs {"cases": [...]}` |
| bad case field | 2 | `bench: <path>: case <n>: <reason>` |
| no arm folder | 4 | `bench: no arm folder at <path>` |
| arm name not `[\w.-]+` or repeated | 2 | `bench: arm name <name> must be unique letters, digits, ., _ or -` |

Case reasons, with `<n>` and `<m>` counting from 1: `id must look like 1018-add-y`,
`duplicate id <id>`, `pr must be a GitHub pull request URL`,
`head must be a 40-character commit`, `source must be reverted or reworked`,
`defects must be a non-empty list`,
`defect <m>: path must be a relative repository path` (no leading `/`, no `\`,
no `..` segment), `defect <m>: lines must be [start, end] with 1 <= start <= end`
and `defect <m>: severity must be high, medium or low`.

## Exit recovery

| Exit | Action |
| --- | --- |
| 1 | Inspect Git failure or remaining stop PIDs. Stop only this job's owned processes; do not kill unrelated services. |
| 2 | Fix usage, absolute location, config, connection descriptor or role delimiters. Preserve state; no fallback to a new home. |
| 3 | Nothing runnable in backlog/ideas/stuck. Stop without retrying or claiming another device's work. |
| 4 | Object/project/branch missing. Confirm the ID/checkout and use init in the intended repo when registration is needed. |
| 5 | Check connectivity, HTTPS endpoint, Access policy and token renewal; origin failures also stop. Do not expose credentials while diagnosing. |
| 6 | Stop on another owner, drift, conflict or unsafe link/junction/unlistable path. Never retry/take over automatically. |
| 8 | `audit` and `audit push`: a flag pattern hit its regex backtrack limit, so the transcript could not be fully scanned (`audit push` uploads a skip marker instead of its rows, or uploads nothing after the error when it cannot read the rows already pushed); pickup retries once the transcript changes, or on its next run when the read failed. `checks`: an earned-autonomy hold, so a person merges. |
| 10 | `start`, `worktree`, `pre-review`: less than 5 GiB is free on the disk that holds the factory home. Free space with one of the printed `factory cleanup` commands, then run the command again. |
| 11 | `wait`: this session's `watch` or `round-wait` already covers its files. Do not wait again. With no other work ready, end the turn. That watch wakes the session when it ends. |

`factory stop <worktree>` exits 6 when it refuses to check processes: the path is
empty, cannot be resolved, is a link or sits under one, or, where there is no
`/proc`, lsof is missing. It prints why and signals nothing. `cleanup` then
keeps that worktree and its branch, lists `<worktree>: processes were not checked; fix the cause factory stop printed (remove the link or install lsof), or stop them and run git worktree remove yourself` under `left`, and exits 1.

`cleanup` also removes the job's temp folder, `factory-<slug>-<job-id>` under the system
temp root, for a merged, closed or done job. It keeps the folder while the worktree
remains, and leaves a link in place. It lists either one under `left` and exits 1.

`pull`, `push`, `sync` and `hold` delete a `.remote` byte-identical to its local
file. For any other `.remote`, compare retained local and remote copies, explicitly merge/select,
then delete only the reconciled conflict copy and push. Never upload `.remote`,
invent a missing baseline, silently change permissions, follow unsafe links or
force a claim/branch. Keep existing original state and backups while diagnosing.

## Host registration

Before pairing, the operator issues one Access service token per host and adds it
to the Service Auth policy. Never share one token between hosts. The Worker binds
each token to one host through `POST /api/hosts/<id>/pair` and accepts that
host's status only from its bound token. A person creates, confirms and retires
hosts through `/api/hosts`. Once any host is registered, pickup reaches only
active hosts, so register and confirm every host in one sitting. Pair each host
from its own terminal:

1. In Settings, Hosts, add the host under this device's current name: the
   `device:` value in `config.md`, else the hostname. Board claims use that
   name, so a different id is refused.
2. Within 15 minutes, run this on the host with the code Settings showed:

   ```text
   <installed-skill>/runtime/factory host pair <id> <code>
   ```

   It sets `device: <id>` in `config.md` and sends the host's first status.
3. Confirm the host in Settings, Hosts.

A wrong attempt uses the code up, so shell history holds only a spent code. Ask
for a new code after any refusal. Retiring a host does not turn the filter off. To
return to pass-through, delete every `hosts/` object from the bucket. See
[architecture](architecture.md) for the routes.

Add, confirm and retire hosts in Settings, Hosts. The pickup controls list active
hosts as checkboxes.

## Explicit native agents and platform verification

```text
<installed-skill>/runtime/factory init --agents both
```

Other selections are `none`, `claude` and `opencode`. See
[integrations](integrations.md) for native activation, opaque headers and optional
schedules. Installation, initialization and adoption never weaken security policies.

The `CI` workflow runs parallel Ubuntu 22.04 jobs on pull requests. Its `rust-test` job runs the
binary's unit tests, `rust-check` type-checks the `aarch64-apple-darwin` and `x86_64-pc-windows-gnu`
targets, and `parity` compares the built binary with the golden files.
Do not skip a case when running on its owning platform.

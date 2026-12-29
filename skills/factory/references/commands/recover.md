# `/factory recover <job-id> --session <tag>`

Picks up a job that a dead session left mid-loop. Unlike `resume`, which continues a
handed-off job and refuses stale claims, `recover` runs under the claim `stuck` took. The resume schedule runs it after
`factory stuck`, and `factory pickup` runs it after a stalled-session takeover and for a job Tracer scope approval moved to `build`, and for a job moved to, or rerun on, this host from the dashboard, has claimed the job under `<tag>`, so pass `--session <tag>` to
`hold` and every `board` call, and the claim stays this session's. Run step zero for
an existing job, but run `worktree` only where the table says. If `hold` exits 6,
stop. If `worktree` exits 6 with a line starting `unsafe checkout:` or saying
`checked out, but the board says`, patch
`{"stage": "needs-human", "note": "<that line>"}` and stop. Never fall back to cutting
from `$BASE`. If `worktree` exits 10, follow
[Low disk space](../execution.md#low-disk-space) and stop. If the job isn't at spec,
build, review, or approve, at `pr-open` with
`automerge` true, or at `needs-human` with a current answer, report its stage and stop.
If `<home>/backups/<slug>/<id>/` holds a patch saved from a parked session's workspace, read the newest one before continuing.

| Stage | Action |
| --- | --- |
| spec | Run `worktree`. On exit 4 (no branch here or on origin), run `git -C "$REPO_PATH" worktree add "$WT" -b <branch> "$BASE"`, where `<branch>` is the row's `branch` (`factory/<id>` when it has none). If `spec.md` exists, go to loop step 3. Otherwise spawn the spec writer with the job's `idea` field, else its `title`, as in loop step 2. If the job has neither, move it to `needs-human` with that reason and stop. When `batch <project>/<id>` prints any `riders`, append them to the feature text as `/factory idea` step 6 describes. |
| build, note `spec approved in Tracer` | Run `worktree`, with the spec row's exit 4 fallback. If `spec.md` is missing or `build.md` exists (one whose last run's first line is still the `SCAFFOLD_ROUTING` placeholder counts as no `build.md`), move the job to `needs-human` with that reason and stop. Patch `{"note": "building after Tracer approval"}`, then spawn the builder as loop step 3 describes without its gate check, and continue the loop. |
| build, note `spec approved on the dashboard` | Run `worktree`, with the spec row's exit 4 fallback. If `spec.md` is missing or `build.md` exists (one whose last run's first line is still the `SCAFFOLD_ROUTING` placeholder counts as no `build.md`), move the job to `needs-human` with that reason and stop. Patch `{"note": "building after dashboard approval"}`, then spawn the builder as loop step 3 describes without its gate check, and continue the loop. |
| build | Run `worktree`, then rework's dead-session path. Run `"$RUNTIME" stop "$WT"` and write `rework-N.md`. It says this is a recovery after the session stopped (scheduled resume, attempt `resumes.count`) and lists the subjects from `git -C "$WT" log --oneline $BASE..HEAD` and the paths from `git -C "$WT" status --porcelain`. Run `push "$SLUG/<id>"`, set stage `build`, reset the round cap, dispatch `builder-<id>` per Rules on the rework file, and run `build-landed "$SLUG/<id>"` when it finishes. Continue from loop step 4 with the next round. |
| review | Run `worktree`. If `git -C "$WT" status --porcelain` is empty and `HEAD` equals the origin head of the row's `branch` (`factory/<id>` when it has none), spawn only the reviewers whose file is missing from the current round folder, then continue at loop step 5. Otherwise take the build path. |
| approve | Run `worktree`. Verify the passing round, then dispatch a fresh approver against the current HEAD and round. An existing decision.md is context only; never ship on it. Approver and retry budgets carry over unchanged. |
| pr-open, `automerge` true | No worktree. Run `gh pr view <n> -R "$REPO" --json state,baseRefName`. `MERGED` moves the job to `merged`, then run loop step 7. `CLOSED` moves it to `closed` with a note. `OPEN`: first check that the first line of `decision.md` is `APPROVE` and `baseRefName` is `$BASE`. If either fails, move the job to `needs-human` with a note naming which, and stop. Otherwise merge as Rules describes, re-running `factory pipeline "$SLUG"` right before `pr-merge`: a non-zero exit goes to `needs-human`, and `merge` `human` holds the PR for a person with `automerge` false and the hold `needs` instead of merging, and a failing check or conflict runs `worktree` before the rework, and a second exit 3 in a row from `checks` or `pr-merge` goes to `needs-human` as Rules describes. |
| needs-human, `answers.md` answers the current `needs.md` | Read `needs.md` and `answers.md` (its sha line matches the first 12 hex of `sha256sum needs.md`), then run its When you are done step under this claim with the picks and Other text as the note. A close pick writes `decision.md` with first line `CLOSED: <reason>` and moves the job to `closed`. An answer that leaves nothing to do writes a new `needs.md` ask and stops. `answers.md` cannot waive a gate, review or security floor. |

Then continue the loop to the end and finish with the usual summary.

**Resume schedule.** An explicitly enabled schedule follows `schedules/resume.md`.
It runs `factory stuck --limit 2` and dispatches one configured `/factory recover` session per
job it prints. A session stalled on a usage limit whose reset is more than `takeover_minutes` away is taken over by `pickup` when `<home>/stalls.json` is set; see references/pickup.md.
`stuck` claims only jobs whose project has a checkout in this host's
`paths.md`. It picks a job at spec, build, review, or approve whose claim (or, with
no claim, `updated`) is older than `claim_stale_minutes`. It also picks an
`automerge` PR at `pr-open`, not escalated, that is that old or whose agent is gone.
It skips any job whose `needs` is set, since that job waits on the user.

A job at spec, build, review, or approve whose claim is this device's or missing, and
whose Paseo agent on this host is closed or gone, gets a stop check first. Its stop
state is the board's `stage`, `round`, `rounds`, `pr`, `needs` and `note`, the worktree
`HEAD`, the origin head of the row's `branch` (`factory/<id>` when it has none), read without a fetch, and the
job's R2 files with their ETags. `stuck` acts once per state: a state whose 12-hex key
matches the job's entry in `<home>/stop-checks.json` gets no fast resume and waits for
the stale path above.
A resume verdict is kept only for a job stuck claims, so a job cut by --limit is
checked again next run. A new state gets a verdict, recorded in that file and printed
on stderr as
`stop check <id>: resume, <why>` or `stop check <id>: explained, <why>`:

- No `needs`: resume, `stopped at <stage> with no live session`, plus `, HEAD not on origin`
  when the worktree `HEAD` is not the origin head of the row's `branch` (`factory/<id>` when it has none).
- `needs` names `#<id>/needs` and `answers.md` answers the current `needs.md` hash:
  resume, `ask answered in answers.md, needs still set`. The resume clears `needs`.
- Any other `needs`: explained, `waits on its ask`.

An entry stays until the job leaves the board or reaches `merged` or `closed`.
It also drops any stub whose claim is older than `claim_stale_minutes`.
An idle Paseo agent counts as alive, so `claim_stale_minutes` decides how long an
idle Paseo session, or a plain native session, keeps its job.
Pickup's idle watch nudges an idle agent on this host after 20 quiet minutes and again
40 minutes later. It moves the job to needs-human 80 minutes after the second nudge; see
references/pickup.md.
Schedule setup and refresh are explicit, using the user's chosen route, never a paid fallback.

`stuck` records each resume in the job's `resumes`. When a job comes back a fourth
time with the same stage, round, rounds, PR, and worktree `HEAD`, `stuck` moves it
to `needs-human` instead, with a note starting `resume: no progress after 3 resumes`.

Migration: nothing changes until a human creates a schedule. Jobs at `pr-open` from
before `automerge` lack the flag, so `stuck` never resumes them.

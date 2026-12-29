# Execution and handoff

## Dispatch roles

Use the same nine role contracts in `agents/factory-*.md` on every runtime.
Claude's source `tools` apply only to Claude Code. Source roles have no model pin. The Markdown
body defines the work and output file for other agents.

| Runtime | Dispatch |
| --- | --- |
| Claude Code | Explicitly install with `init --agents claude`, confirm all nine roles through the native agent interface, then use native agent/message tools. No activation CLI is assumed. |
| OpenCode V2 | Explicitly install with `init --agents opencode`. Use the native subagent tool with the role name, background execution, and configured model. A rerun keeps each existing role's frontmatter verbatim and refreshes only its prompt body. Init validates only the `---` header delimiters, never the frontmatter content. Before using these native roles, run `opencode api get /api/agent` and manually confirm all nine `factory-*` role IDs are registered; a missing or invalid installed role stops native-role dispatch until its frontmatter is fixed manually with the native diagnostics. |
| Other agents | Launch a general worker and have it read the canonical role file's body, the project file, and job files. Pass absolute paths and the base branch. |
| Paseo (optional) | Discover configured profiles/providers with native tools and create a worker in the existing job worktree, not a second branch. Resolve that host's checkout and paths first. See integrations.md. |

Before each role dispatch, run `"$RUNTIME" agent record "$SLUG/<id>" <role> <harness> <via> <model> [<effort>]`.
For via `paseo`, run it right after the Paseo worker is created, with `--paseo-agent <agent-id>` naming that worker on this host's Paseo server. The row then links to the worker. Without the flag it links to this session.
After hold, record the orchestrator once when no orchestrator row carries this session.
`<harness>` is the route provider or the runtime name. Leave out `<effort>` when the
dispatch set none. `<via>` names the launch path:

| via | Launch path |
| --- | --- |
| `native` | the harness's own subagent tool (`subagent`, `agent` and `local` are accepted as `native`) |
| `paseo` | a Paseo agent |
| `launcher` | a pickup launcher other than Paseo |
| `general` | the general-worker fallback |
| `direct` | a session a person started |

The orchestrator alone holds the factory claim and writes the board. Role workers
write only their assigned files and the builder's branch. Never give them the
orchestrator's factory session tag. Choose each builder per
[Builder selection](#builder-selection) before every dispatch. Resume a reachable
builder through the native prompt tool only when the actual model need not change. A model change
stops the old worker, then launches a fresh builder against the same files.

### Routing sources

- Start with the project file's Orchestrator section, subject to any configured
  restriction. Then resolve each role through the runtime's active routing configuration
  or Paseo profile and its native agent definitions. The factory keeps no model
  table of its own and copies no provider IDs or prices.
- Use only user-configured routes available in the active runtime. The factory
  selects no paid fallback and requires no external skill, model sheet or checkout.
  Discover actual IDs through native tools and honor native pins and permissions.
- A runtime-specific restriction beats a stale shared route and a skill default.
  Read the sources at dispatch time and discover available IDs with the runtime's
  own tools. Report an absent, conflicting, or unavailable mapping. Never guess an
  ID, edit configuration, or silently pick a paid fallback.
- Prefer native delegation to the `factory-*` roles after the activation check.
  Respect installed OpenCode model pins: do not rewrite them or pretend a prompt
  changes a role's model. If a pin blocks the selection SKILL.md requires, report
  the conflict and stop at `needs-human`. Do not route around it with a general
  worker. Do not shell out to a headless runtime as a routine dispatch path.
- Reviewers always get fresh context, never the builder's session. Prefer a
  configured model family different from the builder's. An inherited model is a
  configured route only when the user's policy permits it, not evidence of
  independent review. Select another configured family or report the limitation.
- `review-plan` prints a `routes` entry per reviewer from the host's optional
  `review-low` and `review-medium` lines in `routes.md`. That entry beats the
  family preference above. The builder and the approver never take a review route.

The general-worker fallback applies only when a runtime cannot register named
roles, or during an explicit bootstrap before native role installation. Then pass
the canonical role file to an available general worker instead of skipping that
role. Never use it to bypass a missing or invalid installed role, a permission
denial, a model pin, or configured role restrictions. Four reviewer files and
their first line verdicts remain mandatory. A failed worker gets one retry, then
needs-human. Do not run a failing provider repeatedly or silently switch to a paid
fallback.

The old orchestrator owns new-role dispatch until a whole-job handoff releases its
claim. A delegated builder or reviewer is not a whole-job handoff.

### Builder selection

| Situation | Dispatch |
| --- | --- |
| Bounded task, clear files and checks, known fix | Start on the user's configured available implementation workhorse. |
| Unclear design, unknown root cause, tricky concurrency, or work beyond the plan | Pick an allowed stronger design, debugging, or implementation tier from the active sheet. Complexity does not waive opt-in, named-only, high-stakes, or demonstrated-failure requirements. |
| Current builder blocks, or its verification fails twice | End that run. Assess the next allowed rung with the concrete failure evidence. Add no retries beyond the existing failure and review budgets. |
| Builder writes `BLOCKED-ENV: tool:` or `service:` | No same-host retry. Hand off to another online pickup host, then `needs-human` when none is online or the block already moved, as [feature](commands/feature.md) step 3 says. |
| Builder writes any other `BLOCKED-ENV:` | Same tier, one fresh builder, then `needs-human`, as [feature](commands/feature.md) step 3 says. |
| Historical or quoted block, or two CHANGES rounds | Neither permanently selects the highest tier. Reassess the remaining work from the latest evidence. The review cap still stops the cycle first. |
| An allowed stronger worker still blocks, or no permitted route can proceed | Move the job to `needs-human` with the reason. Do not loop through providers or relax restrictions. |

A block is a line starting `BLOCKED:` written by a builder in its own run
section of `build.md`, not a quote or example. A blocked run gets no review
round. Only an explicitly assigned stronger builder may resolve an in-scope
design gap, and it records the decision. It never overrides scope, permissions,
or human gates.

## Handoff

Hand off only at a quiescent checkpoint in spec, build, review, or approve.

1. Stop or wait for every worker and dev server. Confirm no old agent can still
   write to the branch or job files. If the outgoing session is unreachable,
   inspect its Paseo status and pending workers. A rate-limit message alone does
   not prove it stopped. A live claim still needs explicit user-authorized takeover.
2. Commit the current code on the row's `branch` (`factory/<id>` when it has none), and
   push it without force. If `branch` is the project base, the job's `base`, `main` or
   `master`, do not push. Correct it with a board patch first. Even a spec-stage handoff
   needs the branch on origin. If the work is incomplete, record that fact in the
   checkpoint and commit it without claiming verification passed.
3. Write or update `<job folder>/handoff.md`. Include the source runtime/model and
   Paseo link when known, reason for transfer, current stage/round and branch SHA,
   completed work, checks and actual results, unfinished files/findings, next exact
   action, review-cycle counters, and any human hold or merge restrictions. Append
   a dated section for each transfer so earlier handoffs remain visible. No code,
   credentials, or machine-local secrets belong in this file.
4. Run `"$RUNTIME" handoff "$SLUG/<id>" --session <outgoing-tag>`.
   It verifies current ownership, an active stage, a nonempty checkpoint, real
   job paths (no symlinks or junctions), a clean worktree, and a matching
   published branch. It uploads job files before atomically releasing the claim.
   Failure keeps the claim; inspect the error rather than taking or forcing
   anything. The command does not stop workers for you.
5. Only after success, send the receiver `/factory resume <id>` and the
   dashboard link. In Paseo, create or prompt the desired runtime/model on the
   destination host with the discovered profile settings. Do not send the old
   factory session tag; the receiver must obtain its own. The outgoing agent must
   now stop work on this job. If dispatch fails, leave the published handoff ready.

If Claude is rate-limited and cannot checkpoint, a human can authorize a new agent
to take over with `hold <project>/<id> take` after old workers are confirmed stopped.
Read the old session and inspect uncommitted work before recovery. Preserve edits;
never reset the branch. Normal resume does not use `take`.

## Session rotation

A long orchestrator session carries every earlier job in its context. The board already holds each job's state, so a multi-job session hands off after each batch and a fresh session picks up from the board.

- A batch is every job this session has held since it started or since the person's last message. Rotation applies only once a batch holds two or more jobs, such as a `/factory next` loop or a sweep of open jobs. A single-job run ends at its own real stop.
- The batch boundary is the [build](commands/build.md) queue check that follows a merge. From then on the session claims nothing new: no `next`, `claim`, `start`, `ideas` or `stuck`.
- Drive each job it still holds only to its next quiescent checkpoint. Wait for its running agents and background commands and record their results, then dispatch no new agent. Shipping and merge steps run no agent, so they still finish.
- Hand off each job still at spec, build, review or approve with [Handoff](#handoff) steps 1 to 4, with the reason `session rotation after a batch`. Skip step 5's dispatch. The next session runs `/factory resume <id>`, or `stuck` recovers the job after `claim_stale_minutes`.
- End the run with one message. Its first line is `rotated: <n> merged, <m> handed off. Start a fresh session with /factory next, or /factory resume <id> for each job below.` When `<m>` is 0, end that line at `/factory next.` Then a `| Job | Stage | Next |` table with one row per job in the batch. Its Next cell is `/factory resume <id>` for a handed-off job, `waits for merge` for a job at `pr-open` waiting on a person, and `none` for a merged job. This step says stop.
- A person's message in the same session starts a new batch.

## Scratchpad

Notes outside a stage go in the job's `scratchpad.md`, never another `.md` file. See
[Scratchpad](../SKILL.md#scratchpad) for who writes it and how.

## Resume

Run `job <id>` first and check the stage before claiming. If it is a human or PR
gate (`needs-human`, `pr-open`, `merged`, `closed`), report the hold and stop; do
not claim or approve it. Only for an in-flight stage (`spec`, `build`, `review`,
`approve`) run `where <project>`, `hold <project>/<id> released --session <new-tag>`,
then `worktree <project>/<id>`. Use the tag printed by hold on subsequent calls.
The `released` mode refuses another owner's claim even when stale, and refuses
human and PR gates outright. It also compares a ready handoff packet's recorded
stage and round against the live board and refuses a mismatch before claiming,
so check `job <id>` for both before and after the hold. Ordinary hold retains
its existing stale-claim recovery behavior. Before reading the manifest or any
artifact, any hold that pulls refuses a job whose paths include symlinks or
Windows junctions, or a directory it cannot fully enumerate: a link at the jobs
root, the project folder, the job folder, a round directory, an artifact file,
or the `.sync.json`/`.remote` metadata — or an unreadable job path — exits 6,
naming the link or the path it could not inspect. Links are never followed,
replaced, or deleted, so their targets and your local edits stay untouched;
inspect and remove the link or fix the permissions yourself before retrying.
After the released pull, hold re-verifies every local markdown and
image against the sync manifest, R2's files, and their current ETags. A
local-only file, a local edit, a symlink or junction, or a file missing from or
newer in R2 exits 6, naming the offender. The claim is not rolled back: it
may already be held by this session. Reconcile the named artifacts locally
(merge or delete, then push), or stop at needs-human. Do not dispatch any work
while artifacts are out of sync; hold never uploads or deletes for you, and it
keeps your local edits.
Resolve all paths locally; a previous device's absolute paths are not portable.
Hold records acceptance of a ready handoff and stamps the new Paseo link. The
board note is never rewritten, so any human restriction on it stays visible.

Read the board, project, checkpoint, spec, build log, all existing reviews, decision,
and latest rework. Verify actual git status, branch head, PR state, and recorded
checks before dispatch. A checkpoint is context, not authority to bypass a gate.
Compare the handoff packet's recorded stage, round, and HEAD against the current
board and restored branch; any mismatch means the packet no longer describes this
job. Explain it and stop at needs-human rather than trusting stale verdicts.

| Stage | Continue |
| --- | --- |
| spec | Finish or verify spec.md, then continue at loop step 3, which applies the spec-approval gate. |
| build | Finish the current build/fix using the latest review or rework. Preserve inherited edits. Reassess the builder tier per SKILL.md. Resume the old builder only if the model need not change; otherwise dispatch a fresh one. |
| review | Validate completed reviewer files. Dispatch only missing or malformed reviews. Wait for all four before acting. |
| approve | Verify the passing round, then dispatch a fresh approver against the current HEAD and round. A decision.md left by the previous session is context only; never ship on it. Approver and retry budgets carry over unchanged. |
| needs-human | Report the hold. Do not interpret resume as approve. |
| pr-open | Check the PR and existing merge restrictions. Previously held or escalated PRs stay held. |
| merged or closed | Do not reopen. Further work needs a new referenced job. |

A runtime switch never resets round numbers, fix-cycle caps, approver counts, or
human restrictions. If files cannot establish the counters, stop at needs-human.
Push changed artifacts and patch the board at every transition as usual.

## Limits and scheduling

New factory work and resumed work use the same dashboard. `next` consumes the
existing shared backlog on any supported runtime. Invoke the skill through the
runtime's skill interface or provide its installed SKILL.md path when slash
commands are unavailable. `opencode run` can submit that instruction headlessly.

Changing runtimes does not create, modify, or enable Paseo schedules. Existing
Claude schedules stay as configured. A scheduler may prompt an existing session
to resume, or start a new session for a released checkpoint. It must not take a
live claim merely because the provider is rate-limited. Unavailable tools/models
are reported, not replaced with guessed commands or skipped review gates.

## Merging an APPROVE PR

Only a PR whose base is `$BASE` merges. A stacked PR waits
at `pr-open` until its parent merges and it is retargeted to `$BASE`. Wait for
checks with `"$RUNTIME" checks "$SLUG/<id>" --timeout 540`. Exit 0: they
passed, or the PR reported no checks and the project file sets `ci: none`. It records that head as `checked_head`, and
`pr-merge` merges only that head. On a PR behind `$BASE`, it runs
`gh pr update-branch` and rechecks the new head. Exit 3: still pending; run it
again once. A second exit 3 in a row from `checks` or `pr-merge` moves the job to
`needs-human` with the note `merge stalled: exit 3 twice` and `needs` `merge or
close PR #<n>: checks or mergeability stayed pending`. Nothing merges. Exit 1
names failing checks. Exit 4: no open PR. Exit 5: no usable gh
reply. Exit 6: `gh pr update-branch` failed, or the PR conflicts with `$BASE`
and GitHub ran no checks; treat it as a merge conflict.
Exit 7 means the approver escalated the job: the board marks
it escalated, or its decision.md says ESCALATE, or the newest
archived decision does while no new one is written. Nothing merges. Patch
{"automerge": false, "escalated": true, "needs": "review and merge PR #<n>: the
approver escalated it", "note": "escalated: checks held the merge"} and stop.
Exit 8: earned autonomy holds the class after a revert; checks already set
automerge false and needs. Stop.
Exit 9: no checks ran and the project file does not set `ci: none`. Move the job
to `needs-human` with note `no checks: CI did not run on PR #<n>` and `needs`
`start CI on PR #<n>, or set ci: none in the project file`. Nothing merges.
Never poll `gh pr checks` in a loop or with `--watch`.
Immediately before every `pr-merge`, run `factory pipeline "$SLUG"` again
and use that fresh `$PIPELINE`. A non-zero exit moves the job to `needs-human` as
SKILL.md's Pipeline configuration rule describes, and nothing merges. When `$PIPELINE.merge` is
`human`, patch `automerge` false and `needs` as SKILL.md's Shipping rule says, and do not merge.
Otherwise retarget any PR stacked on this one to `$BASE`, and run
`"$RUNTIME" pr-merge "$SLUG/<id>"` as its own command, never a bare `gh pr merge`.
With a session tag, `pr-merge` claims the job before it merges, so pickup leaves
the close-out to you. Move the job to `merged` under the same tag.
`merged`: move the job to `merged`, then run `cleanup`. A detail ending local
branch left for cleanup or already merged still means merged. `enqueued`: leave it at
`pr-open` with note `queued: <detail>`. Exit 6: the conflict goes back to the
builder as a rework. Exit 3: run `checks` again, then `pr-merge`, under the same
cap. Exit 1: move the job to `needs-human` with `detail` as the note. Exits 4, 5,
7 and 8 act as they do for `checks`, except an exit 4 that names the board base: the PR
targets another branch than the one reviewers diffed against. Nothing merged. Every
reviewer must read the whole diff in a new round N+1, which counts in the current cycle.
At the round cap, leave `base` set, patch `automerge` false, and move the job to
`needs-human` instead, with the note `board base mismatch: PR #<n> targets <branch>, reviewed against <base>`,
its values taken from the stderr line, and `needs` `a rework clears base and
starts a full review: run /factory rework <id> read the whole diff`.
Below the cap, create `round-<N+1>/`, then in one patch set `base` null, `automerge`
false, `stage` `review`, `round` N+1 and `note` `base cleared: reviewing again`, and
append the all-`pending` entry to `rounds`.
Then run `pre-review` again as loop step 4 says, since its diff budget used the old base.
Run the rest of loop step 4 for that round in full. `review-plan` reads the whole diff
against the new base, and `carry` refuses each verdict planned against the old one.
Continue from loop step 5, with a fresh approver. Merge only after a new APPROVE.
A failing check or a merge conflict goes back
to the builder as a rework with the log. A second failure moves the job to
`needs-human`.

## Waiting without a job

Wait on a PR, a commit or a Paseo agent that no job owns with `"$RUNTIME" wait --pr <url>`,
`wait --commit <url>` or `wait --agent <agent-id>`, with the Bash tool's
`run_in_background` and its timeout at 7200000 ms. Add `--check <name>` for one check,
such as a Buildkite status. Never loop over `gh pr checks`, a commit's statuses or
`paseo ls`. The last line is `status: <event> <target>`. Exit 1 means a check or the
agent failed, 3 a timeout, 4 a missing check or agent, and 5 no usable reply.
The `tail -n 3` rule in `SKILL.md` does not apply to `wait --pr` and `wait --commit`. Read
their whole output, which has one line per check that did not pass.

`wait --agent` and `watch --agent` take a full id or the short one `paseo ls` shows. An id
that fits several agents on this host exits 2 and lists them. Pass one full id then.

For an agent on another connected Paseo host, add `--server <server-id>` to `wait --agent` or
`watch --agent`. `paseo host ls` lists the ids under SERVER. Without it, both look only at
this host, so `agent=missing` does not mean the agent stopped. Before you redispatch, check
which host it runs on. Exit 5 with a host message means this host's Paseo cannot reach that
host. A watch that never gets a reply ends with `agent=unknown`, which does not mean the agent
stopped.

On a timeout, `wait --agent`, `watch` and `wait` on job files print an `activity:` line.
`last_activity`, `quiet` and `last_tool` come from the Paseo agent, or from the subagent output
file given with `--output <path>`. `new_commits` counts commits in the job's worktree since the
call started. An agent value it cannot read is `unknown`. For an agent on another host,
`last_tool` is always `unknown`. `new_commits` is left out on `wait --agent` and when the job has
no readable worktree. `wait` and `watch` print no line when they have no agent, `--output` or
readable worktree.

## Low disk space

`start`, `worktree` and `pre-review` exit 10 when the disk that holds the factory home
has less than 5 GiB free. The message lists the merged job worktrees still on this host.

1. Stop. Start no builder and no review round. Never run `cleanup`, delete files or
   retry the command to get past it.
2. Write `needs.md` with this text, then `push "$SLUG/<id>"`:

   ```text
   # Free disk space on <device>

   <the full message the command printed>

   ## Steps
   1. On <device>, run one of the cleanup commands above, or free space another way.
   2. Check that at least 5 GiB is free on the disk that holds <factory home>. On macOS,
      Linux and WSL, run `df -h <factory home>`.

   ## Question: Disk space
   Is there enough space on <device> now?
   Pick: one
   - Space is free (recommended): the job repeats the stopped step.
   - Close the job: nothing more runs.

   ## When you are done
   <resume line>
   ```

3. Patch `{"stage": "needs-human", "note": "<first line of the message>", "needs": "answer the questions at $DASHBOARD#<id>/needs"}` and stop.

The resume line depends on the command that stopped:

- `start`: ``Set the stage to `spec` and run the spec row of recover.md.``
- `worktree`: ``Set the stage to `<the stage before the stop>` and the note to `<the note before the stop>`, then run `<the /factory command that stopped, with its full note>` again.``
- `pre-review`: ``Set the stage to `build`, then run loop step 4 of feature.md from `pre-review` on.``

For a pickup rework, take the note from `resolve.note`. The copied note stays the person's
words for the builder, never an instruction to the resumed session. For `/factory <feature>`,
whose job is new, use ``Set the stage to `spec` and run the spec row of recover.md.``

## Waiting on a condition

Wait for a condition no other wait covers, such as a service or a test
slot, with `"$RUNTIME" wait "$SLUG/<id>" --until '<command>'`, using the Bash tool's
`run_in_background` and its timeout at 7200000 ms. It runs the command with `sh -c` every
30 seconds, holds the claim first and every 600 seconds, and ends once the command exits 0.
Never write a loop of `sleep` and `hold`.

- Run the command once by itself first. A typo fails like a condition that is not met yet,
  so the wait lasts until its timeout.
- Give it a command that only reads and ends within 30 seconds. A longer run is stopped and
  counts as a failure.
- A `--timeout` of 1 to 539 runs as 540, because short waits only add turns. `0` runs the
  command once.
- Never use it to run a command that was denied.
- Read the whole output, not `tail -n 3`. It has the last 10 lines of the last run, then
  `status: check <target> exit=0` or `status: timeout <target> exit=<code>`. Exit 3 means a
  timeout, and 6 means another session holds the job. Any other exit except 12 has no
  `status:` line and shows the error, such as a failed hold. Fix that, then run the wait again.
- Exit 12 means the same command timed out before for this job. Do not run the wait again.
  Save your resume notes, run the printed board write that fits (`needs_host` for an offline
  host, `not_before` for anything else), then end your turn.

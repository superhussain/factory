# `/factory retro [--days N]`

Turns every host's pushed session digests for the last N days (default 7, at most 30)
and the unacknowledged high-severity red flags (`red_flags` in `aggregate.json`) and closed or denied jobs and repeated review findings (`lessons`)
into a ranked `findings.md`, up to 5 backlog lines that wait for a person, and up to 2
stage-note edits that retro admit saves as restorable pipeline versions.

1. Run `"$RUNTIME" trial settle`. Report its output. On a nonzero exit, note
   the exit code and continue.
2. Run `"$RUNTIME" retro push`. On a nonzero exit, note the exit code and
   continue.
3. Run `"$RUNTIME" retro aggregate [--days N]`. On exit 3, report the stderr
   line and stop. On any other nonzero exit, report the exit code and stop. On exit 0,
   read `run`, `aggregate`, `digest`, `transcripts`, `out`, `findings` and `stale`
   from the printed JSON, and `host` from the `aggregate` file.
4. Dispatch one `factory-retro` subagent, giving it `run`, `aggregate`, `digest`,
   `transcripts` and `host`.
5. Write its reply byte for byte to `out`.
6. Run `"$RUNTIME" retro admit <run>`. Report its output and the `findings`
   path. Then name each host in `stale` as `stale: <host>, latest digest <latest>`,
   with `latest` from that host's entry in the `aggregate` file's `hosts`. Exit 3
   means the agent found nothing, autonomy is paused, or every card was a duplicate,
   over a cap or unusable. In the last two cases `findings.md` is written,
   so still report its path. A rejected findings[N] line means admission dropped that finding;
   findings.md lists it under Rejected findings without its text. A
   `fixed findings[N]: <id> merged <time>` line means a merged job named in that finding's
   `fixed_by` merged after every session it cites started; findings.md lists it under Fixed
   findings. A `did not stick findings[N]: <id> merged <time>, <after> of <n> sessions after`
   line means that finding's fix, from `fixed_by` or from a `fixes` row with its `theme`, merged
   before at least one session it cites started. findings.md ranks did not stick findings first
   and marks them `(did not stick)`, and admit adds their cards to the backlog before the others,
   with a context line asking for a runtime command, hook or check. A `rejected suggestions[N]` line means admission dropped that card; findings.md
   lists it under Rejected cards without its text, and the clean cards still go through. A
   `rejected suggestions[N]: over the cap of 5` line means the reply held more than 5 cards, and
   admit kept the first 5. A
   `skipped suggestions[N]: finding fixed by <id>` line means every finding the card links was
   fixed, so the card is not admitted. Exit 2 after a wrote line means every card failed:
   findings.md is written and no card was admitted. Exit 3 with `every clean card's finding is
   already fixed` means every clean card was skipped. findings.md includes a Reviewer accept
   rate table built from reviewers in the aggregate: each reviewer's CHANGES findings in jobs
   done in the window, and how many the builder disputed.
   An `edited <scope> stage_notes.<stage> to version N: <summary>` line means that
   edit is saved; a `skipped edits[i]` line or `autonomy is paused; no pipeline edit`
   means it is not. findings.md lists each under Pipeline edits. Edits never change
   the exit code. Retro may edit only project scopes on the autonomy allowlist; `global`
   and other projects are person-only. Admit posts a stage-note edit to one of them to
   `POST /api/pipeline/proposals` instead: a `proposed edits[i] to a person: <scope>
   stage_notes.<stage>: <summary>` line means it waits as a Pipeline proposal row in the
   dashboard Inbox, `already proposed edits[i]: <id>` means it was already open, and
   `skipped edits[i]: proposal not saved: <status> <text>` means the Worker refused it. A
   file edit to a project off the allowlist goes the same way as
   `factory.retro-file-proposal/1`, and its line names the file:
   `proposed edits[i] to a person: <slug>/<name>: <summary>`. A
   `skipped edits[i].finding` line means the edit's `finding` number was not a reply finding.
   A person undoes an edit or an approved proposal with Restore to draft in Settings, Pipeline,
   or in Settings, Projects for a file.
   A `trial <id> opened` line means that saved stage-note edit is on trial: alternate jobs
   keep the old note until `trial settle` decides. A `skipped edits[i]: a trial is open for
   <scope> stage_notes.<stage>` line means that stage already has an open trial, and
   `skipped edits[i]: stage-note trials are paused after 2 reverts` means two trials reverted
   and a person must run `trial resume <slug> <reason>` first, or ask an agent to run it with
   their words as the reason.
   An `uploaded retro run <run>` line means the findings and the cards' outcomes are on the
   `#/retros` page. A `retro upload failed` or `retro upload skipped` line on stderr means
   they are not; it never changes the exit code.
   A `linked <n> red-flag rows` line means `POST /api/audit-flags/backlog` saved the line, and
   the Red flags card now links those rows to the Backlog decision page. A `red-flag link failed`
   line never changes the exit code.
   An `edited <file> to version N: <summary>` line means a file edit is saved through
   `PUT /api/project-retro/<file>`; a person undoes it with Restore to draft in Settings, Projects.
   A person decides each line on the dashboard Backlog decision page.

Do the retro through these commands only, and edit neither the reply nor the run folder.
Never run an autonomy command or decide a backlog line; a person decides each line. Run `trial resume <slug> <reason>` only when a person asks, with their words as the reason.

`schedules/retro.md` runs this each weekday from one host.

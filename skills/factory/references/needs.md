# needs.md format

- When the ask is a decision, or steps for him to run, write `needs.md` in the job
folder, `push` it, and set `needs` to `answer the questions at $DASHBOARD#<id>/needs`.
Submitting the form saves `answers.md` and clears needs when it names `#<id>/needs`,
at any stage, `needs-human` included. At `needs-human` it also sets the note
`answered: waiting for pickup to resume this job`, so the job leaves Needs you until
it asks again. A row held at a gate
keeps its gate: note instead, so it still waits for that gate, and pickup does not wake it.
The daemon wakes the job: the resume schedule picks up an in-flight
job, and pickup's Answers wake runs `recover` on a
`needs-human` one.
The dashboard renders it as a form, or as numbered steps when it has no questions.
Keep secrets out of it: the Worker serves it to anyone past Access. Use 1 to 4
questions, 2 to 4 options each, the recommended option first, and `Pick: one` or
`Pick: many`. Add a numbered `## Steps` section for action asks and a
`## When you are done` section with the exact /factory command this job runs once
answered; the person never runs it.
An orchestrator may submit a person's chat answers with `factory needs answer`, as
[chat decisions](chat-decisions.md) says; its answers.md says `from chat by <device>`.

```text
# <one-line ask>

<why you stopped: one to three short paragraphs>

## Steps
1. <one action per step, exact commands in backticks>

## Question: <header, 1-60 chars>
<the question, one paragraph>
Pick: one
- <label> (recommended): <what it means and its trade-off>
- <label>: <description>

## When you are done
<the exact command or action that lets you continue>
```

On pickup, `pull`, then read `answers.md` only when its line
`For needs.md sha256 <12 hex>, submitted ...` matches the first 12 hex characters of
`sha256sum needs.md`. Otherwise it answers an older ask. The picks and the Other text
together are the decision, and Other text may refine an option that was not picked.

## Wrong and right needs

| Situation | Wrong | Right |
| --- | --- | --- |
| APPROVE PR #34, CI still running | `{"needs": "coordinator: merge PR #34 once CI is green"}` | `{"stage": "pr-open", "automerge": true, "note": "CI running; merges on green"}` |
| Coordinator holds PR #33 until CI passes | `{"needs": "review CI and merge PR #33 (coordinator holds the merge)"}` | `{"note": "coordinator hold: merge PR #33 after CI"}` |
| `$PIPELINE.merge` is `human` | `{"note": "waiting for merge"}` | `{"automerge": false, "needs": "review and merge PR #33: this project's pipeline holds every PR for a person"}` |

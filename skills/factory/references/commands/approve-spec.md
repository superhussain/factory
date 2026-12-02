# `/factory approve-spec <job-id>`

A person passes the spec-approval gate. Run step zero for an existing job. The job
must be at `needs-human` with the note `gate: spec-approval`, with `spec.md` in its
folder and no `build.md`. A job with the note `gate: tracer-scope` gets the report
`Tracer is still gathering scope; approve or decline it in Tracer first`. Otherwise
report which check failed and stop. Run
`factory pipeline "$SLUG"` as Rules describes, patch
`{"stage": "build", "needs": null, "note": "spec approved"}`, then spawn the builder
as loop step 3 describes without its gate check, and continue the loop.
The factory binary records `spec_approval` with `via: "command"` on that patch.

## From chat

When the person's own chat message approves the spec, run step zero, the checks above
and `factory pipeline "$SLUG"`, then run
`factory control <job-id> approve-spec --chat-file <file>`, with the message written to
the file as [chat decisions](../chat-decisions.md) says. The binary moves the job to
`build` with note `spec approved in chat` and records `spec_approval` with `via: "chat"`
and the quote. Then spawn the builder as loop step 3 describes, and the loop continues
without another prompt.

# Architecture

The device runtime and installed roles belong to `skills/factory/`. Worker, web,
tools and tests remain outside that installed bundle. Source updates, installed
skill refreshes and hosted deployments are separate operations. None resets state.

The production request boundary validates public server configuration and exact
origin, verifies Access RS256 assertions against the configured issuer's JWKS,
then dispatches the v1 API or fixed page/assets. No cookie or device metadata is
an origin identity. JWKS resolvers live in memory per issuer for ten minutes, with
a five-second timeout and refresh cooldown. Failures disclose no verifier details.

## Toolchain

Node `>=22.18.0`, pinned development Node `24.14.0`, pnpm `11.9.0`.
`mise install` provisions the pins from `mise.toml`;
`mise exec -- pnpm install --frozen-lockfile` installs dependencies.
Direct pins are jose `6.2.13`, Wrangler `4.154.0`, Mermaid `12.2.0`, esbuild
`0.28.2`, puppeteer-core `25.16.0`, @puppeteer/browsers `3.2.6`, test-only
Miniflare `5.20261023.1-beta` and test-only YAML parser `2.9.1`.
Only jose is a production dependency. The lock records exact registry integrity
for every dependency; browser installation is a separate explicit operation.

`pnpm install --frozen-lockfile` is not offline or hook-free. Reviewed locked
install hooks are esbuild's `node install.js` and workerd's `node install.js`.
They resolve the locked optional
platform binary, check its version and may link it into the package. If that
optional package is missing, upstream installers can invoke npm or download from
the npm registry. esbuild additionally verifies the binary's SHA-256. Do not omit
optional dependencies or supply binary-path overrides for verification.

The lock also marks macOS-only fsevents `2.3.3` as having an install script; its
shipped manifest has no install/postinstall hook and includes a native binary.
Its build/prepublish scripts are publisher tooling, not project lifecycle hooks.
There are no project install/preinstall/postinstall scripts and puppeteer-core
does not install Chrome. The explicit browser provisioner is a separate network
step. The root-only pnpm workspace uses isolated linking, explicit public tarball
URLs and SHA-512 integrity. Its strict build policy permits only esbuild `0.28.2`
and workerd `1.20261023.1`, denies fsevents `2.3.3` and disables the side-effects
cache. Stale dependencies stop scripts rather than installing implicitly.
Rollback means reinstalling from the previous checkout's lockfile, not migrating
device data. Locked integrity for the reviewed hook-bearing packages:

| Package | Registry SHA-512 integrity |
| --- | --- |
| esbuild 0.28.2 | `sha512-HKVLS8dvII+xoKW9kmqxbRKrnWEXfJJr/FZhhJmiqIB0e053QNYFqOBouTMO/k5sID4MvCiUCvv8b9M4h32wIA==` |
| workerd 1.20261023.1 | `sha512-NeofJFyaYNpqKpFRJW3ApuonaerPd6/JWlfTtLDYf2A6ygqrDEFnYgEXmc0hhOxqnJsSM+kXJN6VebPojzRrsg==` |
| fsevents 2.3.3 | `sha512-5xoDfX+fL7faATnagmWPpbFtwh/R77WmMMqqHGS65C3vvB0YHrgF+B1YmZ3441tMj5n63k0212XNoJwzlhffQw==` |

## Ownership

| Area | Owner |
| --- | --- |
| Device runtime and installed bundle | `skills/factory/` (merged 086): skill, nine roles, references, schedules, installer. Contains no Worker, web, browser or deployment file. |
| Hosted Worker/dashboard/assets | `worker/`, `web/`, imported text, fixed asset allowlist, v1 R2 keys and browser storage. |
| Pipeline configuration | Hosted Worker: R2 `pipeline/` (current global and per-project documents) and `pipeline-history/` (create-only copy of every saved version). `worker/admission.js` holds the schema, text admission and security floors; see [trust.md](trust.md). Nothing is deleted; recovery is a forward save of an old version. R2 `pipeline-proposals.json`, written only by the Worker, holds retro stage-note and file edits waiting for a person; file records carry `kind: "file"`; a missing key reads as empty. |
| Archived jobs | Hosted Worker only: `worker/archive.js` runs hourly (cron `17 * * * *`) when the global pipeline sets `archive`. It writes R2 `board-archive.json` first, then removes the moved rows from `board.json` and updates the board's top-level `archived` field (`max_id`, `fingerprints`). Clients round-trip `archived` unchanged; a board write that changes it, or adds an id up to `max_id`, gets a 400. `GET /api/board/archive` reads it by `id`, `page` or `q`. `q` matches id, title, project, Jira key, PR link and idea text. Job files stay where they are. A refused write makes the pass return `conflict` and log a `console.warn` that starts `archive pass conflict:` and names the key, visible in `wrangler tail`. The dashboard's "Show archived jobs" button under the merged and closed columns, and on the "No jobs yet" board once `archived` is set, pages it 50 rows at a time. A failed page shows its error under the clicked column and announces it once in the board status. |
| Spend rollup | Hosted Worker only: worker/spend.js answers GET /api/spend from board.json and board-archive.json, read only. Each row lists cycle_minutes, one entry per merged PR with a recorded start: minutes from its earliest started to its latest done that week. The Retros page shows it as Cost per merged PR. With weekly_tokens in a project file, it adds this week's percent, and the hourly cron pushes one nudge per project, week and threshold (50, 80, 100), recorded in spend-nudges.json after a device accepts the push. |
| Project files and documents | Hosted Worker: R2 `projects/<slug>.md` and `project-documents/<slug>/<name>` (current), and `project-history/<slug>/<name>/` (create-only copy of every saved version, `<name>` being `project.md`, `notes.md`, `decisions.md` or `runbook.md`). An object saved before history existed counts as version 1. Nothing is deleted; recovery is a forward save of an old version. |
| Deployment tooling | `tools/deploy.mjs`, `tools/assets.mjs`, `tools/local.mjs`, private profile and generated production config/connection descriptor. |
| Verification | `tests/worker/`, `tests/browser/`, hosted `tests/support/`, hosted fixtures, `tests/tools/`. |
| Documentation | `README.md`, `docs/architecture.md`, `docs/cloudflare.md`, `docs/device.md`, `docs/integrations.md`, `THIRD_PARTY_NOTICES.md`. |

Source merge (Git), installed skill refresh (`tools/install.sh`) and hosted
deployment (`tools/deploy.mjs deploy`) are three distinct operations. None runs a
migration or reset; installing or deploying never rewrites existing state.

## v1 protocol and storage

The Worker preserves the v1 wire and storage contracts: exact routes, status
codes, bodies, header order, validation order and limits. Text resources are
capped at 1 MiB (board and backlog at 16 MiB), images at 5 MiB (declared-length and streamed), idea files at 10 MiB (PDF), 1 MiB (CSV, text) and 25 MiB (MP4, WebM), image envelopes
at 4096 pixels per side and 16,000,000 pixels. MP4 and WebM idea files play inline: their GET answers one byte range with 206, or 416 past the end. Storage keys, `httpEtag` handling,
quoted ETags, uppercase weak `W/` normalization, 412 on null conditional puts,
original-byte hashes, no CORS headers, no delete endpoint and no pagination
remain unchanged. The route map and per-route behavior are asserted in
`tests/fixtures/protocol-v1.json` and the ported suites under `tests/worker/`.

The hourly scheduled pass deletes an `idea-images/` or `idea-files/` object uploaded more than 2 days ago that no row in `board.json` or `board-archive.json` names. A repeat upload of the same bytes resets that clock. The pass deletes nothing while either board document is unreadable. A board write may add a reference only to an upload made in the last 1 day, so no saved row can name an object a running pass deletes. The dashboard uploads again anything it cached more than 12 hours ago.

One deliberate exception: **job file PUTs (`/api/jobs/...`) accept absent
conditions** for legacy-client compatibility (a blind write), while malformed
present conditions return 428. Project files, board and backlog keep strict
conditional semantics. A board write that names the stored version also
cannot change a row's id: one write may not drop a stored id and add a row.
It also cannot add `move`, `priority`, `paused` or `close` to a row with a
`batched-into` ref, since a rider follows its lead.
It cannot add a new `idea` row with `priority.batch: true` (`checkNewStarters`): Run batch
now marks only a held idea already on the board, so a read can cover every starter.
A device token cannot set a row's note to `spec approved on the dashboard`, and no write
sets `spec approved in Tracer` unless the row's `tracer.scope` is `approved`, and a device
needs a valid Ed25519 `tracer.receipt` for the job id and ticket (`checkApprovalNotes`).
A device write that keeps an approval note cannot move the row into build, so it cannot
start an approved spec again. A board create on an absent board runs these row checks too.
Remove from batch may drop the ref from a rider that is not stacked, from
`spec` to `idea`, while its lead is at `spec`.
New device clients always send conditions; the blind
write remains an honest compatibility surface, unsafe under concurrent writers.

Pipeline configuration routes are additive and change no existing route:
`GET`/`PUT /api/pipeline/global` and `/api/pipeline/projects/<slug>`,
`GET /api/pipeline/history/<scope>` and `/api/pipeline/history/<scope>/<n>`, and
`GET /api/pipeline/effective/<slug>`. PUTs are strict-conditional, capped at
16 KiB, accepted from an Access-authenticated person, and validated by
`worker/admission.js`. A bound host's service token may also `PUT
/api/pipeline/projects/<slug>` through `factory pipeline set` or `factory pipeline note`: it needs `If-Match` and an
`X-Pipeline-Summary`, may change only `stage_notes` (every other key must match the version
it read), may save at most 2 versions per scope a day, cannot create a scope's first version
and never saves `global`. Its version is saved by `agent` with the host id.
`PUT /api/pipeline/retro/<scope>` lets a bound host replace a single stage note. Each save bumps
`X-Pipeline-Version`. Project-scoped routes return 404 for an unregistered slug,
and the effective view returns 409 when a stored document no longer validates.
The effective view also lists the switched-on gate stages from the code catalog.
The history list carries `saved_by` only for a person principal. Each entry
carries `summary` (`""` when none). A retro version also carries `run` and `host`, and
an agent version carries `host`. A person's PUT may send `X-Pipeline-Summary`, percent-encoded. Each entry's
`history_copy` says whether its create-only copy exists. A PUT whose copy failed
answers `X-Pipeline-History: missing`. Devices read only the effective view,
through `factory pipeline <slug>`.

Project file and document PUTs keep every saved version the same way. Each save
answers `X-Project-Version` and may send `X-Project-Summary`, percent-encoded; a
device save is recorded as `saved_by: "device"`. `GET /api/project-history/<slug>/<name>`
lists the versions newest first and `GET /api/project-history/<slug>/<name>/<n>`
returns one version's exact bytes. Both are GET only and return 404 for an
unregistered slug or unknown name. A PUT whose copy failed answers
`X-Project-History: missing`. Settings, Projects lists that history and restores an
old version to the draft.

The dashboard's Settings page (`#/settings/pipeline`) edits these documents per scope, lists
history and restores an old version as a forward save. The local test entry
signs in as the synthetic person `operator@example.test` so saves work under
the owned fixture.

Host registry routes are additive too. Each host has a person-owned
`hosts/<id>.json` and a device-owned `host-status/<id>.json`. The Worker owns
`host-pairing/<id>.json`, which holds only the SHA-256 of a pairing code and
its expiry. Bodies are `application/json` and capped at 16 KiB. Every other
method or path under `/api/hosts` returns 404, and no route deletes a host.

| Route | Who | Effect |
| --- | --- | --- |
| `GET /api/hosts` | any verified principal | hosts sorted by id, with `status`, `offline`, `etag` and `token_tail`; never `token` or `created_by` |
| `POST /api/hosts` | person | create a pending host; 201 with a one-time code |
| `PATCH /api/hosts/<id>` | person, `If-Match` | `label`, `max_inflight` (0 to 5), confirm (`paired` to `active`) or retire |
| `POST /api/hosts/<id>/code` | person | new code; a pending or retired host becomes pending and unbound |
| `POST /api/hosts/<id>/pair` | service token with a client id | a pending host becomes paired and bound to that token |
| `PUT /api/hosts/<id>/status` | the bound service token | write the status record; the Worker sets `seen` |
| `GET /api/hosts/<id>/history` | person | every saved version of the host, newest first, with `saved_by` and `saved_at` |

The global stop flag lives in `halt.json`: `halted`, `reason` (1 to 200
characters, only while halted), `by_kind` (`person` or `host`), `by` and `at`,
which the Worker sets. A missing key is not halted, and a record that does not
parse reads as halted. `pickup` and `stuck` read it on every host and start
nothing while it is set. Bodies are capped at 16 KiB, and every other method
returns 404.

| Route | Who | Effect |
| --- | --- | --- |
| `GET /api/halt` | any verified principal | the stop record, or `{"halted":false}`; a service never sees a person's email |
| `PUT /api/halt` | person: set or clear; service token: set only | writes `halt.json`; a repeat set writes nothing |
| `POST /api/trials/resume/<slug>` | person with `{}` or `{instruction}`; bound host with `{instruction}` (1 to 500 characters) | sets `resumed` and `resumed_by` on the project's unresumed reverted `trials` and returns `{"resumed": n}`; writes nothing when `n` is 0. A board `PUT` or `PATCH` cannot change or drop an unresumed revert, set `resumed` or `resumed_by`, or settle or drop a well-formed open trial (`trialMalformed`) unless the write is settle-shaped (`checkTrialSettle`) |

Retro digest routes store one redacted JSON-lines file per host per day at
`retro/<id>/<date>.jsonl`, where the date is the host's local date. The bound
host owns its file and nothing else writes the key. The body is at most 1 MiB of
UTF-8, and each line is a JSON object whose `host` is the route's id. A bad id
or calendar date answers 404, as does every other method. A PUT dated outside
yesterday, today or tomorrow in UTC answers 400. No route deletes a digest. The
hourly scheduled pass deletes digests dated more than 35 days before today's UTC
date.

| Route | Who | Effect |
| --- | --- | --- |
| `PUT /api/retro/<id>/<date>.jsonl` | the bound service token of a paired or active host | store or replace that host's digest for the date |
| `GET /api/retro/<date>` | any service token | JSON list of host ids with a digest that day, in host record order |
| `GET /api/retro/<id>/<date>.jsonl` | any service token | that host's digest as `application/x-ndjson` |
| `PUT /api/pipeline/projects/<slug>` | the bound service token of a paired or active host, for a project scope only (never `global`), against the version it read with `If-Match` and a summary, changing only `stage_notes`, at most 2 per scope a day | save the next pipeline version through `factory pipeline set` or `factory pipeline note`, saved by `agent` with the host id; a person restores it from history |
| `PUT /api/pipeline/retro/<scope>` | the bound service token of a paired or active host, while autonomy runs, for an allowlisted project scope only (never `global`) | replace one stage note as the next pipeline version, saved by `retro`; see [autonomy.md](autonomy.md#retro-pipeline-edits) |
| `POST /api/pipeline/proposals` | the bound service token of a paired or active host, while autonomy runs | store one retro stage-note edit to `global` or an unlisted project, or one file edit to an unlisted project, in R2 `pipeline-proposals.json` for a person to decide; at most 20 open per host; writes no pipeline or project key; see [autonomy.md](autonomy.md#retro-pipeline-proposals) |
| `GET /api/pipeline/proposals` | a signed-in person | the open proposals, oldest first, each stage note with the note stored now; a file record carries `context`, up to 3 lines on each side of its find in the stored file, or `null` when find no longer matches once; an edit to `project.md` carries `threat_model: true` when approving it can change the threat model |
| `POST /api/pipeline/proposals/<id>` | a signed-in person | approve saves the proposed note as the next pipeline version, or the proposed file edit as the next project version, under the person's email; deny drops the proposal |
| `PUT /api/project-retro/<slug>/<name>` | the bound service token of a paired or active host, while autonomy runs, for an allowlisted project only | splice one find-and-replace into a project file or document as the next version, saved by `retro`; see [autonomy.md](autonomy.md#retro-file-edits) |
| `POST /api/backlog/lesson` | a signed-in person | append an open lesson card's bullet to `<slug>/notes.md` as the next version |

Audit routes store one JSON-lines file per host per job at
`audit/<job>/<host>.jsonl`, written by `factory audit push`. The bound host
owns its file and a re-push replaces it. The body is at most 1 MiB of UTF-8, and
each line is a JSON object whose `host` and `job` are the route's. A job id that
does not match `^\d+-[a-z0-9]+(?:-[a-z0-9]+)*$`, a bad host id or any other method
answers 404. No route deletes or prunes `audit/` keys. The job drawer's `audit`
tab reads the merged rows.

| Route | Who | Effect |
| --- | --- | --- |
| `PUT /api/audit/<job>/<host>.jsonl` | the bound service token of `<host>` | store or replace that host's rows |
| `GET /api/audit/<job>` | any verified principal | each host record's file in host order, as `application/x-ndjson`, `""` when none |

Each audit push also rewrites that job and host's rows in the red-flag index
`audit-flags.json`. The index keeps every row whose `flags` is a non-empty list
of strings and whose `time` is a `YYYY-MM-DD HH:MM:SS` UTC time no more than one
day ahead of the Worker clock, as `{time, job, host, agent, tool, flags, target}`, plus an optional
`paseo: {server, agent}` kept only when both ids match `[A-Za-z0-9_-]{1,64}`.
It also keeps `severity` when it is `high` or `low`, and `auto` when it is `denied`
on a low row. It also accepts `scratch`, which `audit push` no longer sends.
A pushed row with `auto` gets `ack` set to the push time, unless the index already held that row with a `severity` and no `ack`, because then
a person cleared it.
`agent`, `tool` and `target` are cut to 120 code points, and `flags` to its first
16 names of 32 code points each. The host file keeps the full row. Rows sort by
`time` descending, then `job`, `host` and `agent` ascending. Each host keeps
only its newest 100 rows across all jobs, and only the newest 500 rows stay in
all. The host file is saved first, then the
index with a conditional put retried up to 10 times. When all 10 lose a race, the
push answers 503 `audit rows were saved, but the red-flag index kept changing;
push again`, and a re-push repairs it without duplicating rows. Files pushed
before the index existed enter it on their next push. A signed-in person can
acknowledge a row, which stores an optional `ack` UTC time (`YYYY-MM-DDTHH:MM:SSZ`)
on it. A row is identified by its `time`, `job`, `host`, `agent`, `tool` and
`target`, and a re-push keeps the `ack` of each row it sends again. The
`#/retros` page shows the index as `Red flags`, hides acknowledged rows unless
`Show acknowledged` is checked, and offers `Make an idea` on each row. `retro aggregate` copies the high-severity rows without `ack` into `aggregate.json` as `red_flags`, so a retro can turn a recurring flag into a backlog card. `retro admit` stores the backlog line of each admitted `Red flag: <flag> via <tool>` card on the rows it grouped, as `backlog`; a re-push and an ack keep it, and the card links it to the Backlog decision page.

| Route | Who | Effect |
| --- | --- | --- |
| `GET /api/audit-flags` | any verified principal | `{"schema":"factory.audit-flags/1","rows":[...]}`, `rows: []` when no index exists; other methods answer 404 |
| `POST /api/audit-flags/ack` | a signed-in person | set or clear one row's `ack`; a re-push keeps it |
| `POST /api/audit-flags/backlog` | a bound host's service token | set `backlog` on each listed row; answers `{"linked": n}` |

Retro runs are stored one record per run at `retro-runs/<run>.json`. The hourly scheduled pass deletes a record uploaded more
than 90 days before today's UTC date; a re-admit resets that clock. `retro admit` sends a `factory.retro-run/1` record with the checked findings, each
card's `finding` link (one number or a list; a card linked to several findings is stored under each) and its outcome. Two keys are optional: `fixed`, 0 to 12 `{theme, title, project, job, merged}` rows for fixed and did-not-stick findings with a theme, which `retro aggregate` reads back as `fixes`, and a finding's `did_not_stick`, `{job, merged, after}` with `after` from 1 to 5. The runtime omits both when empty. The body is at most 64 KiB, `host` must be the bound
host, and a bad shape answers 400. A re-admit from the same host replaces the record. A PUT for a run another host stored answers 409 `retro run belongs to another host`. A PUT that loses a write race on its own host's run answers 409 `retro run changed, retry`; run `retro admit` again. The
`#/retros` dashboard page reads the newest 30 and resolves each card's status from the board and
the backlog. The jumper lists matching runs under `Retro runs` and up to 20 matching findings under `Retro findings`; each row opens `#/retros/<run>` or `#/retros/<run>/<rank>`.

| Route | Who | Effect |
| --- | --- | --- |
| `PUT /api/retros/<run>` | the bound service token of a paired or active host | store that run's record, or replace it when this host stored it |
| `GET /api/retros` | any verified principal | JSON array of the newest 30 run records, newest first |

The `#/inbox` dashboard page ranks jobs waiting on you and backlog lines, then offers Approve, Deny, Babysit or the job's needs.md questions in place.

The status may carry `triage_failed_since`, an ISO 8601 UTC time, while
backlog triage fails on that host. It may also carry `bundle_behind_since`, the
commit time of the first merge on origin's base that the installed bundle
lacks. Settings, Hosts warns once that time is more than 24 hours old.

A pairing code is ten characters shown as `XXXXX-XXXXX` and lasts 15 minutes.
Any pair attempt uses it up, and every failure answers the same 403. One
service token binds at most one host that is not retired. Retiring clears the
binding. A host is `offline` when it has no status or its `seen` is over 30
minutes old. A service token never creates, confirms or edits a host, and the
status `routes` list is a read-only copy that nothing routes from.

Each person write (create, PATCH, new code) bumps the record's `version` and
writes a create-only copy to `host-history/<id>/<version>.json`. Pairing is a
Worker write and keeps the version. Host replies never carry the bound client id
or the creator's email.

Cutover: while no `hosts/` object exists, the effective view passes
`pickup.hosts` through unchanged. Once the first host is registered, it keeps
only hosts in the `active` state, so register and confirm every host in one
sitting. Until the device pairing command ships, do not create a host, or
pickup stops on every host that is not yet active. Retiring a host does not
turn the filter off. To return to pass-through, delete every `hosts/` object
from the bucket. Stored pipeline documents and `GET /api/pipeline/<scope>` are
not filtered. The effective view also lists the active hosts as
`active_hosts: [{id, label}]`.

## Configuration and state ownership

- `deploy/profile.json` (ignored) is the only deployment input. Generated
  production config and the connection descriptor live in the ignored `.build/`.
- Server configuration reaches the Worker as `FACTORY_ORIGIN`, `FACTORY_TITLE`,
  `ACCESS_ISSUER`, `ACCESS_AUDIENCE`, `FACTORY_IMAGE_ORIGINS` and
  `FACTORY_AGENT_LINKS` (arrays/maps JSON-encoded). Missing required values fail
  closed as `factory unavailable`; optional policies default to disabled only
  when absent.
- Device state (config, `.env`, drafts, `.remote`, sync manifests) lives in the
  device's factory home and Git checkouts, owned by the device runtime.
  Deployment and installation never read or write it.
- Test persistence is isolated: fresh `.context/<run-id>/r2`, loopback-only
  bindings, and the fixed test entry `tests/support/wrangler.json`. Production
  never imports a test entry.
- Every configuration layer, its precedence and the secrets boundary are listed in [configuration.md](configuration.md).

## Imported text delivery and size proof

Mermaid is served from the bundle, same-origin and authenticated, at
`/assets/mermaid.min.js`, with `THIRD_PARTY_NOTICES.md` served at
`/assets/third-party-notices.txt`. `prepareAssets()` verifies the pinned
`node_modules/mermaid/dist/mermaid.min.js` byte-for-byte (5,494,801 raw bytes,
SRI `sha384-8xUhuLNMjW/cI2Dacg3DR4WliYznvIg0LVG1stctThKD/YVrJFI9TNCFxft5NYgp`)
and copies it and the notices into ignored `.build/` text imports.

`inspectBundle` inventories the actual Wrangler dry-run module set (page, auth
code, imported Mermaid and notices), hashes module bytes and reconciles its
per-module gzip sum (Node `zlib`, level 9) with Wrangler's reported compressed
upload size plus a declared rounding allowance. The complete-Worker gzip result
must stay within the 3,000,000-byte ceiling; an unexplained discrepancy fails
rather than loosens. The measured limit result is recorded in
`.build/assets.json` (current: 1,631,898 of 3,000,000 bytes).

## Live board events

The `BoardEvents` Durable Object (`worker/events.js`, a plain Durable Object on the WebSocket
Hibernation API) tells open dashboards when `board.json` or `backlog.md` changed. It
stores nothing. After a board `PATCH` or `If-Match` `PUT` it carries the rows that write
changed, only to sockets whose Access sign-in has not expired. The room holds at most 100
open sockets and answers a further upgrade with 503.

```mermaid
sequenceDiagram
  participant D as device
  participant W as Worker casPut
  participant R as BoardEvents room main
  participant B as dashboard socket
  D->>W: PUT /api/board
  W->>W: R2 put with onlyIf
  W->>R: POST notify?key=board.json
  R-->>B: {"type":"changed","key":"board.json"}
  W-->>D: 200 ETag (unchanged)
  B->>W: GET /board.json?view=slim
```

After a board `PATCH`, or a `PUT` whose `If-Match` names the stored board, `rowsFrame` in
`worker/index.js` sends the rows it committed instead:

```mermaid
sequenceDiagram
  participant W as Worker
  participant R as BoardEvents room
  participant B as tab B at e1
  W->>W: rowsFrame stored, data, e2
  W->>R: POST notify body rows frame
  R-->>B: type rows, etag e2, prev e1
  B->>B: takeRows, renderBoard
```

- Frame: `{"type":"rows","etag":"\"e2\"","prev":"\"e1\"","updated":"...","rows":[...],"removed":[...]}`.
  `rows` holds each new or changed row in full, `removed` the ids that left.

| Tab state | Action |
| --- | --- |
| loaded, not from cache, `bareEtag(boardEtag) === prev` | `takeRows`: replace, drop, append, `boardEtag = etag`, redraw, no read |
| any other `prev`, or a cached board | one slim board read after 2 s |
| `changed` frame | re-reads its key |

| Socket | Gets |
| --- | --- |
| upgrade `exp` in the future | the `rows` frame |
| `exp` past, or no attachment (opened before the frame shipped) | `changed`, so its read hits Access |

The Worker passes the verified user principal's `exp` to the room in an `X-Factory-Exp`
header it sets itself, and the upgrade stores it with `serializeAttachment`. Browser
headers other than the upgrade ones are still dropped.

| Write that keeps the `changed` ping | Why |
| --- | --- |
| `PUT` with `If-None-Match: *`, or a first write | no `prev` |
| a changed or removed row is `merged` or `closed` on either side | slim rows and `slim.counts` need the Worker |
| top-level fields other than `jobs` and `updated` changed | `archived` and the like |
| duplicate or non-string ids | no safe diff |
| over 100 changed rows, or a frame over 262,144 bytes | frame size |

- `casPut` announces only a committed write. A 412 announces nothing, and a
  failed announcement leaves the reply unchanged.
- The dashboard runs its poll timer only while the socket is closed: the board on
  the Settings schedule (30 s by default) and the backlog every 2 minutes, paused
  while the window is hidden or unfocused unless notifications or sounds are on. A dropped
  socket retries with backoff (1, 2, 4 ... 30 s), then every 30 s until it opens.
  Retries stop while the sign-in has expired and resume after the next board read
  succeeds.
  A hidden tab keeps its socket only while notifications or sounds are on. A `changed` event
  re-reads only its key, once within 2 seconds of the first frame however many frames arrive; a frame during that read adds one more read.
- A socket open or a poll timer tick re-reads `board.json` but redraws only when its `ETag` changed, so a focused card is not read again. A tick still reopens the job when the link names a tab or archived job that has not loaded.
  The header dot is solid while live and a ring while polling.
- The dashboard reads `GET /board.json?view=slim` (`slimBoard` in `worker/archive.js`): every
  unfinished row, the 10 newest rows of each finished stage by `done`, else `updated` (the
  column sort) and `slim.counts`, the finished
  rows per project and stage, under the stored `ETag`. Finished column headers then say
  `showing 10 of N`. Once a view needs older rows (show all, the jumper, a link to an older
  job, another route, the starred-only view) it reads `/api/board` once and keeps those rows.
  `/board.json` without the query still returns the stored bytes. The BoardEvents room builds
  the slim body (`buildSlim` in `worker/board-store.js`) and the Worker streams it from the
  room's `GET /board/slim`. Each board page keeps a `meta` column with every row's byte length,
  and for a finished row its stage, project, rank time and id, so a build picks the rows and
  counts from the meta and cuts each kept row's bytes from its page without decoding it. The
  room keeps the last slim body per board `ETag` until an eviction drops it. Without a room the
  Worker still slices R2's board itself, keeping its last body in `slimMemo`.
  `node tools/board-miniflare.mjs` times slim reads under workerd.

| Request to `/events/board` | Result |
| --- | --- |
| no Access assertion | 403, before routing |
| GET without `Upgrade: websocket`, or POST | 404 |
| service token principal | 404 |
| `Origin` other than the request origin | 403 |
| user, same origin, upgrade | 101 from the room |

An open dashboard socket sends `ping` every 25 s. The room answers `pong` through `setWebSocketAutoResponse`, which does not wake it, so proxies that close quiet connections keep the socket. A socket with no `pong` for 60 s is closed and the tab polls. While polling, the dot's title names how the last socket closed: code, reason and time open, or that it never opened.

| Request to `/events/host` | Result |
| --- | --- |
| no Access assertion | 403, before routing |
| GET upgrade, service token bound to a paired or active host | 101 from the room, with `X-Factory-Host: <client id>` and no `X-Factory-Exp` |
| GET upgrade, service token with no such host (`boundHost` is null) | 403, and the room is not called |
| user principal, POST, GET without `Upgrade: websocket`, or no `BoardEvents` binding | 404 |

A device's `factory daemon` (`rust/factory/src/commands/daemon.rs`) opens one socket on `/events/host` with its service token. The Worker calls `connectEvents` with `host` set and no `exp`, and it drops any `X-Factory-Exp` or `X-Factory-Host` a client sends, so the room stores `{host: true, token}` and that socket gets the same rows frames as a signed-in dashboard, and `changed` for the rest. Retiring a host through `PATCH /api/hosts/<id>` closes its token's seats at once (close code 4003). Before it sends rows, the room also re-reads which tokens are bound, at most 60 s old, and closes any host seat whose token is not. Host sockets share the room's 100-socket cap and its `ping` to `pong` auto-response. The daemon runs `factory pickup` about 2 s after the first frame of a burst, at least 30 s after its last pass began, and once after each connect. It also runs a pass when a local `factory <id>` Paseo agent stops running, right after a pass that launched a job, and after 5 minutes with no pass. Where its service is installed it is the only pickup scheduler and no pickup timer exists.

The daemon also syncs job folders (`rust/factory/src/commands/job_sync.rs`). It watches each active job on its mirror whose folder exists on this host, scans those folders for size and mtime every 2 s, and pushes one through `push_job`, the code `factory push` runs, once it has been still for 3 s and no longer matches `.sync.json`. A row change other than the claim heartbeat pulls the job through `pull_job`, except while a live session on this host holds the job, until that claim moves or goes stale. When such a held row's `needs` clears, the sync pulls only `answers.md` through `pull_answers`, under the same `base` rules, and kicks pickup. An automatic pull records each replaced file's `base` in `.sync.json`: the ETag its manifest entry had before, which also covers a file deleted here, or null for a file it created. A pull of the whole job leaves a missing `decision.md` missing while `round-N/` holds an archived one and R2's ETag has not changed. When R2 never saw an archived ESCALATE and still has the earlier verdict this host synced, `push_job` first uploads it as `decision.md` with `If-Match` on that verdict's ETag, then uploads its `round-N/` copy. A host that pulls after that has the ESCALATE in force. When that entry has a `base`, no session here read the verdict being replaced, so `push_job` first saves R2's copy as the next free `round-N/conflict-decision.md`, prints its path and uploads it too. If that upload meets a 412 it prints `decision.md: remote newer, run pull`. The board gets the archived verdict only while R2's `decision.md` holds it. `push_job` sends `If-Match` on the base (`If-None-Match: *` for null), so a session that read the old copy and writes it back blind meets a 412, and both copies are kept as on main. A deliberate `pull` clears the base of each file it leaves matching R2, and a successful push replaces the entry without one; a file edited here keeps its base. The pull saves `.sync.json`, base included, before it replaces each file, so a pull cut short never leaves R2's bytes under the old entry. That save also holds `pre_pull_sha256`, the hash of the bytes being replaced, until R2's bytes sit in a temp file ready to rename, or null until the rename for a file missing here, so the next pull knows them as unedited and finishes the job, and a push before that pull uploads nothing and prints `remote newer, run pull`. The pull writes R2's bytes to a temp file and reads the local file once more just before the rename; a write made here since the fetch is kept, with R2's copy beside it as `.remote`. `push_job` checks every text file against the token-shaped `NOTE_SECRETS` patterns before its upload and refuses one that matches. Job files may quote AWS's example keys, which end in `EXAMPLE`, and the Access client secret's header or variable name; the secret's name with a value is refused, as is any private key header line. Job file PUTs send no announcement, so a pull follows a row change. Conflicts keep both copies as `push` and `pull` do and are logged. `factory keep-remote <project>/<id> <file>` copies a waiting `<file>.remote` to the next free `conflict-<name>` beside the file (`conflict.walkthrough.html` for the spec walkthrough), a name job sync uploads, so a person or agent can settle the `.remote` without losing R2's version. `factory push` returns without a request when a daemon holds the lock and the folder matches its last sync; `factory pull` still lists R2, since only that sees a file-only change.

The daemon also keeps a board mirror (`rust/factory/src/commands/mirror.rs`). It fetches the board once per connect, applies each rows frame whose `prev` is its ETag, and refetches for a frame that does not follow or a board `changed` frame. It holds the board as `BoardRows` (`rust/factory/src/shared/board_rows.rs`), each row as text, so no parsed copy of the whole board stays in memory. It keeps a private snapshot at `<home>/cache/board.json` (0600), so a restarted daemon answers from the last board while its first fetch runs. With no fetch or applied frame for 5 minutes it refetches, and past 6 minutes it answers nothing. The Worker sends `changed`, not rows, for a write that inserts or reorders rows anywhere but the end, so the mirror's row order matches. It serves the mirror to this host's commands on `<home>/daemon.sock` (0600), or on Windows on a loopback port named with a random token in `<home>/daemon.addr` (0600), as versioned JSON lines: `board` (optionally one `job`, one `project`, or only `open` rows), `patch` and `await`. On the loopback port each side first proves it holds the token with a SHA-256 over a client nonce, so the token never crosses the socket and a stale file is never trusted. While the socket is down it answers nothing. Every Rust board read and write goes through `rust/factory/src/shared/board_client.rs`, which asks the daemon first and falls back to the Worker. `GET /api/board` carries `Accept-Patch: application/json`; when a read has it, a write goes as a row `PATCH /api/board`, and as a full PUT only when a PATCH cannot say the change (a top-level field, a reorder, more than 100 rows). After a conflict the retry reads the Worker directly. A 503 on a board write, or on its read, retries up to three times, 1, 2 and 4 seconds apart. Each retry reads the Worker directly first. When the board already holds the written rows, the write counts as done and its change does not run again. A write the daemon took but never answered fails with exit 5 rather than run its change again. `factory pickup` reads and writes through `Scope::Slim`: every row is there, but `slim_row` cuts a merged or closed row to the fields pickup reads, and a write to a cut row reads the whole board first, so its `expect` is the whole row. A write that decides from rows it does not touch sends `reads` for them. An open row goes as `{id, sha256}`, a SHA-256 of its canonical JSON, since a claim reads many of its fields. A merged or closed row, and any depends-on row, goes as `{id, stage}`, which the Worker checks with a string compare. The rows read are: `claim_ideas` in pickup and intake for every open row and, under a cap, every row the cap counts, merged or closed too; `batch` for every open row. Each of these writes also reads the depends-on rows of every row it writes. So two hosts' claims within one cap cannot both commit, and a dependency that reopens or merges mid-write refuses it. On glibc Linux the daemon limits malloc to one arena (`one_heap`), since each thread's own arena kept the board copies it had freed.

## Dashboard board writes

Every dashboard edit goes through `casBoard` in `web/dashboard.html`. It runs the edit's
pure helper (`addIdea`, `discardIdea`, `assignProject`, ...) on a copy of the rows the tab
already holds, diffs them by id with `rowChanges`, and sends only the changed rows to
`PATCH /api/board`. Devices and `factory` keep `GET`/`PUT /api/board`.

```mermaid
sequenceDiagram
  participant D as dashboard casBoard
  participant W as Worker boardPatch
  participant R as R2 board.json
  D->>D: change(copy of jobs), rowChanges
  D->>W: PATCH rows id, expect null, row
  W->>R: get, check expect, boardRefusal
  W->>R: put onlyIf ETag, retry 412 up to 10
  W-->>D: 200 ok plus ETag
```

- The body is `{"updated", "rows": [{"id", "expect", "row"}]}`, 1 to 100 entries, one per id,
  at most 1 MiB. `expect` is the row the client saw, or null for a new row. `row` is the new
  row, or null to remove it. Rows match by JSON with sorted keys.
- Optional `"reads": [{"id", "sha256"}]` names the rows the edit decided from but did not
  change, such as the other held ideas Run batch now checks. `sha256` is the lowercase hex
  SHA-256 of the row's JSON with sorted keys (`rowDigest` in the dashboard, `rowSha256` in
  the Worker). One per id, none also in `rows`, and no count cap beyond the 1 MiB body.
- The Worker builds the whole board from the stored rows, runs the same checks as `PUT`
  (`boardRefusal`, always against the stored base), writes with `onlyIf`, and retries its own
  R2 412 up to 10 times. A commit announces `board.json` and sends pushes as `PUT` does.
- A committed write's rows replace the tab's own copies, so a second write in the same
  action builds on it. The next board read replaces them.

| Case | Worker reply | Client |
| --- | --- | --- |
| `expect` differs from the stored row | 409 `conflict`, current rows | replaces those rows, reruns `change` |
| A `reads` digest differs, or its row is gone | 409 `conflict`, that row or null | replaces it, reruns `change` |
| New id number at or below the stored max | 409 `conflict`, `max_id` | raises its max id and reruns, so the id becomes the next free number |
| New row's `capture_id` is already stored | 409 `conflict`, that row | `addIdea` finds the prior id, sends nothing |
| A `PUT` check refuses | 400, same text | same message as a `PUT` refusal |
| Malformed body or `reads`, or unreadable stored board | 400 | shows the text |
| Merged board over 16 MiB | 413, nothing written | shows the text |
| R2 412 ten times | 409 `busy` | "the board kept changing" |

A network error or 5xx marks the save uncertain ("Not confirmed: ..."), and a retry with the
same `capture_id` gets the saved row back as a conflict, so it adds no duplicate. With
`navigator.onLine` false, `casBoard` refuses before sending. `tools/board-timing.mjs` times
the old and new paths on a synthetic board.

## Web Push

`worker/push.js` sends a push to each subscribed browser when a committed board write makes
a job wait on you or merges it, so an installed dashboard hears about it while closed. Push
is off until the Worker has the `FACTORY_VAPID_KEY` secret (see
[cloudflare.md](cloudflare.md) §7). The hourly cron also pushes "Stuck: <id>" once for a
stuck spec, build, review or approve job whose claim went stale 240 minutes earlier.
It also pushes "Still needs you: <id>" once for a job that has waited on you 1440 minutes
since its last update. It also pushes "Needs you again: <id>" once for a `pr-open` job whose
snooze ended in the last hour and that waits on you, in place of that hour's "Still needs you"
for the same job.

```mermaid
sequenceDiagram
  participant B as dashboard
  participant D as device
  participant W as Worker
  participant P as push service
  participant S as service worker
  B->>W: GET /api/push/key
  W-->>B: 200 {"key": public key}
  B->>W: PUT /api/push/subscriptions
  W-->>B: 204, push/sha256(endpoint).json
  D->>W: PUT /api/board with If-Match
  W-->>D: 200 ETag (unchanged)
  W->>P: POST aes128gcm body, vapid Authorization
  P-->>S: push event
  S->>S: showNotification
```

- Only a `user` principal reaches `/api/push/*`. A service token gets 404, and so does the
  key route when the secret is absent.
- An endpoint must be `https:` on an allowed push service host, at most 1024 characters.
  The Worker never fetches any other URL a person supplies. One instance holds at most 20
  subscriptions, and a record holds the endpoint, its two keys and a timestamp.
- The diff runs only when the write's `If-Match` equals the stored board's ETag, so the
  stored board is the true prior version. `ctx.waitUntil` carries the sends, and a push
  service 404 or 410 deletes that record.
- Payloads carry the job id and title only, encrypted per RFC 8291 and signed with an ES256
  VAPID JWT per RFC 8292. A notification's tag matches the in-tab one, so a job shows once.

## Draft preservation

The dashboard keeps draft state in browser-local records keyed
`factory-project`, `factory-project-draft:<slug>`,
`factory-project-draft:<slug>:<name>` and `factory-project-document-draft:<slug>:<name>`,
with the original schemas (`{version,baseText,baseEtag,draftText}` and the
document variant with `blocked`). A missing observed baseline persists `blocked`
immediately; only an explicit validated Load latest replacement changes a
blocked base. Failed, denied, lost-response and polling races never clear a
block. The draft state machine, recovery copy and per-resource completion guards
are asserted in the browser and VM suites.

Pipeline settings keep one tab-scoped record per scope in `sessionStorage` at `factory-pipeline-draft:<scope>`, shaped `{format,scope,base,baseEtag,version,draft,conflict}`. A malformed record is never submitted, and only Load latest clears it.

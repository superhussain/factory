# Dashboard tour

This page walks through every dashboard view with a made-up job, `051-sample-retry`, "Retry the sample upload", which waits on you with the question "Pick a retry limit".

## Before you start

- You need a deployed instance and an Access login. See [getting-started.md](getting-started.md).
- The example job is made up. Your board shows your own jobs.

## The board

![The board with jobs in each column](screenshots/board.png)

- The columns are `backlog`, `idea`, `spec`, `build`, `review`, `approve`, `needs you`, `pr-open`, `merged` and `closed`.
- Needs you collects every job that waits on you, whatever its stage. `051-sample-retry` sits there.
- A Needs you card shows five dots for spec, build, review, approve and pr-open, with the stage it paused in filled red. `051-sample-retry` fills the second dot.
- Starred jobs carry a "Starred" chip.
- Click a card to open its job panel.

## The job panel

- The tabs are `idea`, `spec`, `build`, `pre-review`, `security`, `ux`, `ui`, `code`, `grounding`, `rework <n>`, `decision`, `needs`, `answers`, `scratchpad` and `audit`.
- Each reviewer and grounding has one tab with a `Round N` section per round, oldest first.
- `pre-review` shows the base branch's checks. Its chip reads `FAIL`, `PASS` or `NONE` from the file's first line. Review, grounding and decision tabs carry a chip from their newest first line too.
- A page with an HTML file beside it opens on that file. Page and Markdown switch views, and Expand fills the window. A review or grounding tab opens on its newest round's HTML file, with a Round N button for each round that has one, newest first. A tab with no HTML file shows only markdown. Escape collapses an expanded page, even from inside the page. In a filled criteria filter, the first Escape clears it. A page can show PNG, JPEG, GIF and WebP images from its own job folder, and loads nothing else.
- The Star button stars the job. Stars stay in this browser.
- Babysit PR sits in the header and in the Job actions menu. It shows only for a `pr-open` job with a PR that is not paused, closing or a batch rider. It asks you to confirm. Then it sets the note `babysitting PR #<n>`, clears needs and escalation, and prioritizes pickup.
- Open the Job actions menu with `A` or `.`.

## New idea

![The New idea dialog](screenshots/idea-entry.png)

- The first line becomes the title. An idea holds 4000 characters at most.
- On a Mac, Cmd+Enter adds the idea. Other systems use the Add button.
- Attach up to 4 images by paste or Add files. Images can be PNG, JPEG or WebP, 5 MiB each.
- Attach up to 4 files: PDF up to 10 MiB, CSV or text up to 1 MiB, MP4 or WebM up to 25 MiB.

![An idea with an image attached](screenshots/idea-attachment.png)

- A thumbnail, a gallery image or an image in a job page opens the image viewer.
- In the viewer, use Previous, Next or the arrow keys. Close it with Close or a click on the backdrop.

## Inbox and the W key

Route `#/inbox`, key `I`.

![The Inbox with a question row](screenshots/inbox.png)

- Rows are ranked Question, Escalated PR, Needs recovery, Red flag, Pipeline proposal, then Backlog decision.
- Within a rank, prioritized jobs come first, then the oldest.
- `051-sample-retry` shows under Question. You can answer "Pick a retry limit" in its row.
- A Pipeline proposal row is a retro stage-note edit to all projects or an unlisted project. Show the note compares Now and Proposed. Approve saves it as the next pipeline version; Deny drops it.
- A file Pipeline proposal is a retro edit to an unlisted project's `project.md`, `notes.md`, `decisions.md` or `runbook.md`. Its meta names the project and file. Show the change opens with `In <file>`, the lines around the match with the match marked, then Find and Replace with. For `notes.md` that is `In notes.md`. When the edit can change the project's threat model, a red line in the row says so. Approve saves the next version of that file, which Restore undoes in Settings, Projects; Deny leaves the file unchanged.
- A Red flag row is an unacknowledged high-severity flagged call. Acknowledge clears it here and on Retros. Open job opens the job. A job that has left the board shows Archived instead.
- Left and Right arrows move between rows, skipping Pipeline proposal and Red flag rows.
- Escalated PR rows offer "Babysit PR #<n>".
- Review-only PR rows also offer "Snooze…". Pick 1 day, 1 week, 1 month or type a time, and the PR waits in PR open with a "Snoozed until" chip until then. The drawer and card menus offer Snooze… too, and Unsnooze on a snoozed PR.
- `W` opens the next job waiting on you, oldest update first. There is no button for it. Use the key.
- Question, Escalated PR, Needs recovery and Backlog decision chips each carry an icon.

## Notifications

Route `#/notifications`.

![The Notifications page](screenshots/notifications.png)

- The bell menu in the header shows the latest 8 notifications, with See all.
- See all opens the page. It filters All, Backlog, Needs you, Spec ready, PR open and Merged, 20 per page.
- Spec ready and backlog rows are only those this browser saw, the last 50.

## Retros and Red flags

Route `#/retros`, key `R`.

![Retros with the Red flags list](screenshots/retros-red-flags.png)

- Red flags lists flagged tool calls, newest first, 10 per page. Each host redacts the targets.
- Acknowledge or Unacknowledge a row. Show acknowledged reveals the hidden rows.
- Make an idea opens New idea, prefilled with the flag, target, job, host and agent.
- A Backlog decision link appears when one exists.
- Pacing sits above Cost per merged PR. Its cards show merged PRs this week so far against the average of the previous 7 weeks, tokens per merged PR, and the reverted share.
- Three charts show merged PRs per week, with the average as a dashed line, tokens per merged PR per week, and the median cycle time per week. Cycle time runs from a job's first claim to the board recording its merge. Each bar and point shows its value, and hovering shows its week. Under each line chart, a note gives the latest week in full, such as the PR count behind a median. Tokens read in thousands, so 400k is 400,000.
- A bar under each project's weekly token line fills to its share, up to 100%.

![Pacing on Retros](screenshots/retros-spend.png)

- Findings over time sits above Retro runs. Each bar is one retro run, oldest on the left, stacked by finding category. Its height is the run's estimated tokens, each finding's count times its cost.
- Select a bar to open that run. Its label reads the total, sessions, rejected count and each category's tokens.
- On a phone with many runs, the bars scroll sideways and open on the newest run. A line above them reads "Scroll left for older runs, back to Nov 1." until you scroll back to the oldest run.

![Findings over time on Retros](screenshots/retros-findings.png)

- A section nav on the left jumps to Pacing, Cost per merged PR, Findings over time, Retro runs or Red flags. Each section heading folds its section, and the browser remembers the fold. Red flags sits last and shows its open count beside the heading.

## Jump to job

- Open it with `J`, `/`, Cmd+K or Ctrl+K.
- It searches jobs. Type `051` to find `051-sample-retry`.
- It also runs the commands New idea, Retros and Inbox.

## Keyboard shortcuts

The same list sits in Settings, Reference.

| Key | What it does |
| --- | --- |
| J or / | Open the jumper |
| ⌘K or Ctrl+K | Open the jumper |
| N | New idea |
| P | Select project |
| S | Open Settings |
| H | Back to the board from a job, a backlog item, Settings, Retros or the Inbox |
| R | Open Retros |
| I | Open the Inbox |
| W | Open the next job waiting on you |
| A or . | Open the jumper with actions for the hovered or focused job card, or the open job |
| B | Open the first backlog item from the board |
| A or D | Approve or deny the open backlog item |
| Right or Left arrow | Move between cards and job pages |
| Right or Left arrow in the Inbox | Move between Inbox rows, with the open one beside the list |

Keys do nothing while a dialog is open or a text field has focus.

## On a phone

![The board on a phone](screenshots/board-phone.png)

At 760 px wide or less:

- The board shows one column at a time.
- The job panel fills the width. Swipe left or right to move between tabs.
- Settings sections sit in a row that scrolls sideways.
- Touch targets are 44 px.
- Display, Install app adds the dashboard to the home screen where the browser allows.
- An expanded column with no cards says "Nothing here".

## Settings

Route `#/settings/projects`, key `S`. Each section has its own route, such as `#/settings/hosts`.

### Projects

Route `#/settings/projects`.

![Project settings](screenshots/project-settings.png)

- Edit the shared project file and its `notes.md`, `decisions.md` and `runbook.md`.
- Each file keeps a history. Pickup can be set per project.

### Pipeline

Route `#/settings/pipeline`.

![Pipeline settings](screenshots/settings-pipeline.png)

- Scope, Merge, Review rounds and the Spec approval gate.
- Automatic pickup hosts, Backlog triage, Batch follow-ups, Archive old jobs and Tracer.
- Stage notes for Spec, Build, Review, Approve and Babysit.

### Hosts

Route `#/settings/hosts`.

![Hosts settings](screenshots/settings-hosts.png)

- Add host, pair it with a one-time code, then Confirm.
- Retire a host, or issue a New code.
- Only active hosts pick up work.
- A green dot before the name means the host checked in recently. A grey dot means it is offline or has not checked in yet.

### Display

Route `#/settings/display`.

![Display settings](screenshots/settings-display.png)

- Theme, Density, Refresh without live updates and Show jobs from.
- Starred jobs: float, only or off.
- Board columns, Card details, Job panel links and New idea project.
- Reset and Install app.
- These settings are saved in this browser only.

![The board in the dark theme](screenshots/board-dark.png)

### Notifications

Route `#/settings/notifications`.

![Notifications settings](screenshots/settings-notifications.png)

- A browser notification when a job needs you.
- A reminder after 1 hour, 4 hours or 1 day.
- Push when the dashboard is closed. This needs `FACTORY_VAPID_KEY`.
- Sounds, and a list of toasts and sounds per event.

### Scheduler

Route `#/settings/scheduler`.

- Agent or Human setup for the 5-minute `factory pickup` timer.
- Snippets for cron, launchd and Task Scheduler.

### Reference

Route `#/settings/reference`.

- Read only.
- Security floors, the gate catalog, the effective pipeline by project, instance links and the keyboard shortcuts.

## Related

- [getting-started.md](getting-started.md): install and first login
- [configuration.md](configuration.md): config layers and browser settings
- [cloudflare.md](cloudflare.md): instance setup and push notifications

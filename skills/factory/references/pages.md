# HTML pages

Build every whole HTML page from `references/page.html` beside this file. Copy it, keep the sections the page needs, and replace the made-up job `042-queue-batching` with the job's own content. Use `walkthrough.html` for a stepper and `page.html` for a page that reads top to bottom.

## Components

Each component is one `<section id="<name>" data-kit="<name>">` with an `<h2>`, in this order. `nav` is a `<nav>`. Names are fixed.

| # | `data-kit` | Shows | Markup | JS |
| --- | --- | --- | --- | --- |
| 1 | `nav` | job id, page name, links to every section | `<nav data-kit="nav" class="kit-nav">`, sticky, one `<a href="#<id>">` per section | none |
| 2 | `summary` | three lines: what changes, why, status and next step | `<ol class="kit-summary">` of 3 `<li>`, 120 words at most | none |
| 3 | `chips` | stage, verdict, tier | `.chip` spans with `hg`, `hb`, `hw`, `ha` | none |
| 4 | `kpis` | 3 to 5 numbers | `.kit-kpis` row of `.kpi` with `<b>` value and `<span>` label, `measured` or `made up` in the label | none |
| 5 | `before-after` | one state change | `.pair` of two `.card`, `Before` and `After` | none |
| 6 | `flow` | Today and Proposed flow | one `svg.v` per variant in `<figure data-variant="today\|proposed">` with a `<figcaption>`, buttons in `.kit-toggle` | toggle |
| 7 | `ui-state` | a screen region in Default, Loading, Error | one `svg.v` per state in `<figure data-variant="default\|loading\|error">`, numbered callouts | toggle |
| 8 | `lanes` | affected areas | `.kit-lanes` grid, one row per area: name, `changed` or `none`, one-line change | none |
| 9 | `matrix` | criteria by task coverage | `<table class="kit-matrix">`, rows criteria, columns tasks, cell `covered` or empty | none |
| 10 | `criteria` | criteria with status and a bar chart | `#kit-filter` search input, `<table>`, then `.kit-bars` of `pass`, `fail`, `pending` bars sized by inline `width:%` | filter |
| 11 | `risks` | risk cards | `.kit-risks` grid of `.risk-card`: title, impact word, mitigation | none |
| 12 | `roadmap` | sub-jobs and their depends edges | one `svg.v` | none |
| 13 | `evidence` | logs and command output | `<details>` with `<summary>` and escaped `<pre><code>` | none |
| 14 | `diff` | a short code change | `<pre class="kit-diff">` with `<span class="add">` and `<span class="del">` lines, escaped | none |

## Required sections

| Page | Always | When it applies |
| --- | --- | --- |
| spec | `nav`, `summary`, `chips`, `flow`, `lanes`, `criteria`, `matrix`, `risks` | `before-after`, `ui-state` for a visible change; `roadmap` with Sub-jobs |
| build | `nav`, `summary`, `chips`, `kpis`, `criteria`, `evidence` | `before-after` for a visible change; `diff` |
| review | `nav`, `summary`, `chips`, `risks`, `evidence` | `diff` when a finding sits on code |
| grounding | `nav`, `summary`, `chips`, `criteria`, `evidence` | none |
| decision | `nav`, `summary`, `chips`, `kpis`, `risks` | none |

## Rules

1. Static markup. JS only toggles, filters, sets the theme and posts the close message.
2. No Mermaid. No vendored, CDN or `src=` scripts. No `<link>`, `@import`, `@font-face` or `http` anywhere.
3. No section built from a data array. No content hidden behind tabs. Every section reads with JS off.
4. Diagram nodes fit their labels. Wide diagrams scroll inside `.kit-scroll` at 390 px.
5. Arrowhead defs live only in `#kit-defs`. Every arrow uses `marker-end="url(#kit-ah)"`.
6. HTML-escape code, diffs and logs: `&amp;`, `&lt;`, `&gt;`.
7. Synthetic or code-level values only. Mark the running example made up and each measured number measured.
8. One color meaning, the classes in `visuals.md` Colors.
9. Under 1 MiB, the Worker's cap. The shell itself stays under 80,000 bytes.
10. Delete sections the page table does not require and that do not apply. Keep `nav` links in step.
11. Keep the `<style>` and `<script>` blocks as copied.

## Security floor

- No network. The page loads nothing from outside the file, and the Worker's sandbox CSP blocks every request.
- Escaped code. Code, diffs and logs go in as escaped text, never as markup.
- Synthetic data. No secrets, tokens, private hostnames or user data.
- 1 MiB. The Worker refuses a larger page.

## Close message

The dashboard shows a page in a sandboxed frame. A key pressed inside the frame never reaches the dashboard, so the page's script posts one message on Escape:

```js
addEventListener('keydown', (e) => { if (e.key === 'Escape' && !e.defaultPrevented && parent !== window) parent.postMessage({ type: 'factory-page-close', v: 1 }, '*'); });
```

- The dashboard collapses the expanded box whose frame sent it, and focuses Expand. A message from any other window is ignored.
- The message carries no data, so `'*'` is safe. `walkthrough.html` posts the same message.
- A control that uses Escape calls `preventDefault()`, so the page stays open. In a filled `#kit-filter` the first Escape clears it, and the next one collapses the page.

## Theme

The dashboard passes its Display theme in the frame hash, such as `#theme=dark`. `applyTheme` acts only on a hash that names `theme`, so a nav link such as `#criteria` keeps the theme. `page.html` and `walkthrough.html` share one `applyTheme`, and `page_shell` checks they match.

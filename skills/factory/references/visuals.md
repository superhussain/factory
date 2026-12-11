# Walkthrough visuals

Build every interactive walkthrough from `references/walkthrough.html` beside this file. It is the page kit. Copy it, keep the components your role lists below, delete the rest, and replace every sample fact with your page's facts. The sample content describes factory job 2899's spec. Find each component by its `<!-- kit:<name> -->` comment and keep those comments. Tokens live in the first style block. Keep one running example and one color meaning across the walkthrough and its markdown page.

## Colors

| Token or class | Means |
| --- | --- |
| `--accent`, `chip acc`, `node new`, `edge key` | the running example or the new path |
| `--ok`, `chip ok` | added or kept |
| `--risk`, `chip risk` | dropped, refused or broken |
| `--warn`, `chip warn` | a risk or a sign-off item |
| `node static chg` | a changed area |
| `node static none`, `edge dash` | an unchanged area |

## Components

Pages: S = spec, B = build, R = review or decision.

- **header** (S, B, R). Title, one-sentence lede, chips for status, gate, next step, tier. Max 6 chips, 60 characters each. Chips wrap, so long text is safe.
- **summary** (S, B, R). "In three lines": what, why, what stays. One sentence each, 25 words max.
- **kpis** (S, B). 3 to 6 numbers, a 4-character value and a label of 8 words max. Only facts from the source.
- **before-after** (S). Two wireframe panes plus a 3-row table. Use only when the UI or output changes. Max 5 wireframe blocks per pane.
- **flow** (S). Today and Proposed toggle. Max 8 nodes per chain, labels 24 characters max. Size each box as 7.2 px per character plus 28. Highlight the new path with `node new` and `edge key`. Put edge labels above the line, in a gap of at least 12 px per label character. Leave 40 px or more between boxes.
- **ui-states** (S). One mock plus checklist per state, 2 to 4 states. Each checklist has 4 to 8 rows of present or absent.
- **lanes** (S, B). Affected areas. 3 to 8 rows, change text 48 characters max. Changed rows blue, unchanged rows dashed.
- **matrix** (S, B). Criteria by task. 4 to 14 rows, 3 to 8 columns. Row labels are truncated at 240 px, so put the full text in `title`. Every row needs a dot.
- **criteria** (S, B, R). Filterable table, 3 to 8 filters. One command per row. Pair it with **bar-chart**, 2 to 8 bars.
- **risks** (S, B, R). Exactly four cards in a 2x2 grid. Tag colors: warn, risk, ok. Each card is 30 words max. Put extra risks in a note below.
- **roadmap** (S). Dependency graph, 3 to 8 nodes, labels 22 characters max, with a detail panel on click. Keep the plain dependency table under it.
- **nav** (S, B, R). Sticky section links, 5 to 9 links, 18 characters max.
- **mock** and **checklist** are the parts behind before-after and ui-states.

## By role

| Role | Components |
| --- | --- |
| Spec writer | header, summary, nav, flow with Today and Proposed, lanes, matrix, criteria, risks. Add before-after and ui-states when a person sees the change, and roadmap when the spec has Sub-jobs. |
| Builder | header, summary, kpis, nav, the spec walkthrough's flow, lanes and matrix with each built part marked `node new`, criteria with the results you measured, risks. |
| Reviewer and approver | Only when a finding is easier shown. header, summary, nav, then criteria or risks for the findings. Reuse the spec walkthrough's flow when the finding sits on it. |

## Rules

1. Ship static markup. JS only toggles, filters and selects. The page must read fully with JS off.
2. No Mermaid, no vendored scripts, no sections built at runtime from data arrays.
3. No content behind tabs. Toggles may show or hide a view, but every view's facts must also appear somewhere static or stacked.
4. Size SVG boxes to the text or shorten the label. Never let text overflow a node.
5. Put arrowhead defs in a hidden 0x0 svg, 8 px markers, `markerUnits="userSpaceOnUse"`. Edges are right-angle. Labels never sit on a line.
6. Wide diagrams scroll inside `.scroll` at 390 px. The page never scrolls sideways.
7. Chips and labels wrap or truncate with a `title`. Never run off screen.
8. Keep the CSP: no network, no storage, images only as `data:`. Stay under 1 MiB.
9. Theme follows `prefers-color-scheme`. `#theme=light|dark` sets `document.documentElement.dataset.theme`.
10. Use real buttons, `aria-pressed`, visible focus. Use text beside color.
11. Use only facts from the source. Keep the `kit:` comments when copying.
12. HTML-escape code and diff text: `&amp;`, `&lt;`, `&gt;`. Use synthetic or code-level values only.
13. Mark the running example as made up and every measured number as measured.
14. On Escape the page posts `{ type: 'factory-page-close', v: 1 }` to `parent`, as `walkthrough.html` does. Keep that listener. A control that handles Escape itself calls `preventDefault()`, so the page stays open.

## Markdown pages

The dashboard renders mermaid in strict mode, tables and images, and shows raw HTML
as plain text. Use the counterpart of the same component there.

| Component | Markdown counterpart |
| --- | --- |
| flow | mermaid `flowchart LR`, with `classDef ok` and `classDef bad` |
| before-after | a table with `Before` and `After` columns |
| ui-states | a PNG screenshot per state beside the page |
| lanes | the Affected areas table |
| matrix | the Tasks list's Criteria bullets |
| criteria | the Acceptance criteria table |
| risks | the Risks bullets |
| roadmap | the Sub-jobs list and its mermaid graph |

```mermaid
flowchart LR
  P[device push] --> W[Worker]
  W -.-> D[dashboard tab]
  classDef ok fill:#e3f4e6,stroke:#1d6b30
  classDef bad fill:#fbe6e4,stroke:#a3261b
  class W ok
  class D bad
```

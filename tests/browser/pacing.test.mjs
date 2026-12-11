// The Pacing section of the retros page. GET /api/spend is answered by request interception.
// Rows are the made-up 8-week running example for project sample.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture } from "../support/browser-server.mjs";

const row = (week, merged, tokens, judged = 0, reverted = 0, cycle = []) => ({
  project: "sample",
  week,
  merged_prs: merged,
  tokens,
  tokens_per_pr: merged ? Math.round(tokens / merged) : null,
  judged,
  reverted,
  reworked: 0,
  cycle_minutes: cycle,
});
const ROWS = [
  row("2026-11-16", 2, 800000, 2, 1, [365, 5635]),
  row("2026-11-09", 1, 300000),
  row("2026-11-02", 4, 1200000, 3, 0, [120, 300, 360, 3000]),
  row("2026-10-26", 2, 640000, 0, 0, [360, 600]),
  row("2026-10-19", 3, 1050000, 0, 0, [180, 420, 1500]),
  row("2026-10-12", 0, 120000),
  row("2026-10-05", 2, 700000, 0, 0, [240, 480]),
  row("2026-09-28", 1, 350000, 0, 0, [300]),
];
const WEEKS = [
  "2026-09-28",
  "2026-10-05",
  "2026-10-12",
  "2026-10-19",
  "2026-10-26",
  "2026-11-02",
  "2026-11-09",
  "2026-11-16",
];
const LOADED = "All projects, last 8 weeks, by the UTC Monday each job finished.";

async function withSpend(viewport, run) {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    const context = await browser.createBrowserContext();
    try {
      const page = await context.newPage();
      await page.setViewport({ ...viewport, deviceScaleFactor: 1 });
      const errors = [];
      page.on("pageerror", (error) => errors.push(String(error)));
      const answer = { status: 200, rows: ROWS };
      await page.setRequestInterception(true);
      page.on("request", (request) => {
        if (new URL(request.url()).pathname !== "/api/spend") return request.continue();
        if (answer.held) return answer.held.push(request);
        return request.respond({
          status: answer.status,
          contentType: "application/json",
          body: JSON.stringify({
            schema: "factory.spend/1",
            weeks: 8,
            rows: answer.rows,
            week: "2026-11-16",
            expected: [],
          }),
        });
      });
      const open = async (text) => {
        if (page.url().endsWith("#/retros")) await page.reload({ waitUntil: "domcontentloaded" });
        else await page.goto(origin + "/#/retros", { waitUntil: "domcontentloaded" });
        await page.waitForFunction(
          (want) => document.getElementById("pacing-status").textContent.startsWith(want),
          {},
          text,
        );
      };
      await run({ page, answer, open });
      assert.deepEqual(errors, [], "no page errors");
    } finally {
      await context.close();
    }
  });
}

test(
  "the retros page shows pacing cards and charts, and its loading, empty and failed copy",
  { timeout: 120000 },
  async () => {
    await withSpend({ width: 1440, height: 900 }, async ({ page, answer, open }) => {
      await open("All projects");
      const shown = await page.$eval("#pacing", (section) => ({
        previous: section.previousElementSibling.id,
        next: section.nextElementSibling.id,
        heading: section.querySelector("h3").textContent,
        status: section.querySelector("#pacing-status").textContent,
        cards: [...section.querySelectorAll("#pacing-cards > div.pacing-card")].map((card) =>
          [...card.children].map((p) => [p.className, p.textContent]),
        ),
        chip: section.querySelector(".pacing-card-value .chip.pacing-pace").className,
      }));
      assert.equal(shown.previous, "audit-flags");
      assert.equal(shown.next, "spend");
      assert.equal(shown.heading, "Pacing");
      assert.equal(shown.status, LOADED);
      assert.deepEqual(shown.cards, [
        [
          ["pacing-card-label", "This week so far"],
          ["pacing-card-value", "2 Above average"],
          ["pacing-card-note", "Merged PRs, week of Nov 16"],
        ],
        [
          ["pacing-card-label", "Weekly average"],
          ["pacing-card-value", "1.9"],
          ["pacing-card-note", "Merged PRs, previous 7 weeks"],
        ],
        [
          ["pacing-card-label", "Tokens per merged PR"],
          ["pacing-card-value", "400,000"],
          ["pacing-card-note", "8-week median 350,000"],
        ],
        [
          ["pacing-card-label", "Reverted"],
          ["pacing-card-value", "20%"],
          ["pacing-card-note", "1 of 5 judged PRs, 8 weeks"],
        ],
      ]);
      assert.equal(shown.chip, "chip pacing-pace is-above");

      const boxes = await page.$$eval("#pacing-charts svg", (svgs) =>
        svgs.map((svg) => svg.getBoundingClientRect()).map((r) => ({ width: r.width, top: r.top })),
      );
      assert.equal(boxes.length, 3);
      assert.ok(
        boxes.every((b) => b.width >= 320),
        JSON.stringify(boxes),
      );
      assert.ok(boxes[2].top > boxes[0].top, JSON.stringify(boxes));

      const bars = await page.$eval("#pacing-merged-chart", (figure) => ({
        caption: figure.querySelector("figcaption").textContent,
        label: figure.querySelector("svg").getAttribute("aria-label"),
        role: figure.querySelector("svg").getAttribute("role"),
        bars: [...figure.querySelectorAll("rect.pacing-bar")].map((rect) => [
          rect.dataset.week,
          rect.dataset.value,
          rect.classList.contains("is-current"),
          rect.querySelector("title").textContent,
        ]),
        averages: figure.querySelectorAll("line.pacing-average").length,
      }));
      assert.equal(bars.caption, "Merged PRs per week");
      assert.equal(bars.role, "img");
      assert.equal(bars.label, "Merged PRs per week, last 8 weeks: 1, 2, 0, 3, 2, 4, 1, 2");
      const merged = [1, 2, 0, 3, 2, 4, 1, 2];
      assert.deepEqual(
        bars.bars,
        WEEKS.map((week, i) => [
          week,
          String(merged[i]),
          i === 7,
          `Week of ${week}: ${merged[i]} merged PR${merged[i] === 1 ? "" : "s"}`,
        ]),
      );
      assert.equal(bars.averages, 1);

      const cost = await page.$eval("#pacing-cost-chart", (figure) => ({
        caption: figure.querySelector("figcaption").textContent,
        label: figure.querySelector("svg").getAttribute("aria-label"),
        points: [...figure.querySelectorAll("circle.pacing-point")].map((c) => [
          c.dataset.week,
          c.querySelector("title").textContent,
        ]),
        moves: figure.querySelector("path.pacing-line").getAttribute("d").match(/M/g).length,
      }));
      assert.equal(cost.caption, "Tokens per merged PR");
      assert.equal(
        cost.label,
        "Tokens per merged PR per week, last 8 weeks: 350,000, 350,000, none merged, 350,000, 320,000, 300,000, 300,000, 400,000",
      );
      assert.equal(cost.points.length, 7);
      assert.deepEqual(cost.points.at(-1), [
        "2026-11-16",
        "Week of 2026-11-16: 400,000 tokens per merged PR",
      ]);
      assert.equal(cost.moves, 2);

      const cycle = await page.$eval("#pacing-cycle-chart", (figure) => ({
        caption: figure.querySelector("figcaption").textContent,
        label: figure.querySelector("svg").getAttribute("aria-label"),
        points: [...figure.querySelectorAll("circle.pacing-point")].map((c) => [
          c.dataset.week,
          c.querySelector("title").textContent,
        ]),
        moves: figure.querySelector("path.pacing-line").getAttribute("d").match(/M/g).length,
      }));
      assert.equal(cycle.caption, "Median cycle time");
      assert.equal(
        cycle.label,
        "Median cycle time per week, last 8 weeks: 5.0 h, 6.0 h, none recorded, 7.0 h, 8.0 h, 5.5 h, none recorded, 2.1 d",
      );
      assert.equal(cycle.points.length, 6);
      assert.deepEqual(cycle.points.at(-1), [
        "2026-11-16",
        "Week of 2026-11-16: median 2.1 d from start to merge, 2 PRs",
      ]);
      assert.equal(cycle.moves, 3);
      assert.deepEqual(
        await page.$$eval("#pacing-charts > *", (charts) => charts.map((c) => c.id)),
        ["pacing-merged-chart", "pacing-cost-chart", "pacing-cycle-chart"],
      );

      answer.rows = ROWS.map(({ cycle_minutes: _cycle, ...rest }) => rest);
      await open("All projects");
      const unrecorded = await page.$eval("#pacing-cycle-chart", (figure) => ({
        points: figure.querySelectorAll("circle.pacing-point").length,
        label: figure.querySelector("svg").getAttribute("aria-label"),
      }));
      assert.equal(unrecorded.points, 0);
      assert.equal(unrecorded.label.match(/none recorded/g).length, 8);

      answer.rows = [ROWS[0], ROWS[1]];
      await open("All projects");
      const sparse = await page.$$eval("#pacing-merged-chart rect.pacing-bar", (rects) =>
        rects.map((rect) => rect.dataset.value),
      );
      assert.equal(sparse.length, 8);
      assert.equal(sparse.filter((v) => v === "0").length, 6);

      const emptied = () =>
        page.evaluate(() => [
          document.getElementById("pacing-status").textContent,
          document.getElementById("pacing-cards").children.length,
          document.getElementById("pacing-charts").children.length,
        ]);
      answer.held = [];
      await open("Loading");
      assert.deepEqual(await emptied(), ["Loading pacing…", 0, 0]);
      await answer.held[0].respond({ status: 500 });
      answer.held = null;

      answer.rows = [];
      await open("No merged");
      assert.deepEqual(await emptied(), ["No merged or closed jobs in the last 8 weeks.", 0, 0]);

      answer.status = 500;
      await open("Could not");
      assert.deepEqual(await emptied(), ["Could not load pacing. Reload to try again.", 0, 0]);
    });
  },
);

test("the pacing section fits a phone without sideways scroll", { timeout: 120000 }, async () => {
  await withSpend({ width: 390, height: 844 }, async ({ page, open }) => {
    await open("All projects");
    const fits = await page.$eval("#pacing", (s) => s.scrollWidth <= s.clientWidth);
    assert.equal(fits, true);
  });
});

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
const LABELS = ["Sep 28", "Oct 5", "12", "19", "26", "Nov 2", "9", "16"];
const DATES = ["Sep 28", "Oct 5", "Oct 12", "Oct 19", "Oct 26", "Nov 2", "Nov 9", "Nov 16"];

// Every Pacing SVG scales by width only, its labels compute 12px, and no two labels in one
// chart overlap.
async function assertLabels(page) {
  const charts = await page.$$eval("svg.pacing-svg", (svgs) =>
    svgs.map((svg) => ({
      viewBox: svg.getAttribute("viewBox"),
      labels: [...svg.querySelectorAll("text.pacing-label")].map((text) => {
        const box = text.getBoundingClientRect();
        return {
          text: text.textContent,
          size: getComputedStyle(text).fontSize,
          left: box.left,
          right: box.right,
        };
      }),
    })),
  );
  assert.equal(charts.length, 3);
  for (const chart of charts) {
    assert.equal(chart.viewBox, null);
    assert.deepEqual(
      chart.labels.map((label) => label.text),
      LABELS,
    );
    assert.deepEqual(
      chart.labels.map((label) => label.size),
      LABELS.map(() => "12px"),
    );
    const boxes = chart.labels.toSorted((a, b) => a.left - b.left);
    for (let i = 1; i < boxes.length; i++)
      assert.ok(
        boxes[i - 1].right <= boxes[i].left,
        `${boxes[i - 1].text} overlaps ${boxes[i].text}`,
      );
  }
}

// Shown value labels in one chart never intersect, and the current week's value always shows.
async function assertValues(page) {
  const charts = await page.$$eval("svg.pacing-svg", (svgs) =>
    svgs.map((svg) =>
      [...svg.querySelectorAll("text.pacing-value")].map((text) => {
        const box = text.getBoundingClientRect();
        return {
          text: text.textContent,
          thinned: text.classList.contains("is-thinned"),
          left: box.left,
          right: box.right,
          top: box.top,
          bottom: box.bottom,
        };
      }),
    ),
  );
  for (const values of charts) {
    if (!values.length) continue;
    assert.equal(values.at(-1).thinned, false, `${values.at(-1).text} is hidden`);
    const shown = values.filter((value) => !value.thinned);
    for (let i = 0; i < shown.length; i++)
      for (let j = i + 1; j < shown.length; j++) {
        const [a, b] = [shown[i], shown[j]];
        assert.ok(
          a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top,
          `${a.text} overlaps ${b.text}`,
        );
      }
  }
}

const fitted = (page) =>
  page.waitForFunction(() =>
    [...document.querySelectorAll("svg.pacing-svg")].every(
      (svg) => svg.dataset.fitWidth === String(Math.round(svg.getBoundingClientRect().width)),
    ),
  );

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
        if (answer.held) {
          answer.held.push(request);
          answer.onHeld?.();
          return;
        }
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
      await fitted(page);
      const shown = await page.$eval("#pacing", (section) => ({
        previous: section.previousElementSibling?.id ?? null,
        next: section.nextElementSibling.id,
        heading: section.querySelector("h3").textContent,
        status: section.querySelector("#pacing-status").textContent,
        cards: [...section.querySelectorAll("#pacing-cards > div.pacing-card")].map((card) =>
          [...card.children].map((p) => [p.className, p.textContent]),
        ),
        chip: section.querySelector(".pacing-card-value .chip.pacing-pace").className,
      }));
      assert.equal(shown.previous, null);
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
      const gridWidth = await page.$eval(
        "#pacing-charts",
        (grid) => grid.getBoundingClientRect().width,
      );
      assert.equal(Math.round(boxes[2].width), Math.round(gridWidth));
      await page.$eval("#pacing-charts", (grid) => (grid.style.width = "1000px"));
      const wide = await page.$$eval("#pacing-charts svg", (svgs) =>
        svgs.map((svg) => svg.getBoundingClientRect().top),
      );
      assert.equal(new Set(wide).size, 1, JSON.stringify(wide));
      await page.$eval("#pacing-charts", (grid) => (grid.style.width = ""));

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
          `Week of ${DATES[i]}: ${merged[i]} merged PR${merged[i] === 1 ? "" : "s"}`,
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
        segments: figure.querySelectorAll("line.pacing-line").length,
        values: [...figure.querySelectorAll("text.pacing-value")].map((text) => text.textContent),
        note: figure.querySelector("p.pacing-chart-note")?.textContent,
      }));
      assert.equal(cost.caption, "Tokens per merged PR");
      assert.equal(
        cost.label,
        "Tokens per merged PR per week, last 8 weeks: 350,000, 350,000, none merged, 350,000, 320,000, 300,000, 300,000, 400,000",
      );
      assert.equal(cost.points.length, 7);
      assert.deepEqual(cost.points.at(-1), [
        "2026-11-16",
        "Week of Nov 16: 400,000 tokens per merged PR",
      ]);
      assert.equal(cost.segments, 5);
      assert.deepEqual(cost.values, ["350k", "350k", "350k", "320k", "300k", "300k", "400k"]);
      assert.equal(cost.note, "Week of Nov 16: 400,000 tokens per merged PR");
      await assertLabels(page);

      const cycle = await page.$eval("#pacing-cycle-chart", (figure) => ({
        caption: figure.querySelector("figcaption").textContent,
        label: figure.querySelector("svg").getAttribute("aria-label"),
        points: [...figure.querySelectorAll("circle.pacing-point")].map((c) => [
          c.dataset.week,
          c.querySelector("title").textContent,
        ]),
        segments: figure.querySelectorAll("line.pacing-line").length,
        values: [...figure.querySelectorAll("text.pacing-value")].map((text) => text.textContent),
        note: figure.querySelector("p.pacing-chart-note")?.textContent,
      }));
      assert.equal(cycle.caption, "Median cycle time");
      assert.equal(
        cycle.label,
        "Median cycle time per week, last 8 weeks: 5.0 h, 6.0 h, none recorded, 7.0 h, 8.0 h, 5.5 h, none recorded, 2.1 d",
      );
      assert.equal(cycle.points.length, 6);
      assert.deepEqual(cycle.points.at(-1), [
        "2026-11-16",
        "Week of Nov 16: median 2.1 d from start to merge, 2 PRs",
      ]);
      assert.equal(cycle.segments, 3);
      assert.deepEqual(cycle.values, ["5.0 h", "6.0 h", "7.0 h", "8.0 h", "5.5 h", "2.1 d"]);
      assert.equal(cycle.note, "Week of Nov 16: median 2.1 d from start to merge, 2 PRs");
      assert.equal(
        await page.$$eval("#pacing-merged-chart p.pacing-chart-note", (notes) => notes.length),
        0,
      );
      assert.deepEqual(
        await page.$$eval("#pacing-charts > *", (charts) => charts.map((c) => c.id)),
        ["pacing-merged-chart", "pacing-cost-chart", "pacing-cycle-chart"],
      );

      answer.rows = ROWS.map(({ cycle_minutes: _cycle, ...rest }) => rest);
      await open("All projects");
      const unrecorded = await page.$eval("#pacing-cycle-chart", (figure) => ({
        points: figure.querySelectorAll("circle.pacing-point").length,
        label: figure.querySelector("svg").getAttribute("aria-label"),
        note: figure.querySelector("p.pacing-chart-note")?.textContent,
      }));
      assert.equal(unrecorded.points, 0);
      assert.equal(unrecorded.label.match(/none recorded/g).length, 8);
      assert.equal(unrecorded.note, "Week of Nov 16: none recorded");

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
      const arrived = new Promise((resolve) => {
        answer.onHeld = resolve;
      });
      await open("Loading");
      await arrived;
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
    await fitted(page);
    const fits = await page.$eval("#pacing", (s) => s.scrollWidth <= s.clientWidth);
    assert.equal(fits, true);
    await assertLabels(page);
    await assertValues(page);
  });
});

const firstLabels = (page) =>
  page.$$eval("text.pacing-label.is-first", (texts) =>
    texts.map((text) => ({
      edge: text.classList.contains("is-edge"),
      anchor: getComputedStyle(text).textAnchor,
    })),
  );

test("pacing week labels and values do not overlap at 900 px", { timeout: 120000 }, async () => {
  await withSpend({ width: 900, height: 900 }, async ({ page, open }) => {
    await open("All projects");
    await fitted(page);
    await assertLabels(page);
    await assertValues(page);
    const first = await firstLabels(page);
    assert.equal(first.length, 3);
    assert.deepEqual(
      first,
      first.map(() => ({ edge: false, anchor: "middle" })),
    );
  });
});

test("pacing fits a 200 px chart", { timeout: 120000 }, async () => {
  await withSpend({ width: 390, height: 844 }, async ({ page, open }) => {
    await open("All projects");
    await page.evaluate(() => {
      document.getElementById("pacing-charts").style.width = "200px";
    });
    await fitted(page);
    await assertValues(page);
    const thinned = await page.$$eval(
      "#pacing-cycle-chart text.pacing-value.is-thinned",
      (texts) => texts.length,
    );
    assert.ok(thinned >= 1, `thinned ${thinned}`);
    const first = await firstLabels(page);
    assert.equal(first.length, 3);
    assert.ok(
      first.every((label) => label.edge),
      JSON.stringify(first),
    );
  });
});

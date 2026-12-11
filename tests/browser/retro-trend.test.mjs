// Findings over time on the retros page. GET /api/retros is answered by request interception.
// RUNS are the made-up three-run running example, newest first as the Worker returns them.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture } from "../support/browser-server.mjs";

const retroRun = (run, from, to, sessions, rejected, findings) => ({
  schema: "factory.retro-run/1",
  run,
  host: "mac",
  from,
  to,
  sessions,
  rejected,
  findings: findings.map(([category, count, cost], i) => ({
    rank: i + 1,
    title: `Synthetic ${category} finding`,
    category,
    count,
    cost,
    project: "sample",
    root_cause: "A synthetic root cause.",
    fix: "A synthetic fix.",
    cards: [],
  })),
  cards: [],
});
const RUNS = [
  retroRun("20261112T090000Z-a1b2c3", "2026-11-05", "2026-11-11", 40, 0, [
    ["tool-economy", 253, 250],
    ["navigation", 20, 1000],
  ]),
  retroRun("20261111T090000Z-b2c3d4", "2026-11-04", "2026-11-10", 36, 2, [
    ["steering", 10, 3000],
    ["tool-economy", 100, 250],
    ["permissions", 5, 2000],
  ]),
  retroRun("20261110T090000Z-c3d4e5", "2026-11-03", "2026-11-09", 1, 1, [
    ["tool-economy", 200, 250],
    ["reviewer-rules", 4, 5000],
  ]),
];
const LOADED =
  "Estimated tokens per retro run: each finding's count times its cost, stacked by category. Oldest run on the left. Select a bar to open its run.";
const CATEGORIES = [
  "navigation",
  "automated-checks",
  "reviewer-rules",
  "steering",
  "tool-economy",
  "information-access",
  "permissions",
];

async function withRetros(viewport, run) {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    const context = await browser.createBrowserContext();
    try {
      const page = await context.newPage();
      await page.setViewport({ ...viewport, deviceScaleFactor: 1 });
      const errors = [];
      page.on("pageerror", (error) => errors.push(String(error)));
      const answer = { status: 200, body: RUNS, held: null, onHeld: null };
      await page.setRequestInterception(true);
      page.on("request", (request) => {
        if (new URL(request.url()).pathname !== "/api/retros") return request.continue();
        if (answer.held) {
          answer.held.push(request);
          answer.onHeld?.();
          return;
        }
        return request.respond({
          status: answer.status,
          contentType: "application/json",
          body: JSON.stringify(answer.body),
        });
      });
      const open = async (text) => {
        if (page.url().endsWith("#/retros")) await page.reload({ waitUntil: "domcontentloaded" });
        else await page.goto(origin + "/#/retros", { waitUntil: "domcontentloaded" });
        await page.waitForFunction(
          (want) => document.getElementById("retro-trend-status").textContent.startsWith(want),
          {},
          text,
        );
      };
      const emptied = () =>
        page.evaluate(() => [
          document.getElementById("retro-trend-status").textContent,
          document.getElementById("retro-trend-chart").children.length,
        ]);
      await run({ page, answer, open, emptied });
      assert.deepEqual(errors, [], "no page errors");
    } finally {
      await context.close();
    }
  });
}

test(
  "findings over time draws one stacked bar per run and its loading, empty and failed copy",
  { timeout: 120000 },
  async () => {
    await withRetros({ width: 1280, height: 900 }, async ({ page, answer, open, emptied }) => {
      await open("Estimated tokens");
      const shown = await page.$eval("#retro-trend", (section) => ({
        previous: section.previousElementSibling.id,
        next: section.nextElementSibling.id,
        heading: section.querySelector("h3").textContent,
        status: section.querySelector("#retro-trend-status").textContent,
        legend: [...section.querySelectorAll("ul.retro-trend-legend > li")].map(
          (li) => li.textContent,
        ),
        runs: [...section.querySelectorAll("a.retro-trend-run")].map((a) => ({
          href: a.getAttribute("href"),
          label: a.getAttribute("aria-label"),
          title: a.getAttribute("title"),
          height: a.querySelector(".retro-trend-stack").style.height,
          segments: [...a.querySelectorAll(".retro-trend-seg")].map((seg) => [
            seg.dataset.category,
            seg.style.height,
          ]),
        })),
        days: [...section.querySelectorAll(".retro-trend-day")].map((span) => span.textContent),
      }));
      assert.deepEqual(
        await page.$eval(".retro-trend-scroll", (s) => [
          s.classList.contains("has-older"),
          getComputedStyle(s).maskImage,
        ]),
        [false, "none"],
      );
      assert.equal(shown.previous, "spend");
      assert.equal(shown.next, "retro-runs");
      assert.equal(shown.heading, "Findings over time");
      assert.equal(shown.status, LOADED);
      assert.deepEqual(shown.legend, CATEGORIES);
      assert.deepEqual(
        shown.runs.map((run) => run.href),
        [
          "#/retros/20261110T090000Z-c3d4e5",
          "#/retros/20261111T090000Z-b2c3d4",
          "#/retros/20261112T090000Z-a1b2c3",
        ],
      );
      assert.deepEqual(
        shown.runs.map((run) => run.label),
        [
          "Nov 10, 2026, 09:00 UTC: 70,000 estimated tokens, 1 session, 1 rejected. reviewer-rules 20,000, tool-economy 50,000.",
          "Nov 11, 2026, 09:00 UTC: 65,000 estimated tokens, 36 sessions, 2 rejected. steering 30,000, tool-economy 25,000, permissions 10,000.",
          "Nov 12, 2026, 09:00 UTC: 83,250 estimated tokens, 40 sessions, 0 rejected. navigation 20,000, tool-economy 63,250.",
        ],
      );
      for (const run of shown.runs) assert.equal(run.title, run.label);
      assert.deepEqual(
        shown.runs.map((run) => run.height),
        ["84.08%", "78.08%", "100%"],
      );
      assert.deepEqual(
        shown.runs.map((run) => run.segments),
        [
          [
            ["reviewer-rules", "28.57%"],
            ["tool-economy", "71.43%"],
          ],
          [
            ["steering", "46.15%"],
            ["tool-economy", "38.46%"],
            ["permissions", "15.38%"],
          ],
          [
            ["navigation", "24.02%"],
            ["tool-economy", "75.98%"],
          ],
        ],
      );
      assert.deepEqual(shown.days, ["Nov 10", "Nov 12"]);

      await page.focus("#retro-trend li:nth-child(2) a.retro-trend-run");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => location.hash === "#/retros/20261111T090000Z-b2c3d4");
      await page.waitForFunction(
        () => document.activeElement?.id === "retro-h-20261111T090000Z-b2c3d4",
        { timeout: 5000 },
      );
      await page.evaluate(() => {
        location.hash = "#/retros";
      });

      answer.held = [];
      const arrived = new Promise((resolve) => {
        answer.onHeld = resolve;
      });
      await open("Loading");
      await arrived;
      assert.deepEqual(await emptied(), ["Loading findings…", 0]);
      await answer.held[0].respond({ status: 500 });
      answer.held = null;

      answer.body = [];
      await open("No retro");
      assert.deepEqual(await emptied(), ["No retro runs yet.", 0]);

      answer.status = 500;
      await open("Could not");
      assert.deepEqual(await emptied(), ["Could not load findings. Reload to try again.", 0]);
    });
  },
);

test(
  "findings over time keeps 30 runs at least 24px wide on a phone, opens on the newest and fades the left edge",
  { timeout: 120000 },
  async () => {
    await withRetros({ width: 390, height: 844 }, async ({ page, answer, open }) => {
      answer.body = Array.from({ length: 30 }, (_, i) => {
        const day = String(30 - i).padStart(2, "0");
        return retroRun(`202611${day}T090000Z-r${30 - i}`, "2026-11-01", "2026-11-07", 3, 0, [
          ["tool-economy", 10 + i, 250],
        ]);
      });
      await open("Estimated tokens");
      const shown = await page.$eval("#retro-trend", (section) => {
        const widths = [...section.querySelectorAll("a.retro-trend-run")].map(
          (a) => a.getBoundingClientRect().width,
        );
        const scroller = section.querySelector(".retro-trend-scroll");
        const box = scroller.getBoundingClientRect();
        const last = section
          .querySelector("li:last-child a.retro-trend-run")
          .getBoundingClientRect();
        return {
          fits: section.scrollWidth <= section.clientWidth,
          bars: widths.length,
          narrowest: Math.min(...widths),
          scrolls: scroller.scrollWidth > scroller.clientWidth,
          newestInView: last.left >= box.left && last.right <= box.right,
          older: scroller.classList.contains("has-older"),
          mask: getComputedStyle(scroller).maskImage,
        };
      });
      assert.equal(shown.fits, true);
      assert.equal(shown.bars, 30);
      assert.ok(shown.narrowest >= 24, `narrowest bar ${shown.narrowest}px`);
      assert.equal(shown.scrolls, true);
      assert.equal(shown.newestInView, true);
      assert.equal(shown.older, true);
      assert.notEqual(shown.mask, "none");

      await page.focus("#retro-trend li:last-child a.retro-trend-run");
      await page.keyboard.down("Shift");
      await page.keyboard.press("Tab");
      await page.keyboard.up("Shift");
      await page.keyboard.press("Tab");
      const ring = await page.evaluate(() => {
        const bar = document.activeElement;
        const scroller = bar.closest(".retro-trend-scroll");
        return [
          bar.matches(".retro-trend-run:focus-visible"),
          getComputedStyle(bar).outlineOffset,
          scroller.classList.contains("has-older"),
          getComputedStyle(scroller).maskImage,
        ];
      });
      assert.deepEqual(ring, [true, "-2px", true, "none"]);

      const oldest = await page.evaluate(async () => {
        const s = document.querySelector(".retro-trend-scroll");
        const scrolled = new Promise((resolve) =>
          s.addEventListener("scroll", () => requestAnimationFrame(resolve), { once: true }),
        );
        s.scrollLeft = 0;
        await scrolled;
        return [s.classList.contains("has-older"), getComputedStyle(s).maskImage];
      });
      assert.deepEqual(oldest, [false, "none"]);
    });
  },
);

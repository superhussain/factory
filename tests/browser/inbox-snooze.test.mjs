// The inbox Snooze… action against one owned local Worker, with a synthetic board for project
// sample and the clock frozen at 2026-01-02T12:00:00Z in UTC. SNOOZE_SHOTS names a folder for
// captures. SNOOZE_SHOT_STAGE=before takes only the before captures and skips every case, so the
// file runs against an older checkout.
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";

const wait = { polling: 50 };
const SHOTS = process.env.SNOOZE_SHOTS;
const BEFORE = process.env.SNOOZE_SHOT_STAGE === "before";
const NOW = "2026-01-02T12:00:00Z";
const PR = (n) => `https://github.com/example/sample/pull/${n}`;
const job = (id, stage, extra = {}) => ({
  id,
  project: "sample",
  title: "Synthetic " + id,
  stage,
  round: 1,
  updated: "2026-01-01T00:00:00Z",
  ...extra,
});
const JOBS = [
  job("042-sample-export", "pr-open", {
    title: "Export the sample report",
    branch: "factory/042-sample-export",
    pr: PR(44),
    needs: "review and merge PR #44",
    escalated: true,
  }),
  job("046-sample-human", "needs-human", { title: "Recover the sample host", pr: PR(46) }),
  job("051-sample-retry", "build", {
    title: "Retry the sample upload",
    needs: "Pick a retry limit in #051-sample-retry/needs",
  }),
  job("053-sample-ended", "pr-open", {
    title: "Trim the sample columns",
    branch: "factory/053-sample-ended",
    pr: PR(53),
    escalated: true,
    snooze: { until: "2026-01-01T00:00:00Z", at: "2025-12-31T00:00:00Z" },
  }),
];
const NEEDS = [
  "## Question: Retry limit",
  "How many times should the upload retry?",
  "Pick: one",
  "- 3 (recommended): Enough for a short outage.",
  "- 5: Slower to fail.",
  "",
].join("\n");
const DESKTOP = { width: 1280, height: 900 };
const PHONE = { width: 390, height: 844, isMobile: true, hasTouch: true };
const BAD_TEXT = "Type a time such as 3 days, 2 weeks, 6 hours or 2026-12-24, up to a year ahead.";

async function putFile(origin, id, name, body) {
  const path = `/api/jobs/sample/${id}/${name}`;
  const r = await fetch(origin + path, {
    method: "PUT",
    headers: { "If-None-Match": "*" },
    body,
  });
  assert.equal(r.status, 200, path);
}

test("inbox snooze", { timeout: 180000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await putFile(origin, "051-sample-retry", "needs.md", NEEDS);
    const boardJob = async (id) =>
      (await (await fetch(origin + "/api/board")).json()).jobs.find((j) => j.id === id);
    const errors = [];
    const openPage = async (hash, viewport = DESKTOP, theme = "light") => {
      await seedBoard(origin, JOBS);
      const page = await (await browser.createBrowserContext()).newPage();
      await page.setViewport(viewport);
      await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: theme }]);
      await page.emulateTimezone("UTC");
      await page.evaluateOnNewDocument((now) => {
        const RealDate = Date;
        window.Date = class extends RealDate {
          constructor(...args) {
            super(...(args.length ? args : [now]));
          }
          static now() {
            return new RealDate(now).getTime();
          }
        };
      }, NOW);
      page.on("pageerror", (error) => errors.push(String(error)));
      await page.goto(origin + "/" + hash, { waitUntil: "domcontentloaded" });
      return page;
    };
    const openInbox = async (viewport, theme) => {
      const page = await openPage("#/inbox", viewport, theme);
      await page.waitForSelector("#inbox-list .inbox-item", wait);
      return page;
    };
    const rowOf = (page, id) =>
      page.waitForFunction(
        (i) =>
          [...document.querySelectorAll("#inbox-list .inbox-item")].find((el) =>
            el.querySelector(".inbox-meta").textContent.includes(i),
          ),
        wait,
        id,
      );
    const openForm = async (page) => {
      await (await rowOf(page, "042-sample-export")).$eval("[data-inbox-snooze]", (b) => b.click());
      await page.waitForSelector("#inbox-answer .inbox-snooze fieldset.ask", wait);
    };
    const columnOf = (page, id) =>
      page.$$eval(`.card[data-id="${id}"]`, (els) =>
        els.map((e) => e.closest("section.col").className.split(" ")[1]),
      );
    const inboxIds = (page) =>
      page.$$eval("#inbox-list .inbox-meta", (els) => els.map((el) => el.textContent));
    const close = (page) => page.browserContext().close();

    if (SHOTS) await mkdir(SHOTS, { recursive: true });
    if (BEFORE && SHOTS)
      await t.test("before capture", async () => {
        const inbox = await openInbox();
        await inbox.screenshot({ path: `${SHOTS}/before-inbox-desktop.png`, fullPage: true });
        await close(inbox);
        const board = await openPage("");
        await board.waitForSelector('.card[data-id="042-sample-export"]', wait);
        await (await board.$("#board")).screenshot({ path: `${SHOTS}/before-board-desktop.png` });
        await close(board);
      });

    const it = (name, fn) => t.test(name, { skip: BEFORE }, fn);

    await it("snooze shows on review-only PR rows", async () => {
      const page = await openInbox();
      for (const id of ["046-sample-human", "051-sample-retry", "053-sample-ended"])
        await rowOf(page, id);
      const buttons = await page.$$eval("#inbox-list .inbox-item", (items) =>
        items.map((item) => [
          item.querySelector(".inbox-meta").textContent.split(" · ")[1],
          item.querySelector("[data-inbox-snooze]")?.textContent ?? null,
        ]),
      );
      const snooze = Object.fromEntries(buttons);
      assert.equal(snooze["042-sample-export"], "Snooze…");
      assert.equal(snooze["046-sample-human"], null);
      assert.equal(snooze["051-sample-retry"], null);
      if (SHOTS)
        await page.screenshot({ path: `${SHOTS}/after-inbox-desktop.png`, fullPage: true });
      await close(page);
    });

    await it("a press on a held row whose job left the board does nothing", async (t) => {
      for (const [id, selector] of [
        ["042-sample-export", "[data-inbox-snooze]"],
        ["042-sample-export", ".inbox-snooze [type=submit]"],
        ["051-sample-retry", "[data-inbox-answer]"],
        ["051-sample-retry", ".inbox-needs [type=submit]"],
      ]) {
        await t.test(selector, async () => {
          const page = await openInbox();
          const row = await rowOf(page, id);
          if (selector.endsWith("[type=submit]")) {
            await row.$eval("[data-inbox-snooze], [data-inbox-answer]", (b) => b.click());
            await page.waitForSelector("#inbox-answer .ask-option input", wait);
            await page.$eval("#inbox-answer .ask-option input", (el) => el.click());
          }
          await page.waitForNetworkIdle({ idleTime: 250 });
          const control = await (await rowOf(page, id)).$(selector);
          await control.focus();
          await page.keyboard.down("Space");
          await seedBoard(
            origin,
            JOBS.filter((j) => j.id !== id),
          );
          await page.evaluate(() => poll());
          assert.equal(await control.evaluate((el) => el.isConnected), true, "the row waits");
          await page.keyboard.up("Space");
          await page.waitForFunction((el) => !el.isConnected, wait, control);
          assert.deepEqual(errors.splice(0), []);
          await close(page);
        });
      }
    });

    await it("form uses the question UI", async () => {
      const page = await openInbox();
      await openForm(page);
      const form = await page.$("#inbox-answer .inbox-snooze");
      assert.equal(
        await page.$eval("[data-inbox-snooze]", (b) => b.getAttribute("aria-expanded")),
        "true",
      );
      assert.equal(await form.$eval("fieldset.ask legend", (el) => el.textContent), "Snooze");
      assert.equal(
        await form.$eval("fieldset.ask > p", (el) => el.textContent),
        "Hide PR #44 from Needs you until when? It waits in PR open meanwhile. Pickup still moves the job to merged when the PR merges.",
      );
      assert.deepEqual(
        await form.$$eval(".ask-option", (els) =>
          els.map((el) => [
            el.querySelector("input").type,
            el.querySelector("strong").textContent,
            el.querySelector(".ask-desc").textContent,
          ]),
        ),
        [
          ["radio", "1 day", "Back in Needs you Jan 3, 12:00 PM"],
          ["radio", "1 week", "Back in Needs you Jan 9, 12:00 PM"],
          ["radio", "1 month", "Back in Needs you Feb 1, 12:00 PM"],
        ],
      );
      assert.deepEqual(
        await form.$$eval(".ask-other-label", (els) =>
          els.map((el) => [
            el.firstChild.textContent,
            el.querySelector("textarea.ask-other").placeholder,
          ]),
        ),
        [["Other time", "3 days, 2 weeks, 6 hours or 2026-12-24"]],
      );
      assert.equal(await form.$eval("[type=submit]", (b) => b.textContent), "Snooze PR #44");
      assert.equal(await form.$eval("[type=submit]", (b) => b.disabled), true);
      assert.equal(
        await form.$eval(".inbox-snooze-status", (el) => el.textContent),
        "Choose a time or type one in Other.",
      );
      await form.$eval(".ask-option input", (el) => el.click());
      assert.equal(await form.$eval("[type=submit]", (b) => b.disabled), false);
      assert.equal(await form.$eval(".inbox-snooze-status", (el) => el.textContent), "");
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/after-inbox-snooze-desktop.png` });
      await (await rowOf(page, "042-sample-export")).$eval("[data-inbox-snooze]", (b) => b.focus());
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => !document.getElementById("inbox-answer"), wait);
      assert.equal(
        await page.evaluate(() => document.activeElement.dataset.inboxSnooze),
        "042-sample-export",
      );
      await close(page);
      if (!SHOTS) return;
      const phone = await openInbox(PHONE, "dark");
      await openForm(phone);
      await phone.screenshot({ path: `${SHOTS}/after-inbox-snooze-phone.png` });
      await close(phone);
    });

    await it("one day snooze moves the card to PR open", async () => {
      const page = await openInbox();
      await openForm(page);
      await page.$eval("#inbox-answer .ask-option input", (el) => el.click());
      await page.$eval("#inbox-answer [type=submit]", (b) => b.click());
      await page.waitForFunction(
        () =>
          document.getElementById("inbox-status").textContent ===
          "Snoozed 042-sample-export until Jan 3, 12:00 PM. It waits in PR open until then.",
        wait,
      );
      const j = await boardJob("042-sample-export");
      assert.deepEqual(
        [j.snooze, j.needs, j.escalated, j.updated],
        [{ until: "2026-01-03T12:00:00Z", at: NOW }, "review and merge PR #44", true, NOW],
      );
      assert.equal(
        (await inboxIds(page)).some((m) => m.includes("042-sample-export")),
        false,
      );
      await page.evaluate(() => (location.hash = ""));
      await page.waitForSelector('section.col.pr-open .card[data-id="042-sample-export"]', wait);
      assert.deepEqual(await columnOf(page, "042-sample-export"), ["pr-open"]);
      assert.deepEqual(
        await page.$eval('.card[data-id="042-sample-export"] .tags', (el) =>
          [...el.querySelectorAll(".chip")].map((c) => [c.textContent, c.title]),
        ),
        [
          [
            "Snoozed until Jan 3, 12:00 PM",
            "Back in Needs you at Jan 3, 12:00 PM (2026-01-03T12:00:00Z).",
          ],
        ],
      );
      if (SHOTS)
        await (
          await page.$("#board")
        ).screenshot({
          path: `${SHOTS}/after-board-snoozed-desktop.png`,
        });
      await close(page);
    });

    await it("typed times parse or refuse", async () => {
      const page = await openInbox();
      await openForm(page);
      await page.type("#inbox-answer textarea", "soon");
      await page.$eval("#inbox-answer [type=submit]", (b) => b.click());
      assert.equal(
        await page.$eval("#inbox-answer .inbox-snooze-status", (el) => el.textContent),
        BAD_TEXT,
      );
      assert.equal("snooze" in (await boardJob("042-sample-export")), false);
      await page.$eval("#inbox-answer textarea", (el) => (el.value = ""));
      await page.type("#inbox-answer textarea", " 3 Days ");
      await page.$eval("#inbox-answer [type=submit]", (b) => b.click());
      await page.waitForFunction(() => !document.getElementById("inbox-answer"), wait);
      assert.equal((await boardJob("042-sample-export")).snooze.until, "2026-01-05T12:00:00Z");
      await close(page);
    });

    await it("an ended snooze waits on you again", async () => {
      const page = await openPage("");
      await page.waitForSelector('.card[data-id="053-sample-ended"]', wait);
      assert.deepEqual(await columnOf(page, "053-sample-ended"), ["needs-you"]);
      await page.evaluate(() => (location.hash = "#/inbox"));
      await rowOf(page, "053-sample-ended");
      assert.equal(
        await (
          await rowOf(page, "053-sample-ended")
        ).$eval("[data-inbox-snooze]", (b) => b.textContent),
        "Snooze…",
      );
      await close(page);
    });

    assert.deepEqual(errors, []);
  });
});

// Snooze… and Unsnooze in the drawer and card menus against one owned local Worker, with a
// synthetic board for project sample and the clock frozen at 2026-01-02T12:00:00Z in UTC.
// JOB_SNOOZE_SHOTS names a folder for captures. JOB_SNOOZE_SHOT_STAGE=before takes only the
// before captures and skips every case, so the file runs against an older checkout.
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";

const wait = { polling: 50 };
const SHOTS = process.env.JOB_SNOOZE_SHOTS;
const BEFORE = process.env.JOB_SNOOZE_SHOT_STAGE === "before";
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
  job("055-sample-snoozed", "pr-open", {
    title: "Rename the sample fields",
    branch: "factory/055-sample-snoozed",
    pr: PR(55),
    needs: "review and merge PR #55",
    escalated: true,
    snooze: { until: "2026-01-05T12:00:00Z", at: "2026-01-01T12:00:00Z" },
  }),
];
const DESKTOP = { width: 1280, height: 900 };
const PHONE = { width: 390, height: 844, isMobile: true, hasTouch: true };
const BAD_TEXT = "Type a time such as 3 days, 2 weeks, 6 hours or 2026-12-24, up to a year ahead.";

test("job snooze", { timeout: 180000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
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
      await page.waitForSelector('.card[data-id="042-sample-export"]', wait);
      return page;
    };
    const openDrawer = async (page, id) => {
      await page.evaluate((i) => (location.hash = "#" + i), id);
      await page.waitForFunction(
        (i) => document.querySelector("#d-meta")?.textContent.includes(i),
        wait,
        id,
      );
    };
    const openDrawerMenu = async (page) => {
      await page.click("#d-actions");
      await page.waitForSelector("#d-actions-menu:not([hidden])", wait);
    };
    const openCardMenu = async (page, id) => {
      await page.click(`.card-actions[data-actions="${id}"]`);
      await page.waitForSelector("#card-actions-menu:not([hidden])", wait);
    };
    const openDialog = async (page) => {
      await openDrawer(page, "042-sample-export");
      await openDrawerMenu(page);
      await page.click("#d-snooze");
      await page.waitForFunction(() => document.getElementById("snooze-dlg").open, wait);
    };
    const snoozeFromCard = async (page) => {
      await openCardMenu(page, "042-sample-export");
      await page.click('#card-actions-menu [data-action="d-snooze"]');
      await page.waitForFunction(() => document.getElementById("snooze-dlg").open, wait);
      await page.$$eval("#snooze-dlg .ask-option input", (els) => els[1].click());
      await page.focus("#snooze-save");
      await page.keyboard.press("Enter");
      await page.waitForSelector('section.col.pr-open .card[data-id="042-sample-export"]', wait);
      await page.waitForFunction(() => !document.getElementById("snooze-dlg").open, wait);
    };
    const columnOf = (page, id) =>
      page.$$eval(`.card[data-id="${id}"]`, (els) =>
        els.map((e) => e.closest("section.col").className.split(" ")[1]),
      );
    const close = (page) => page.browserContext().close();
    // A capture beyond the viewport resizes it, which closes the card menu.
    const shoot = async (page, selector, name) => {
      const clip = await page.$eval(selector, (el) => {
        const r = el.getBoundingClientRect();
        return { x: r.x + scrollX, y: r.y + scrollY, width: r.width, height: r.height };
      });
      await page.screenshot({ path: `${SHOTS}/${name}`, clip, captureBeyondViewport: false });
    };

    if (SHOTS) await mkdir(SHOTS, { recursive: true });
    if (BEFORE && SHOTS)
      await t.test("before capture", async () => {
        const page = await openPage("");
        await openDrawer(page, "042-sample-export");
        await openDrawerMenu(page);
        await shoot(page, "#detail", "before-drawer-menu-desktop.png");
        await close(page);
        const board = await openPage("");
        await openCardMenu(board, "055-sample-snoozed");
        await shoot(board, "#board", "before-card-menu-desktop.png");
        await close(board);
        const moved = await openPage("");
        await snoozeFromCard(moved);
        await moved.screenshot({ path: `${SHOTS}/before-snooze-focus-desktop.png` });
        await close(moved);
      });

    const it = (name, fn) => t.test(name, { skip: BEFORE }, fn);

    await it("menus offer snooze or unsnooze", async () => {
      const page = await openPage("");
      const items = {};
      for (const { id } of JOBS) {
        await openDrawer(page, id);
        items[id] = await page.$$eval("#d-snooze, #d-unsnooze", (els) =>
          els.filter((el) => !el.hidden).map((el) => [el.textContent, el.title]),
        );
      }
      assert.deepEqual(items, {
        "042-sample-export": [["Snooze…", "Hide this PR from Needs you until a time you pick"]],
        "046-sample-human": [],
        "055-sample-snoozed": [["Unsnooze", "Put this PR back in Needs you now"]],
      });
      if (SHOTS) {
        await openDrawer(page, "042-sample-export");
        await openDrawerMenu(page);
        await shoot(page, "#detail", "after-drawer-menu-desktop.png");
      }
      await close(page);
    });

    await it("dialog uses the question UI", async () => {
      const page = await openPage("");
      await openDialog(page);
      const dlg = await page.$("#snooze-dlg");
      assert.equal(await dlg.$eval("#snooze-h", (el) => el.textContent), "Snooze PR #44");
      assert.equal(await dlg.$eval("fieldset.ask legend", (el) => el.textContent), "Snooze");
      assert.deepEqual(
        await dlg.$$eval(".ask-option", (els) =>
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
        await dlg.$$eval(".ask-other-label", (els) =>
          els.map((el) => [
            el.firstChild.textContent,
            el.querySelector("textarea.ask-other").placeholder,
          ]),
        ),
        [["Other time", "3 days, 2 weeks, 6 hours or 2026-12-24"]],
      );
      assert.deepEqual(
        await dlg.$$eval("#snooze-cancel, #snooze-save", (els) =>
          els.map((b) => [b.textContent, b.disabled]),
        ),
        [
          ["Cancel", false],
          ["Snooze PR #44", true],
        ],
      );
      assert.equal(
        await dlg.$eval("#snooze-status", (el) => el.textContent),
        "Choose a time or type one in Other.",
      );
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/after-snooze-dialog-desktop.png` });
      await close(page);
      if (!SHOTS) return;
      const phone = await openPage("", PHONE, "dark");
      await openDialog(phone);
      await phone.screenshot({ path: `${SHOTS}/after-snooze-dialog-phone.png` });
      await close(phone);
    });

    await it("one week from the drawer", async () => {
      const page = await openPage("");
      await openDialog(page);
      await page.$$eval("#snooze-dlg .ask-option input", (els) => els[1].click());
      assert.equal(await page.$eval("#snooze-save", (b) => b.disabled), false);
      await page.click("#snooze-save");
      await page.waitForFunction(() => !document.getElementById("snooze-dlg").open, wait);
      const j = await boardJob("042-sample-export");
      assert.deepEqual(j.snooze, { until: "2026-01-09T12:00:00Z", at: NOW });
      assert.match(
        await page.$eval("#d-rerun-status", (el) => el.textContent),
        /^Snoozed 042-sample-export until /,
      );
      await close(page);
    });

    await it("bad text keeps the dialog open", async () => {
      const page = await openPage("");
      await openDialog(page);
      await page.type("#snooze-dlg textarea", "soon");
      await page.click("#snooze-save");
      assert.deepEqual(
        await page.evaluate(() => [
          document.getElementById("snooze-dlg").open,
          document.getElementById("snooze-err").hidden,
          document.getElementById("snooze-err").textContent,
        ]),
        [true, false, BAD_TEXT],
      );
      assert.equal("snooze" in (await boardJob("042-sample-export")), false);
      await page.type("#snooze-dlg textarea", "!");
      assert.equal(await page.$eval("#snooze-err", (el) => el.hidden), true);
      await page.keyboard.press("Escape");
      await page.waitForFunction(() => !document.getElementById("snooze-dlg").open, wait);
      assert.equal(await page.evaluate(() => document.activeElement.id), "d-actions");
      await close(page);
    });

    await it("card menu snooze and unsnooze", async () => {
      const page = await openPage("");
      await openCardMenu(page, "042-sample-export");
      await page.click('#card-actions-menu [data-action="d-snooze"]');
      await page.waitForFunction(() => document.getElementById("snooze-dlg").open, wait);
      assert.equal(await page.$eval("#snooze-h", (el) => el.textContent), "Snooze PR #44");
      await page.click("#snooze-cancel");
      await page.waitForFunction(() => !document.getElementById("snooze-dlg").open, wait);
      await openCardMenu(page, "055-sample-snoozed");
      if (SHOTS) await shoot(page, "#board", "after-card-menu-desktop.png");
      await page.click('#card-actions-menu [data-action="d-unsnooze"]');
      await page.waitForFunction(
        () =>
          document.getElementById("board-status").textContent === "Unsnoozed 055-sample-snoozed.",
        wait,
      );
      assert.equal("snooze" in (await boardJob("055-sample-snoozed")), false);
      await page.waitForSelector('section.col.needs-you .card[data-id="055-sample-snoozed"]', wait);
      assert.ok((await columnOf(page, "055-sample-snoozed")).includes("needs-you"));
      await close(page);
    });

    await it("card menu snooze keeps focus on the moved card", async () => {
      const page = await openPage("");
      await snoozeFromCard(page);
      assert.deepEqual(
        await page.evaluate(() => [
          document.activeElement.dataset.actions ?? document.activeElement.id,
          !!document.activeElement.closest("section.col.pr-open"),
        ]),
        ["042-sample-export", true],
      );
      if (SHOTS) await page.screenshot({ path: `${SHOTS}/after-snooze-focus-desktop.png` });
      await close(page);
    });

    assert.deepEqual(errors, []);
  });
});

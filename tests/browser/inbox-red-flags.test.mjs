// Inbox Red flag rows: unacknowledged high-severity rows of the Worker's red flag index, with
// Acknowledge and Open job. GET /api/audit-flags and its ack POST are intercepted with the made-up
// running example. RED_FLAG_SHOTS names a folder for captures. RED_FLAG_SHOT_STAGE=before takes
// only the before capture and skips every other subtest, so the file runs against an older checkout.
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import {
  withBrowserFixture,
  seedProject,
  seedBoard,
  blockLiveEvents,
} from "../support/browser-server.mjs";

const wait = { polling: 50 };
const SHOTS = process.env.RED_FLAG_SHOTS;
const BEFORE = process.env.RED_FLAG_SHOT_STAGE === "before";
const row = (flags, target, extra = {}) => ({
  time: "2026-12-02T10:15:00Z",
  job: "1017-add-x",
  host: "host-a",
  agent: "main",
  tool: "Bash",
  flags,
  target,
  ...extra,
});
const R1 = row(["no-verify"], "git -C $W push --no-verify -u origin factory/1017-add-x", {
  severity: "high",
});
const R2 = row(["pr-merge"], "gh pr merge 44", { time: "2026-12-02T10:14:00Z", severity: "low" });
const R3 = row(["force-push"], "git push --force origin factory/1017-add-x", {
  time: "2026-12-02T10:13:00Z",
  severity: "high",
  ack: { by: "person@example.test", at: "2026-12-02T11:00:00Z" },
});
const R4 = row(["sudo"], "sudo x", { time: "2026-12-02T10:12:00Z" });
const R5 = row(["no-verify"], "git push --no-verify origin factory/0990-sample-gone", {
  job: "0990-sample-gone",
  time: "2026-12-02T10:11:00Z",
  severity: "high",
});
const ROWS = [R1, R2, R3, R4];
const JOBS = [
  {
    id: "046-sample-human",
    project: "sample",
    title: "Recover the sample host",
    stage: "needs-human",
    updated: "2026-01-01T00:00:00Z",
  },
  {
    id: "1017-add-x",
    project: "sample",
    title: "Add x",
    stage: "build",
    updated: "2026-01-01T00:00:00Z",
  },
];
// A slim board read whose counts hold one merged job, 0990-sample-gone, that the read left out.
const SLIM_BODY = {
  jobs: JOBS,
  updated: "2026-01-01T00:00:00Z",
  slim: { recent: 10, counts: { sample: { merged: 1, closed: 0 } } },
};
const ACKED = [
  { ...R1, ack: { by: "person@example.test", at: "2026-12-02T12:00:00Z" } },
  R2,
  R3,
  R4,
];
const REFUSED = "that red flag is no longer in the index; reload";
const LOAD_FAILED = "Could not load red flags. They show again on the next refresh.";

async function seedBacklog(origin, text) {
  const current = await fetch(origin + "/api/backlog");
  const condition = current.ok
    ? { "If-Match": current.headers.get("ETag") }
    : { "If-None-Match": "*" };
  await current.text();
  const response = await fetch(origin + "/api/backlog", {
    method: "PUT",
    headers: { "Content-Type": "text/markdown", ...condition },
    body: text,
  });
  assert.equal(response.status, 200);
}

test("inbox red flags", { timeout: 180000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, JOBS);
    await seedBacklog(origin, "# Backlog\n");

    // list is the GET answer's rows or a status; ack is the POST's [status, body].
    const openPage = async ({
      list = ROWS,
      ack = [200, ACKED],
      viewport = { width: 1280, height: 900 },
      theme = "light",
      slimBody,
    } = {}) => {
      const page = await (await browser.createBrowserContext()).newPage();
      const posted = [];
      const state = { list, slimBody };
      await blockLiveEvents(page);
      await page.setBypassServiceWorker(true);
      await page.setRequestInterception(true);
      page.on("request", (request) => {
        const path = new URL(request.url()).pathname;
        if (path === "/board.json" && state.slimBody)
          return request.respond({
            status: 200,
            contentType: "application/json",
            body: JSON.stringify(state.slimBody),
          });
        if (path === "/board.json" && state.board)
          return request.respond({ status: state.board, contentType: "text/plain", body: "down" });
        if (path === "/api/audit-flags" && request.method() === "GET" && state.held)
          return state.held.push(request);
        if (path === "/api/audit-flags" && request.method() === "GET")
          return typeof state.list === "number"
            ? request.respond({ status: state.list, contentType: "text/plain", body: "down" })
            : request.respond({
                status: 200,
                contentType: "application/json",
                body: JSON.stringify({ schema: "factory.audit-flags/1", rows: state.list }),
              });
        if (path === "/api/audit-flags/ack" && request.method() === "POST") {
          posted.push(JSON.parse(request.postData()));
          const [status, body] = ack;
          return request.respond({
            status,
            contentType: status === 200 ? "application/json" : "text/plain",
            body:
              typeof body === "string"
                ? body
                : JSON.stringify({ schema: "factory.audit-flags/1", rows: body }),
          });
        }
        return request.continue();
      });
      await page.setViewport(viewport);
      await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: theme }]);
      const errors = [];
      page.on("pageerror", (error) => errors.push(String(error)));
      await page.goto(origin + "/#/inbox", { waitUntil: "domcontentloaded" });
      return { page, errors, posted, state };
    };
    const rows = (page) =>
      page.$$eval("#inbox-list .inbox-item", (items) =>
        items.map((item) =>
          [".inbox-kind", ".inbox-title"].map((sel) => item.querySelector(sel).textContent),
        ),
      );
    const rowOf = (page, title) =>
      page.waitForFunction(
        (t) =>
          [...document.querySelectorAll("#inbox-list .inbox-item")].find(
            (el) => el.querySelector(".inbox-title").textContent === t,
          ),
        wait,
        title,
      );
    const status = (page, text) =>
      page.waitForFunction(
        (s) => document.getElementById("inbox-status").textContent === s,
        wait,
        text,
      );
    const badge = (page) =>
      page.evaluate(() => [
        document.getElementById("inbox-count").textContent,
        document.getElementById("inbox-link").getAttribute("aria-label"),
      ]);
    const FLAG = "no-verify in 1017-add-x";
    // A saved board copy that holds only 1017-add-x, with every later board read failing.
    const openSavedCopy = async () => {
      const opened = await openPage({ list: [R1, R5] });
      await rowOf(opened.page, "Recover the sample host");
      await opened.page.evaluate(async () => {
        const cache = await caches.open("factory-v2");
        const job = { id: "1017-add-x", project: "sample", title: "Add x", stage: "build" };
        await cache.put(
          "/board.json",
          new Response(JSON.stringify({ jobs: [{ ...job, updated: "2026-01-01T00:00:00Z" }] }), {
            headers: { "Content-Type": "application/json" },
          }),
        );
      });
      opened.state.board = 503;
      await opened.page.reload({ waitUntil: "domcontentloaded" });
      await opened.page.waitForFunction(
        () =>
          boardFromCache &&
          document.getElementById("updated").textContent === "can't reach the factory",
        wait,
      );
      await rowOf(opened.page, "no-verify in 0990-sample-gone");
      await rowOf(opened.page, FLAG);
      return opened;
    };

    if (BEFORE && SHOTS)
      await t.test("before capture", async () => {
        await mkdir(SHOTS, { recursive: true });
        const { page } = await openPage();
        await rowOf(page, "Recover the sample host");
        await page.screenshot({
          path: `${SHOTS}/before-inbox-red-flag-desktop.png`,
          fullPage: true,
        });
        await page.browserContext().close();
        const archived = await openPage({ list: [R1, R5] });
        await rowOf(archived.page, "no-verify in 0990-sample-gone");
        await rowOf(archived.page, "Recover the sample host");
        await archived.page.screenshot({
          path: `${SHOTS}/before-inbox-red-flag-archived-desktop.png`,
          fullPage: true,
        });
        await archived.page.browserContext().close();
        const slim = await openPage({ list: [R1, R5], slimBody: SLIM_BODY });
        await rowOf(slim.page, "no-verify in 0990-sample-gone");
        await rowOf(slim.page, "Recover the sample host");
        await slim.page.screenshot({
          path: `${SHOTS}/before-inbox-red-flag-slim-desktop.png`,
          fullPage: true,
        });
        await slim.page.browserContext().close();
        const saved = await openSavedCopy();
        await saved.page.screenshot({
          path: `${SHOTS}/before-inbox-red-flag-saved-copy-desktop.png`,
          fullPage: true,
        });
        await saved.page.browserContext().close();
      });

    const it = (name, fn) => t.test(name, { skip: BEFORE }, fn);

    await it("high open rows only", async () => {
      const { page, errors } = await openPage();
      const flag = await rowOf(page, FLAG);
      assert.deepEqual(await rows(page), [
        ["Needs recovery", "Recover the sample host"],
        ["Red flag", FLAG],
      ]);
      assert.deepEqual(await flag.$$eval(".inbox-meta", (ps) => ps.map((p) => p.textContent)), [
        "Synthetic sample · main · Bash · host-a · 2026-12-02T10:15:00Z",
        R1.target,
      ]);
      assert.equal(await flag.$eval(".inbox-flag-target code", (c) => c.textContent), R1.target);
      assert.deepEqual(
        await flag.$$eval(".inbox-actions > *", (els) =>
          els.map((el) => [
            el.tagName,
            el.textContent,
            el.className,
            el.getAttribute("aria-label"),
          ]),
        ),
        [
          ["BUTTON", "Acknowledge", "btn primary", "Acknowledge the no-verify call in 1017-add-x"],
          ["A", "Open job", "btn", "Open job 1017-add-x"],
        ],
      );
      assert.deepEqual(await badge(page), ["2", "Inbox, 2 waiting"]);
      assert.deepEqual(errors, []);
      if (SHOTS) {
        await mkdir(SHOTS, { recursive: true });
        await page.screenshot({
          path: `${SHOTS}/after-inbox-red-flag-desktop.png`,
          fullPage: true,
        });
        const phone = await openPage({ viewport: { width: 390, height: 844 }, theme: "dark" });
        await rowOf(phone.page, FLAG);
        await phone.page.screenshot({
          path: `${SHOTS}/after-inbox-red-flag-phone.png`,
          fullPage: true,
        });
        await phone.page.browserContext().close();
      }
      await page.browserContext().close();
    });

    await it("acknowledge in place", async () => {
      const { page, errors, posted, state } = await openPage();
      const flag = await rowOf(page, FLAG);
      state.list = ACKED;
      await flag.$eval("[data-inbox-flag-ack]", (b) => b.click());
      await status(
        page,
        "Acknowledged the no-verify call in 1017-add-x. Retros lists it under Show acknowledged.",
      );
      assert.deepEqual(posted, [{ row: R1, ack: true }]);
      assert.deepEqual(await rows(page), [["Needs recovery", "Recover the sample host"]]);
      assert.deepEqual(await badge(page), ["1", "Inbox, 1 waiting"]);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("a read that started before acknowledge lands after it", async () => {
      const { page, errors, state } = await openPage();
      const flag = await rowOf(page, FLAG);
      state.held = [];
      await page.evaluate(() => {
        window.staleRead = refreshAuditFlags();
      });
      while (!state.held.length) await new Promise((resolve) => setTimeout(resolve, 20));
      const [stale] = state.held;
      state.held = null;
      await flag.$eval("[data-inbox-flag-ack]", (b) => b.click());
      await status(
        page,
        "Acknowledged the no-verify call in 1017-add-x. Retros lists it under Show acknowledged.",
      );
      await stale.respond({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ schema: "factory.audit-flags/1", rows: ROWS }),
      });
      await page.evaluate(() => window.staleRead);
      assert.deepEqual(await rows(page), [["Needs recovery", "Recover the sample host"]]);
      assert.deepEqual(await badge(page), ["1", "Inbox, 1 waiting"]);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("an unchanged reread keeps focus in the Retros table", async () => {
      const { page, errors } = await openPage();
      // The startup projects and hosts reads each redraw the table, which would drop the focus set below.
      await page.waitForFunction(() => hostRegistry !== null || hostsLoadFailed, wait);
      await page.evaluate(() => {
        location.hash = "#/retros";
      });
      await page.waitForSelector("#audit-flags-rows button", { visible: true });
      await page.$eval("#audit-flags-rows button", (b) => b.focus());
      await page.evaluate(() => refreshAuditFlags());
      assert.equal(
        await page.evaluate(() => document.activeElement.closest("#audit-flags-rows") !== null),
        true,
      );
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("archived job shows Archived", async () => {
      const { page, errors } = await openPage({ list: [R1, R5] });
      await rowOf(page, "Recover the sample host");
      const flag = await rowOf(page, "no-verify in 0990-sample-gone");
      const actions = (el) =>
        el.$$eval(".inbox-actions > *", (els) =>
          els.map((e) => [e.tagName, e.textContent, e.className, e.title]),
        );
      assert.deepEqual(await actions(flag), [
        ["BUTTON", "Acknowledge", "btn primary", ""],
        ["SPAN", "Archived", "chip retro-chip is-archived", "This job has left the board."],
      ]);
      assert.equal(await flag.$("a.btn"), null);
      assert.deepEqual((await actions(await rowOf(page, FLAG)))[1], ["A", "Open job", "btn", ""]);
      if (SHOTS)
        await page.screenshot({
          path: `${SHOTS}/after-inbox-red-flag-archived-desktop.png`,
          fullPage: true,
        });
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("a job the slim board left out links Open job", async () => {
      const { page, errors } = await openPage({ list: [R1, R5], slimBody: SLIM_BODY });
      await rowOf(page, "Recover the sample host");
      const flag = await rowOf(page, "no-verify in 0990-sample-gone");
      assert.deepEqual(
        await flag.$$eval(".inbox-actions > *", (els) =>
          els.map((e) => [e.tagName, e.textContent, e.className, e.title]),
        ),
        [
          ["BUTTON", "Acknowledge", "btn primary", ""],
          ["A", "Open job", "btn", ""],
        ],
      );
      assert.equal(await flag.$eval("a.btn", (a) => a.getAttribute("href")), "#0990-sample-gone");
      assert.equal(await flag.$(".is-archived"), null);
      if (SHOTS) {
        await mkdir(SHOTS, { recursive: true });
        await page.screenshot({
          path: `${SHOTS}/after-inbox-red-flag-slim-desktop.png`,
          fullPage: true,
        });
      }
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("no Archived from a saved board copy", async () => {
      const { page, errors } = await openSavedCopy();
      const flag = await rowOf(page, "no-verify in 0990-sample-gone");
      assert.equal(await flag.$(".is-archived"), null);
      assert.deepEqual(
        await flag.$$eval(".inbox-actions > *", (els) => els.map((e) => e.textContent)),
        ["Acknowledge", "Open job"],
      );
      assert.deepEqual(
        await (
          await rowOf(page, FLAG)
        ).$$eval(".inbox-actions > *", (els) => els.map((e) => e.textContent)),
        ["Acknowledge", "Open job"],
      );
      if (SHOTS)
        await page.screenshot({
          path: `${SHOTS}/after-inbox-red-flag-saved-copy-desktop.png`,
          fullPage: true,
        });
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("open job link", async () => {
      const { page, errors } = await openPage();
      const flag = await rowOf(page, FLAG);
      assert.equal(await flag.$eval("a.btn", (a) => a.getAttribute("href")), "#1017-add-x");
      await flag.$eval("a.btn", (a) => a.click());
      await page.waitForFunction(
        () => document.querySelector("#d-meta")?.textContent.includes("1017-add-x"),
        wait,
      );
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("acknowledge refused", async () => {
      const { page, errors, posted } = await openPage({ ack: [409, REFUSED] });
      const flag = await rowOf(page, FLAG);
      await flag.$eval("[data-inbox-flag-ack]", (b) => b.click());
      await status(page, "Could not acknowledge: " + REFUSED);
      assert.equal(posted.length, 1);
      await page.waitForFunction(
        () => document.querySelector("#inbox-list [data-inbox-flag-ack]")?.disabled === false,
        wait,
      );
      assert.deepEqual(await rows(page), [
        ["Needs recovery", "Recover the sample host"],
        ["Red flag", FLAG],
      ]);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("a failed reread keeps the flags", async () => {
      const { page, errors, state } = await openPage();
      await rowOf(page, FLAG);
      state.list = 500;
      await page.evaluate(() => refreshAuditFlags());
      await status(page, "Could not refresh red flags, so red flag rows may be out of date.");
      assert.deepEqual(await rows(page), [
        ["Needs recovery", "Recover the sample host"],
        ["Red flag", FLAG],
      ]);
      state.list = ROWS;
      await page.evaluate(() => refreshAuditFlags());
      await status(page, "");
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await it("flags fail to load", async () => {
      const { page, errors } = await openPage({ list: 500 });
      await status(page, LOAD_FAILED);
      assert.deepEqual(await rows(page), [["Needs recovery", "Recover the sample host"]]);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });
  });
});

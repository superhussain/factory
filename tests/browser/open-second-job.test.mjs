// Opening a second job while the first still loads or saves: the address and the drawer end on the second.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import {
  withBrowserFixture,
  seedProject,
  seedBoard,
  controlBoardPolling,
} from "../support/browser-server.mjs";
import { waitForBoard, openJobActions } from "../support/board-ready.cjs";

const wait = { polling: 50, timeout: 10000 };
const at = (n) => new Date(Date.UTC(2026, 0, 1) + n * 3600000).toISOString();
const row = (id, title, stage, extra = {}) => ({
  id,
  project: "sample",
  title,
  stage,
  updated: at(40),
  ...extra,
});
const NEEDS =
  "# Pick a path\n\n## Question: Path\nWhich path?\nPick: one\n- Fast: ship now.\n- Careful: wait.\n";
const FOUR_QUESTIONS =
  "# Pick many\n" +
  ["Path", "Name", "Color", "Size"]
    .map((q) => `\n## Question: ${q}\nWhich one?\nPick: one\n- Fast: ship now.\n- Careful: wait.\n`)
    .join("");
// Waits for the board status message to read exactly this and be on screen.
const toast = (page, text) =>
  page.waitForFunction(
    (want) => {
      const el = document.getElementById("board-status");
      return el.textContent === want && el.checkVisibility();
    },
    wait,
    text,
  );
const ARCHIVED = row("412-fix-login", "Fix login", "merged", { done: at(1) });
const BOARD = [
  row("600-add-export", "Add export", "build"),
  row("601-fix-sync", "Fix sync", "build"),
  row("602-pick-path", "Pick path", "needs-human", { needs: "answer at #602-pick-path/needs" }),
  row("603-new-idea", "Old idea", "idea", { idea: "Old idea" }),
  row("604-pick-name", "Pick name", "needs-human", { needs: "answer at #604-pick-name/needs" }),
  row("605-pick-color", "Pick color", "needs-human", { needs: "answer at #605-pick-color/needs" }),
  row("606-pick-many", "Pick many", "needs-human", { needs: "answer at #606-pick-many/needs" }),
  row("607-pick-one", "Pick one", "needs-human", { needs: "answer at #607-pick-one/needs" }),
  ...Array.from({ length: 30 }, (_, n) =>
    row(`${500 + n}-merged`, `Merged ${500 + n}`, "merged", { updated: at(n), done: at(n) }),
  ),
];
const FILES = {
  "600-add-export/spec.md": "# Export spec\n",
  "600-add-export/build.md": "# Export build\n",
  "601-fix-sync/spec.md": "# Sync spec\n",
  "602-pick-path/needs.md": NEEDS,
  "604-pick-name/needs.md": NEEDS,
  "604-pick-name/spec.md": "# Name spec\n",
  "605-pick-color/needs.md": NEEDS,
  "606-pick-many/needs.md": FOUR_QUESTIONS,
  "607-pick-one/needs.md": NEEDS + "- Later: skip it.\n",
};

test("opening a second job keeps it open", { timeout: 180000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, BOARD);
    for (const [path, body] of Object.entries(FILES)) {
      const response = await fetch(`${origin}/api/jobs/sample/${path}`, {
        method: "PUT",
        headers: { "If-None-Match": "*", "Content-Type": "text/markdown" },
        body,
      });
      assert.equal(response.status, 200, path);
    }

    // hold(method, path) parks every matching request. It resolves to a release function once the first one arrives.
    // release(response) answers the parked requests with that response instead of the server's.
    const open = async (hash) => {
      const page = await (await browser.createBrowserContext()).newPage();
      page.setDefaultTimeout(10000);
      await page.setViewport({ width: 1280, height: 900 });
      const errors = [];
      page.on("pageerror", (error) => errors.push(String(error)));
      const holds = [];
      await controlBoardPolling(page);
      await page.setBypassServiceWorker(true);
      await page.setRequestInterception(true);
      page.on("request", (request) => {
        const url = new URL(request.url());
        const archived = url.pathname === "/api/board/archive" && {
          status: 200,
          contentType: "application/json",
          body: JSON.stringify({ jobs: [ARCHIVED] }),
        };
        const send = (response = archived) =>
          response ? request.respond(response) : request.continue();
        const held = holds.find((h) => h.method === request.method() && h.path === url.pathname);
        if (!held) return send();
        held.parked.push(send);
        held.arrived();
      });
      const hold = async (method, path) => {
        const { promise, resolve } = Promise.withResolvers();
        const held = { method, path, parked: [], arrived: resolve };
        holds.push(held);
        const timer = setTimeout(() => resolve(`no ${method} ${path}`), 10000);
        const missing = await promise;
        clearTimeout(timer);
        if (missing) throw new Error(missing);
        return async (response) => {
          holds.splice(holds.indexOf(held), 1);
          for (const send of held.parked) await send(response);
        };
      };
      const go = (id) =>
        page.evaluate((h) => {
          location.hash = h;
        }, "#" + id);
      const shows = (title) =>
        page.waitForFunction(
          (text) => document.getElementById("d-title").textContent === text,
          wait,
          title,
        );
      const doc = (heading) =>
        page.waitForFunction(
          (text) => document.querySelector("#d-doc h1")?.textContent === text,
          wait,
          heading,
        );
      const submitAnswers = async () => {
        await page.waitForSelector("#needs-form", wait);
        await page.click('#needs-form input[value="0"]');
        await page.click("#ask-submit");
      };
      const ends = async (id, title) => {
        await page.waitForFunction((want) => openId === want && !filesLoading, wait, id);
        await new Promise((resolve) => setTimeout(resolve, 300));
        assert.equal((await page.evaluate(() => location.hash)).slice(1).split("/")[0], id);
        assert.equal(await page.$eval("#d-title", (el) => el.textContent), title);
        assert.deepEqual(errors, []);
        await page.close();
      };
      await page.goto(origin + "/" + hash, { waitUntil: "domcontentloaded" });
      await waitForBoard(page);
      return { page, hold, go, shows, doc, submitAnswers, ends };
    };

    await t.test("a late file load leaves the second job's address alone", async () => {
      const { page, hold, go, shows, doc, ends } = await open("");
      await page.evaluate(() => wantFullBoard());
      const file = hold("GET", "/jobs/sample/600-add-export/spec.md");
      await go("600-add-export");
      await shows("Add export");
      const releaseFile = await file;
      const archive = hold("GET", "/api/board/archive");
      await go("412-fix-login");
      const releaseArchive = await archive;
      await releaseFile();
      await doc("Export spec");
      assert.equal(await page.evaluate(() => location.hash), "#412-fix-login");
      await releaseArchive();
      await ends("412-fix-login", "Fix login");
    });

    await t.test("a tab click still updates the address", async () => {
      const { page, doc, ends } = await open("#600-add-export/spec");
      await doc("Export spec");
      await page.click('.tab[data-name="build.md"]');
      assert.equal(await page.evaluate(() => location.hash), "#600-add-export/build");
      await ends("600-add-export", "Add export");
    });

    await t.test("a job waiting on the full board does not replace the second job", async () => {
      const { hold, go, shows, ends } = await open("");
      const board = hold("GET", "/api/board");
      await go("500-merged");
      const release = await board;
      await go("601-fix-sync");
      await shows("Fix sync");
      await release();
      await ends("601-fix-sync", "Fix sync");
    });

    await t.test("a failed board update after saved answers names the first job", async () => {
      const { page, hold, go, shows, submitAnswers, ends } = await open("#602-pick-path/needs");
      const update = hold("PATCH", "/api/board");
      await submitAnswers();
      const release = await update;
      await go("601-fix-sync");
      await shows("Fix sync");
      await release({ status: 500, body: "synthetic failure" });
      await page.waitForFunction(
        () => document.getElementById("board-status").textContent.includes("602-pick-path"),
        wait,
      );
      assert.equal(await page.$eval("#board-status", (el) => el.checkVisibility()), true);
      await ends("601-fix-sync", "Fix sync");
    });

    await t.test("a board update that lands without its response shows no message", async () => {
      const { page, hold, go, shows, submitAnswers, ends } = await open("#605-pick-color/needs");
      const update = hold("PATCH", "/api/board");
      const sent = page.waitForRequest((r) => r.method() === "PATCH");
      await submitAnswers();
      const release = await update;
      await go("601-fix-sync");
      await shows("Fix sync");
      const landed = await fetch(`${origin}/api/board`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: (await sent).postData(),
      });
      assert.equal(landed.status, 200);
      await release({ status: 500, body: "synthetic failure" });
      await page.waitForFunction(() => !needsSaving, wait);
      assert.equal(await page.$eval("#board-status", (el) => el.hidden), true);
      await ends("601-fix-sync", "Fix sync");
    });

    await t.test(
      "answers that fail to save name the first job and free the second job's form",
      async () => {
        const { page, hold, go, shows, submitAnswers, ends } = await open("#604-pick-name/needs");
        const save = hold("PUT", "/api/jobs/sample/604-pick-name/answers.md");
        await submitAnswers();
        const release = await save;
        await go("602-pick-path");
        await shows("Pick path");
        await page.waitForSelector("#needs-form", wait);
        assert.equal(await page.$eval("#ask-status", (el) => el.textContent), "Saving answers.");
        await release({ status: 500, body: "synthetic failure" });
        await toast(
          page,
          "604-pick-name: Could not save answers (status 500). Your answers are kept.",
        );
        assert.equal(
          await page.$eval("#ask-status", (el) => el.textContent),
          "Answer every question to submit. 0 of 1 answered.",
        );
        await page.click('#needs-form input[value="0"]');
        assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), false);
        await ends("602-pick-path", "Pick path");
      },
    );

    await t.test(
      "answers that fail to save are reported on another tab of the same job",
      async () => {
        const { page, hold, submitAnswers, ends } = await open("#604-pick-name/needs");
        const save = hold("PUT", "/api/jobs/sample/604-pick-name/answers.md");
        await submitAnswers();
        const release = await save;
        await page.click('.tab[data-name="spec.md"]');
        await page.waitForFunction(() => !document.getElementById("needs-form"), wait);
        await release({ status: 500, body: "synthetic failure" });
        await toast(
          page,
          "604-pick-name: Could not save answers (status 500). Your answers are kept.",
        );
        await page.click('.tab[data-name="needs.md"]');
        await page.waitForSelector('#needs-form input[value="0"]:checked', wait);
        await ends("604-pick-name", "Pick name");
      },
    );

    await t.test("on a phone the message leaves Submit on the open form tappable", async () => {
      const { page, hold, go, shows, submitAnswers, ends } = await open("#604-pick-name/needs");
      await page.setViewport({ width: 390, height: 844 });
      const save = hold("PUT", "/api/jobs/sample/604-pick-name/answers.md");
      await submitAnswers();
      const release = await save;
      const openForm = async (id, title) => {
        await go(id);
        await shows(title);
        await page.waitForSelector("#needs-form", wait);
      };
      const measure = () =>
        page.evaluate(() => {
          const submit = document.getElementById("ask-submit");
          const status = document.getElementById("board-status").getBoundingClientRect();
          const { left, right, top, bottom } = submit.getBoundingClientRect();
          const space = document
            .getElementById("notify-toasts")
            .style.getPropertyValue("--board-status-space");
          return {
            hit: document.elementFromPoint((left + right) / 2, (top + bottom) / 2)?.id,
            overlaps: status.top < bottom && status.bottom > top,
            toastsClear: 16 + parseFloat(space) >= innerHeight - status.top + 7,
          };
        });
      const clear = { hit: "ask-submit", overlaps: false, toastsClear: true };
      await openForm("606-pick-many", "Pick many");
      await release({ status: 500, body: "synthetic failure" });
      await toast(
        page,
        "604-pick-name: Could not save answers (status 500). Your answers are kept.",
      );
      assert.deepEqual(await measure(), clear, "pinned answer bar");
      await openForm("607-pick-one", "Pick one");
      assert.deepEqual(await measure(), clear, "answer bar above the message's usual place");
      await openForm("606-pick-many", "Pick many");
      assert.deepEqual(await measure(), clear, "form opened while the message shows");
      await ends("606-pick-many", "Pick many");
    });

    await t.test("saved answers free the second job's own form", async () => {
      const { page, hold, go, shows, submitAnswers, ends } = await open("#604-pick-name/needs");
      const save = hold("PUT", "/api/jobs/sample/604-pick-name/answers.md");
      await submitAnswers();
      const release = await save;
      await go("602-pick-path");
      await shows("Pick path");
      const status = (saving) =>
        page.waitForFunction(
          (want) => {
            const el = document.getElementById("ask-status");
            return el && (el.textContent === "Saving answers.") === want;
          },
          wait,
          saving,
        );
      await status(true);
      await release();
      await status(false);
      await ends("602-pick-path", "Pick path");
    });

    await t.test("saved answers do not reopen the first job", async () => {
      const { page, hold, go, shows, submitAnswers, ends } = await open("#602-pick-path/needs");
      const save = hold("PUT", "/api/jobs/sample/602-pick-path/answers.md");
      await submitAnswers();
      const release = await save;
      await go("601-fix-sync");
      await shows("Fix sync");
      await release();
      await page.waitForFunction(() => !needsSaving, wait);
      assert.equal(await page.$eval("#board-status", (el) => el.hidden), true);
      await ends("601-fix-sync", "Fix sync");
    });

    await t.test("a saved idea edit leaves the second job's address alone", async () => {
      const { page, hold, go, shows, ends } = await open("#603-new-idea");
      await shows("Old idea");
      await page.evaluate(() => wantFullBoard());
      await openJobActions(page);
      await page.click("#d-edit-idea");
      await page.waitForSelector("#edit-idea-dlg[open]", wait);
      await page.$eval("#edit-idea-text", (el) => {
        el.value = "New idea text";
        el.dispatchEvent(new Event("input", { bubbles: true }));
      });
      const save = hold("PATCH", "/api/board");
      await page.click("#edit-idea-save");
      const releaseSave = await save;
      const archive = hold("GET", "/api/board/archive");
      await go("412-fix-login");
      const releaseArchive = await archive;
      const polled = page.waitForResponse((r) => new URL(r.url()).pathname === "/board.json");
      await releaseSave();
      await polled;
      // The save handler finishes right after its poll.
      await new Promise((resolve) => setTimeout(resolve, 300));
      assert.equal(await page.evaluate(() => location.hash), "#412-fix-login");
      await releaseArchive();
      await ends("412-fix-login", "Fix login");
    });
  });
});

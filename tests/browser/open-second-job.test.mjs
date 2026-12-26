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
const BACKLOG = `# Backlog

- [ ] sample: Long backlog item
  Recommend: approve

  ## Question: Scope
  Which jobs?
  Pick: one
  - Visible: the shown cards.
  - All: every card.

  ## Question: Columns
  Which columns?
  Pick: one
  - Title: the card title.
  - Stage: the stage name.
- [ ] sample: Short backlog item
- [ ] sample: Tall backlog item. ${"Synthetic detail to read first. ".repeat(60)}
`;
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
    const seeded = await fetch(origin + "/api/backlog", {
      method: "PUT",
      headers: { "Content-Type": "text/markdown", "If-None-Match": "*" },
      body: BACKLOG,
    });
    assert.equal(seeded.status, 200);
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

    // A phone with answers to 604 still saving. fail() makes that save fail and waits for the message.
    const openPhone = async () => {
      const opened = await open("#604-pick-name/needs");
      const { page, hold, go, submitAnswers } = opened;
      await page.setViewport({ width: 390, height: 844 });
      const save = hold("PUT", "/api/jobs/sample/604-pick-name/answers.md");
      await submitAnswers();
      const release = await save;
      const fail = async () => {
        await release({ status: 500, body: "synthetic failure" });
        await toast(
          page,
          "604-pick-name: Could not save answers (status 500). Your answers are kept.",
        );
      };
      const openForm = async (id, title) => {
        await go(id);
        await opened.shows(title);
        await page.waitForSelector("#needs-form", wait);
      };
      const openItem = async (text) => {
        await page.waitForFunction((t) => backlog.some((b) => b.raw.includes(t)), wait, text);
        await page.evaluate((t) => {
          location.hash = "#/backlog/" + backlog.find((b) => b.raw.includes(t)).key;
        }, text);
        await page.waitForFunction(
          (t) => openBacklogRaw?.includes(t) && document.getElementById("backlog-form"),
          wait,
          text,
        );
      };
      // Two frames let the size observers run before the boxes are read.
      const frames = () =>
        page.evaluate(
          () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
        );
      const submitClear = async (id, when) => {
        await frames();
        const seen = await page.evaluate((button) => {
          const status = document.getElementById("board-status").getBoundingClientRect();
          const { left, right, top, bottom } = document
            .getElementById(button)
            .getBoundingClientRect();
          return {
            hit: document.elementFromPoint((left + right) / 2, (top + bottom) / 2)?.id,
            shown: status.height > 0,
            overlaps: status.top < bottom && status.bottom > top,
          };
        }, id);
        assert.deepEqual(seen, { hit: id, shown: true, overlaps: false }, when);
      };
      // A real notification sits about 8 px above the message, less rounding.
      const toastClear = async (when) => {
        await page.evaluate(() =>
          showNotifyToast("spec", "#600-add-export", "Synthetic export", "600-add-export"),
        );
        await frames();
        const gap = await page.evaluate(() => {
          const top = document.getElementById("board-status").getBoundingClientRect().top;
          const shown = document.querySelector(".notify-toast").getBoundingClientRect();
          document.getElementById("notify-toasts").replaceChildren();
          return top - shown.bottom;
        });
        assert.ok(gap >= 7, `${when}: ${gap} px between the notification and the message`);
      };
      const statusBottom = async () => {
        await frames();
        return page.$eval("#board-status", (el) => el.getBoundingClientRect().bottom);
      };
      return { ...opened, fail, openForm, openItem, submitClear, toastClear, statusBottom };
    };

    await t.test("on a phone the message leaves Submit on the open form tappable", async () => {
      const { fail, openForm, submitClear, toastClear, ends } = await openPhone();
      await openForm("606-pick-many", "Pick many");
      await fail();
      await submitClear("ask-submit", "pinned answer bar");
      await toastClear("pinned answer bar");
      await openForm("607-pick-one", "Pick one");
      await submitClear("ask-submit", "answer bar above the message's usual place");
      await toastClear("answer bar above the message's usual place");
      await openForm("606-pick-many", "Pick many");
      await submitClear("ask-submit", "form opened while the message shows");
      await ends("606-pick-many", "Pick many");
    });

    await t.test("on a phone the message leaves Submit on a backlog item tappable", async () => {
      const { page, fail, openItem, submitClear, toastClear, statusBottom } = await openPhone();
      await openItem("Long backlog item");
      await fail();
      await submitClear("backlog-submit", "item open before the message");
      await toastClear("item open before the message");
      await openItem("Short backlog item");
      await openItem("Long backlog item");
      await submitClear("backlog-submit", "item opened while the message shows");
      await page.click("#d-close");
      assert.equal(await statusBottom(), 828, "message after the drawer closes");
      await page.close();
    });

    await t.test("on a phone the message moves when late triage pushes Submit down", async () => {
      const { page, hold, fail, openItem, submitClear, statusBottom } = await openPhone();
      const triage = hold("POST", "/api/backlog/triage/verdicts");
      await openItem("Short backlog item");
      const release = await triage;
      await fail();
      assert.equal(await statusBottom(), 828, "Submit is above the message's usual place");
      await submitClear("backlog-submit", "before triage");
      const verdict = {
        reason: "Synthetic reason. ".repeat(40),
        at: at(1),
        confidence: 50,
        threshold: 80,
      };
      await release({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ verdicts: [verdict] }),
      });
      await page.waitForSelector("#backlog-triage:not([hidden])", wait);
      await submitClear("backlog-submit", "after triage");
      assert.ok((await statusBottom()) < 828, "the message moved up");
      await page.close();
    });

    await t.test("on a phone the message moves when the person scrolls to Submit", async () => {
      const { page, fail, openItem, submitClear, statusBottom } = await openPhone();
      await openItem("Tall backlog item");
      const scrollDoc = (top) =>
        page.$eval(
          "#d-doc",
          (el, to) => {
            el.scrollTop = to ?? el.scrollHeight;
          },
          top,
        );
      await scrollDoc(0);
      await fail();
      assert.equal(await statusBottom(), 828, "Submit is below the screen");
      await scrollDoc(null);
      await submitClear("backlog-submit", "scrolled down to the form");
      await scrollDoc(0);
      assert.equal(await statusBottom(), 828, "scrolled back up");
      await page.close();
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

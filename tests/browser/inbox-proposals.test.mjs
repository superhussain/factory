// Inbox Pipeline proposal rows: retro's stage-note edits to person-only scopes, with Approve and
// Deny. The proposal routes are intercepted with the made-up running example.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import {
  withBrowserFixture,
  seedProject,
  seedBoard,
  blockLiveEvents,
} from "../support/browser-server.mjs";

const wait = { polling: 50 };
const RUN = "20261117T090000Z-a1b2c3";
const PROPOSAL = {
  id: `${RUN}-0`,
  scope: "global",
  stage: "build",
  note: "Read a file before your first Edit or Write to it.",
  base_note: "",
  summary: "Build note: read a file before the first edit",
  finding: "Agents Edit or Write without a prior Read",
  run: RUN,
  host: "host-a",
  proposed_at: "2026-11-17T09:04:00Z",
  current: "",
};
const PROJECT_PROPOSAL = {
  ...PROPOSAL,
  id: `${RUN}-1`,
  scope: "projects/sample",
  stage: "spec",
  note: "Name the test file for each criterion.",
  base_note: "Name the check.",
  summary: "Spec note: name the test file",
  finding: null,
  current: "Name the check.",
};
const FILE_RUN = "20261203T090000Z-d4e5f6";
const FILE_PROPOSAL = {
  id: `${FILE_RUN}-0`,
  kind: "file",
  file: "sample/notes.md",
  find: "- Run pnpm test.",
  replace: "- Run pnpm test:protocol for Worker changes.",
  summary: "Notes: name the Worker test command",
  finding: "Agents run the wrong test for Worker changes",
  run: FILE_RUN,
  host: "host-a",
  proposed_at: "2026-12-03T09:04:00Z",
  context: {
    before: "\n- Use synthetic data in every test.\n- Keep fixtures under tests/fixtures.\n",
    after: "\n- Keep the dev server on port 8221.\n- Name each capture by its view.\n",
  },
};
const THREAT_MODEL_LINE =
  "This edit can change the threat model, which tells reviewers which security findings to drop.";
const BACKLOG = "# Backlog\n\n- [ ] sample: Cache the sample report\n";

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

test("inbox pipeline proposals", { timeout: 240000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, [
      {
        id: "046-sample-human",
        project: "sample",
        title: "Recover the sample host",
        stage: "needs-human",
        updated: "2026-01-01T00:00:00Z",
      },
    ]);
    await seedBacklog(origin, BACKLOG);

    const postsOf = new WeakMap();
    // answers maps "approve" and "deny" to [status, body]; list is the GET answer or a status.
    // flagsReady holds the red flags answer, so a test picks when its late redraw comes.
    const openPage = async ({
      list = [PROPOSAL, PROJECT_PROPOSAL],
      answers = {},
      flagsReady = Promise.resolve(),
      viewport = { width: 1280, height: 900 },
    } = {}) => {
      const page = await (await browser.createBrowserContext()).newPage();
      const decided = [];
      postsOf.set(page, decided);
      const state = { list };
      await blockLiveEvents(page);
      await page.setBypassServiceWorker(true);
      await page.setRequestInterception(true);
      page.on("request", (request) => {
        const path = new URL(request.url()).pathname;
        if (path === "/api/pipeline/proposals" && request.method() === "GET")
          return typeof state.list === "number"
            ? request.respond({ status: state.list, contentType: "text/plain", body: "down" })
            : request.respond({
                status: 200,
                contentType: "application/json",
                // A list answers as the Worker does; any other value is the whole body.
                body: JSON.stringify(
                  Array.isArray(state.list) ? { proposals: state.list } : state.list,
                ),
              });
        if (path.startsWith("/api/pipeline/proposals/") && request.method() === "POST") {
          const { decision } = JSON.parse(request.postData());
          decided.push([path.slice("/api/pipeline/proposals/".length), decision]);
          const [status, body] = answers[decision];
          return request.respond({
            status,
            contentType: status === 200 ? "application/json" : "text/plain",
            body: typeof body === "string" ? body : JSON.stringify(body),
          });
        }
        if (path === "/api/audit-flags") return flagsReady.then(() => request.continue());
        return request.continue();
      });
      await page.setViewport(viewport);
      const errors = [];
      page.on("pageerror", (error) => errors.push(String(error)));
      await page.goto(origin + "/#/inbox", { waitUntil: "domcontentloaded" });
      return { page, errors, decided, state };
    };
    const rows = (page) =>
      page.$$eval("#inbox-list .inbox-item", (items) =>
        items.map((item) =>
          [".inbox-kind", ".inbox-title"].map((sel) => item.querySelector(sel).textContent),
        ),
      );
    const proposalRow = (page, title) =>
      page.waitForFunction(
        (t) =>
          [...document.querySelectorAll("#inbox-list .inbox-item")].find(
            (el) => el.querySelector(".inbox-title").textContent === t,
          ),
        wait,
        title,
      );
    // Finds and clicks in one page task. A redraw replaces every row, so a click on a row handle
    // found earlier can land on a removed button and post nothing.
    const clickRow = (page, title, selector) =>
      page.waitForFunction(
        (t, sel) => {
          const target = [...document.querySelectorAll("#inbox-list .inbox-item")]
            .find((el) => el.querySelector(".inbox-title").textContent === t)
            ?.querySelector(sel);
          target?.click();
          return Boolean(target);
        },
        wait,
        title,
        selector,
      );
    const status = async (page, text) => {
      try {
        await page.waitForFunction(
          (s) => document.getElementById("inbox-status").textContent === s,
          wait,
          text,
        );
      } catch (error) {
        const shown = await page.$eval("#inbox-status", (el) => el.textContent).catch(String);
        throw new Error(
          `#inbox-status shows ${JSON.stringify(shown)}, not ${JSON.stringify(text)}; decided posts: ${JSON.stringify(postsOf.get(page))}`,
          { cause: error },
        );
      }
    };

    await t.test("rows sit after recoveries, oldest first, with the spec copy", async () => {
      const { page, errors } = await openPage();
      const row = await proposalRow(page, PROPOSAL.summary);
      assert.deepEqual(await rows(page), [
        ["Needs recovery", "Recover the sample host"],
        ["Pipeline proposal", PROPOSAL.summary],
        ["Pipeline proposal", PROJECT_PROPOSAL.summary],
        ["Backlog decision", "Cache the sample report"],
      ]);
      assert.deepEqual(await row.$$eval(".inbox-meta", (ps) => ps.map((p) => p.textContent)), [
        `All projects · Stage: build · Fixes: ${PROPOSAL.finding} · Retro run ${RUN}`,
        "Approve saves this as the next pipeline version. Restore undoes it in Settings, Pipeline.",
      ]);
      assert.equal(await row.$eval("summary", (s) => s.textContent), "Show the note");
      assert.equal(await row.$eval("details", (d) => d.open), false);
      assert.deepEqual(await row.$$eval("dt, dd", (els) => els.map((el) => el.textContent)), [
        "Now",
        "(empty)",
        "Proposed",
        PROPOSAL.note,
      ]);
      assert.deepEqual(
        await row.$$eval(".inbox-actions > *", (els) =>
          els.map((el) => [el.tagName, el.textContent, el.className]),
        ),
        [
          ["BUTTON", "Approve", "btn primary"],
          ["BUTTON", "Deny", "btn"],
        ],
      );
      const project = await proposalRow(page, PROJECT_PROPOSAL.summary);
      assert.equal(
        await project.$eval(".inbox-meta", (p) => p.textContent),
        `Synthetic sample · Stage: spec · Retro run ${RUN}`,
      );
      assert.deepEqual(await project.$$eval("dd", (els) => els.map((el) => el.textContent)), [
        "Name the check.",
        PROJECT_PROPOSAL.note,
      ]);
      assert.equal(
        await page.$eval("#inbox-link", (el) => el.getAttribute("aria-label")),
        "Inbox, 4 waiting",
      );
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await t.test("Approve posts the decision and reports the saved version", async () => {
      const { page, errors, decided } = await openPage({
        answers: { approve: [200, { scope: "global", version: 11, saved: true }] },
      });
      await clickRow(page, PROPOSAL.summary, "[data-inbox-proposal=approve]");
      await status(page, "Saved global pipeline version 11.");
      assert.deepEqual(decided, [[PROPOSAL.id, "approve"]]);
      assert.equal((await rows(page)).filter(([kind]) => kind === "Pipeline proposal").length, 1);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await t.test("an approve already saved says so", async () => {
      const { page } = await openPage({
        answers: { approve: [200, { scope: "global", version: 11, saved: false }] },
      });
      await clickRow(page, PROPOSAL.summary, "[data-inbox-proposal=approve]");
      await status(page, "Already saved as global pipeline version 11.");
      await page.browserContext().close();
    });

    await t.test("Deny posts the decision and says the pipeline did not change", async () => {
      const flags = Promise.withResolvers();
      const { page, decided } = await openPage({
        answers: { deny: [200, { id: PROJECT_PROPOSAL.id, denied: true }] },
        flagsReady: flags.promise,
      });
      const row = await proposalRow(page, PROJECT_PROPOSAL.summary);
      await clickRow(page, PROPOSAL.summary, "summary");
      await page.waitForFunction(() => proposalOpen.size === 1, wait);
      // The red flags answer redraws the list with the note open, which detaches the row found above.
      flags.resolve();
      await page.waitForFunction((el) => !el.isConnected, wait, row);
      await clickRow(page, PROJECT_PROPOSAL.summary, "[data-inbox-proposal=deny]");
      await status(page, "Denied. The pipeline did not change.");
      assert.deepEqual(decided, [[PROJECT_PROPOSAL.id, "deny"]]);
      assert.deepEqual(
        (await rows(page)).map(([, title]) => title),
        ["Recover the sample host", PROPOSAL.summary, "Cache the sample report"],
      );
      assert.equal(
        await (await proposalRow(page, PROPOSAL.summary)).$eval("details", (d) => d.open),
        true,
        "the other row's note stays open after the list redraws",
      );
      await page.browserContext().close();
    });

    const touch = { width: 390, height: 844, hasTouch: true, isMobile: true };
    // Presses a control by mouse, touch or Space, and returns its release.
    const press = async (page, el, input) => {
      await el.scrollIntoView();
      const { x, y } = await el.clickablePoint();
      if (input === "touch") {
        await page.touchscreen.touchStart(x, y);
        return () => page.touchscreen.touchEnd();
      }
      if (input === "Space") {
        await el.focus();
        await page.keyboard.down("Space");
        return () => page.keyboard.up("Space");
      }
      await page.mouse.move(x, y);
      await page.mouse.down();
      return () => page.mouse.up();
    };

    await t.test("a press on Deny survives a redraw before its release", async (t) => {
      for (const input of ["mouse", "touch", "Space"]) {
        await t.test(input, async () => {
          const { page, errors, decided, state } = await openPage({
            answers: { deny: [200, { id: PROJECT_PROPOSAL.id, denied: true }] },
            viewport: input === "touch" ? touch : undefined,
          });
          await proposalRow(page, PROJECT_PROPOSAL.summary);
          await page.waitForNetworkIdle({ idleTime: 250 });
          const row = await proposalRow(page, PROJECT_PROPOSAL.summary);
          const release = await press(page, await row.$("[data-inbox-proposal=deny]"), input);
          // The reread drops the row above, so a redraw now would also move this one.
          state.list = [PROJECT_PROPOSAL];
          await page.evaluate(() => loadProposals());
          await release();
          await status(page, "Denied. The pipeline did not change.");
          assert.deepEqual(decided, [[PROJECT_PROPOSAL.id, "deny"]]);
          assert.deepEqual(
            (await rows(page)).map(([, title]) => title),
            ["Recover the sample host", "Cache the sample report"],
          );
          assert.deepEqual(errors, []);
          await page.browserContext().close();
        });
      }
    });

    await t.test("a press on Show the note survives a redraw before its release", async (t) => {
      for (const input of ["mouse", "touch", "Space"]) {
        await t.test(input, async () => {
          const { page, errors, state } = await openPage({
            viewport: input === "touch" ? touch : undefined,
          });
          await proposalRow(page, PROJECT_PROPOSAL.summary);
          await page.waitForNetworkIdle({ idleTime: 250 });
          const row = await proposalRow(page, PROJECT_PROPOSAL.summary);
          // The row that leaves has its own note open, which must not be kept.
          await clickRow(page, PROPOSAL.summary, "summary");
          await page.waitForFunction(() => proposalOpen.size === 1, wait);
          const release = await press(page, await row.$("summary"), input);
          state.list = [PROJECT_PROPOSAL];
          await page.evaluate(() => loadProposals());
          await release();
          await page.waitForFunction((el) => !el.isConnected, wait, row);
          const redrawn = await proposalRow(page, PROJECT_PROPOSAL.summary);
          assert.equal(await redrawn.$eval("details", (d) => d.open), true, "the note opens");
          assert.deepEqual(await page.evaluate(() => [...proposalOpen]), [PROJECT_PROPOSAL.id]);
          assert.deepEqual(errors, []);
          await page.browserContext().close();
        });
      }
    });

    await t.test("Escape from Rework returns focus to it after a held redraw", async () => {
      const { page, errors, state } = await openPage();
      await proposalRow(page, PROPOSAL.summary);
      await page.waitForNetworkIdle({ idleTime: 250 });
      const rework = await page.$("#inbox-list [data-inbox-rework]");
      const release = await press(page, rework, "Space");
      state.list = [PROJECT_PROPOSAL];
      await page.evaluate(() => loadProposals());
      await release();
      await page.waitForFunction((el) => !el.isConnected, wait, rework);
      await page.waitForSelector("#rework-dlg[open]", wait);
      await page.keyboard.press("Escape");
      await page.waitForFunction(() => !document.querySelector("#rework-dlg").open, wait);
      assert.equal(
        await page.evaluate(() => document.activeElement.dataset.inboxRework),
        "046-sample-human",
      );
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await t.test(
      "a press released off the button posts nothing, then the list redraws",
      async () => {
        const { page, errors, decided, state } = await openPage();
        await proposalRow(page, PROJECT_PROPOSAL.summary);
        await page.waitForNetworkIdle({ idleTime: 250 });
        const row = await proposalRow(page, PROJECT_PROPOSAL.summary);
        const deny = await row.$("[data-inbox-proposal=deny]");
        const { x, y } = await deny.clickablePoint();
        await page.mouse.move(x, y);
        await page.mouse.down();
        state.list = [PROJECT_PROPOSAL];
        await page.evaluate(() => loadProposals());
        assert.equal(await deny.evaluate((el) => el.isConnected), true, "the list waits");
        await page.mouse.move(5, 5);
        await page.mouse.up();
        await page.waitForFunction((el) => !el.isConnected, wait, deny);
        assert.deepEqual(
          (await rows(page)).map(([, title]) => title),
          ["Recover the sample host", PROJECT_PROPOSAL.summary, "Cache the sample report"],
        );
        assert.deepEqual(decided, []);
        assert.deepEqual(errors, []);
        await page.browserContext().close();
      },
    );

    await t.test("a proposal decided elsewhere leaves the list after a refusal", async () => {
      const missing = `no open proposal ${PROPOSAL.id}`;
      const { page, state } = await openPage({ answers: { approve: [404, missing] } });
      await proposalRow(page, PROPOSAL.summary);
      state.list = [PROJECT_PROPOSAL];
      await clickRow(page, PROPOSAL.summary, "[data-inbox-proposal=approve]");
      await status(page, missing);
      await page.waitForFunction(
        (t) =>
          ![...document.querySelectorAll("#inbox-list .inbox-title")].some(
            (el) => el.textContent === t,
          ),
        wait,
        PROPOSAL.summary,
      );
      await proposalRow(page, PROJECT_PROPOSAL.summary);
      await page.browserContext().close();
    });

    await t.test("a refused decision shows the Worker's answer and keeps the row", async () => {
      const refusal =
        "the build note changed after retro proposed this; deny it and let the next retro propose again";
      const { page } = await openPage({ answers: { approve: [409, refusal] } });
      await clickRow(page, PROPOSAL.summary, "[data-inbox-proposal=approve]");
      await status(page, refusal);
      await proposalRow(page, PROPOSAL.summary);
      assert.equal(
        await page.$eval("#inbox-list [data-inbox-proposal=approve]", (b) => b.disabled),
        false,
      );
      await page.browserContext().close();
    });

    await t.test(
      "a failed load or a body with no list says so and shows no proposal rows",
      async () => {
        // 503, then a 200 whose body has no proposals list.
        for (const list of [503, {}]) {
          const { page, errors } = await openPage({ list });
          await status(
            page,
            "Could not load pipeline proposals. They show again on the next refresh.",
          );
          assert.deepEqual(await rows(page), [
            ["Needs recovery", "Recover the sample host"],
            ["Backlog decision", "Cache the sample report"],
          ]);
          assert.deepEqual(errors, []);
          await page.browserContext().close();
        }
      },
    );

    await t.test("a redraw keeps focus on an open Show the note toggle", async () => {
      const { page, errors, decided, state } = await openPage({
        answers: { approve: [200, { scope: "global", version: 11, saved: true }] },
      });
      await page.waitForFunction(
        (t) => {
          const summary = [...document.querySelectorAll("#inbox-list .inbox-item")]
            .find((el) => el.querySelector(".inbox-title").textContent === t)
            ?.querySelector("summary");
          summary?.focus();
          return Boolean(summary);
        },
        wait,
        PROPOSAL.summary,
      );
      await page.keyboard.press("Space");
      assert.equal(
        await (await proposalRow(page, PROPOSAL.summary)).$eval("details", (d) => d.open),
        true,
      );
      // A poll rereads the list; the other proposal's new summary forces a redraw.
      state.list = [PROPOSAL, { ...PROJECT_PROPOSAL, summary: "Spec note: renamed" }];
      await page.evaluate(() => loadProposals());
      await proposalRow(page, "Spec note: renamed");
      assert.equal(
        await page.evaluate(
          () =>
            document.activeElement.matches(".inbox-proposal-note > summary") &&
            document.activeElement.parentElement.dataset.id,
        ),
        PROPOSAL.id,
      );
      await page.keyboard.press("Space");
      assert.equal(
        await (await proposalRow(page, PROPOSAL.summary)).$eval("details", (d) => d.open),
        false,
      );
      assert.deepEqual(decided, []);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await t.test("a decided proposal leaves proposalOpen", async () => {
      const { page, errors, state } = await openPage();
      await clickRow(page, PROPOSAL.summary, "summary");
      await page.waitForFunction(() => proposalOpen.size === 1, wait);
      assert.deepEqual(await page.evaluate(() => [...proposalOpen]), [PROPOSAL.id]);
      state.list = [PROJECT_PROPOSAL];
      await page.evaluate(() => loadProposals());
      assert.deepEqual(await page.evaluate(() => [...proposalOpen]), []);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await t.test("a file proposal shows Find and Replace with, then its own status", async () => {
      const { page, errors, decided } = await openPage({
        list: [FILE_PROPOSAL],
        answers: {
          approve: [200, { file: FILE_PROPOSAL.file, version: 5, saved: true }],
        },
      });
      const row = await proposalRow(page, FILE_PROPOSAL.summary);
      assert.equal(await row.$eval(".inbox-kind", (el) => el.textContent), "Pipeline proposal");
      assert.deepEqual(await row.$$eval(".inbox-meta", (ps) => ps.map((p) => p.textContent)), [
        `Synthetic sample · File: notes.md · Fixes: ${FILE_PROPOSAL.finding} · Retro run ${FILE_RUN}`,
        "Approve saves this as the next version of notes.md. Restore undoes it in Settings, Projects.",
      ]);
      assert.equal(await row.$eval("summary", (s) => s.textContent), "Show the change");
      assert.deepEqual(await row.$$eval("dt, dd", (els) => els.map((el) => el.textContent)), [
        "In notes.md",
        FILE_PROPOSAL.context.before + FILE_PROPOSAL.find + FILE_PROPOSAL.context.after,
        "Find",
        FILE_PROPOSAL.find,
        "Replace with",
        FILE_PROPOSAL.replace,
      ]);
      assert.equal(await row.$eval("mark", (m) => m.textContent), FILE_PROPOSAL.find);
      await clickRow(page, FILE_PROPOSAL.summary, "[data-inbox-proposal=approve]");
      await status(page, "Saved sample/notes.md version 5.");
      assert.deepEqual(decided, [[FILE_PROPOSAL.id, "approve"]]);
      assert.deepEqual(errors, []);
      await page.browserContext().close();

      const empty = await openPage({
        list: [{ ...FILE_PROPOSAL, replace: "", context: null }],
        answers: { deny: [200, { id: FILE_PROPOSAL.id, denied: true }] },
      });
      const emptyRow = await proposalRow(empty.page, FILE_PROPOSAL.summary);
      assert.deepEqual(await emptyRow.$$eval("dd", (els) => els.map((el) => el.textContent)), [
        "notes.md changed, and Find no longer matches it exactly once. Approve will fail, so deny it.",
        FILE_PROPOSAL.find,
        "(empty)",
      ]);
      assert.equal(await emptyRow.$eval("dd", (dd) => getComputedStyle(dd).fontWeight), "600");
      await clickRow(empty.page, FILE_PROPOSAL.summary, "[data-inbox-proposal=deny]");
      await status(empty.page, "Denied. The file did not change.");
      assert.deepEqual(empty.errors, []);
      await empty.page.browserContext().close();
    });

    await t.test("a proposal that changes the threat model says so before Approve", async () => {
      const file = "sample/project.md";
      const flagged = { ...FILE_PROPOSAL, file, threat_model: true };
      const plain = { ...FILE_PROPOSAL, file, id: `${FILE_RUN}-1`, summary: "Project file: UX" };
      const { page, errors } = await openPage({ list: [flagged, plain] });
      const row = await proposalRow(page, flagged.summary);
      assert.equal(await row.$eval("details", (d) => d.open), false);
      const line = await row.$(".inbox-threat-model");
      assert.equal(await line.evaluate((el) => el.textContent), THREAT_MODEL_LINE);
      assert.equal(await line.isVisible(), true);
      assert.equal(
        await row.$eval(
          "[data-inbox-proposal=approve]",
          (b) => document.getElementById(b.getAttribute("aria-describedby")).textContent,
        ),
        THREAT_MODEL_LINE,
      );
      const other = await proposalRow(page, plain.summary);
      assert.equal(await other.$(".inbox-threat-model"), null);
      assert.equal(await other.$("[aria-describedby]"), null);
      assert.deepEqual(errors, []);
      await page.browserContext().close();
    });

    await t.test("Right and Left arrows skip proposal rows", async () => {
      const { page } = await openPage();
      await clickRow(page, "Recover the sample host", 'a[href="#046-sample-human"]');
      await page.waitForFunction(
        () => document.querySelector("#d-meta")?.textContent.includes("046-sample-human"),
        wait,
      );
      await page.keyboard.press("ArrowRight");
      await page.waitForFunction(
        () =>
          /^#\/backlog\/[0-9a-f]{12}$/.test(location.hash) &&
          document.querySelector("#d-title").textContent === "Backlog item" &&
          document.activeElement.getAttribute("href") === location.hash,
        wait,
      );
      await page.waitForNetworkIdle({ idleTime: 250 });
      await page.keyboard.press("ArrowLeft");
      await page.waitForFunction(() => location.hash === "#046-sample-human", wait);
      await page.browserContext().close();
    });
  });
});

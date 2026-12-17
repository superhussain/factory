// The needs tab renders needs.md as a question form, keeps a draft in localStorage, and
// submits answers.md through the job-file PUT, all against one owned local Worker.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";

const SEED = "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n";
const NEEDS = `# Pick a release path for the synthetic sample

The sample job stopped because two choices need a human.

## Steps
1. Run \`echo one\`.

## Question: Release path
Which path should the sample take?
Pick: one
- Fast (recommended): ship now, with less soak time.
- Careful: wait a day and watch the metrics.

## Question: Extras
Which extras should ship with it?
Pick: many
- Docs: write the docs.
- Tests: add more tests.
- Metrics

## When you are done
Run \`factory resume 001-needs\`.
`;
const SHA = createHash("sha256").update(NEEDS).digest("hex").slice(0, 12);
const MALFORMED = "# Broken ask\n\n## Question: Only one option\nWhich?\nPick: one\n- Alone\n";
const STEPS =
  "# Do this by hand\n\n## Steps\n1. Run `echo hi`.\n\n## When you are done\nRun `echo done`.\n";
const job = (id, stage, extra = {}) => ({
  id,
  project: "sample",
  title: "Synthetic " + id,
  stage,
  updated: "2026-01-01T00:00:00Z",
  ...extra,
});
const JOBS = [
  job("001-needs", "needs-human", { needs: "answer the questions" }),
  job("002-bad", "needs-human", { needs: "answer" }),
  job("003-steps", "needs-human", { needs: "do the steps" }),
  job("004-done", "spec"),
  job("005-conflict", "needs-human", { needs: "answer the questions" }),
  job("006-build", "build", { needs: "answer the questions at #006-build/needs" }),
  job("007-other", "build", { needs: "approve spec.md" }),
  job("008-fail", "build", { needs: "answer the questions at #008-fail/needs" }),
  job("009-human", "needs-human", { needs: "answer the questions at #009-human/needs" }),
  job("010-gate", "needs-human", {
    note: "gate: spec-approval",
    needs: "answer the questions at #010-gate/needs",
  }),
  job("011-late", "needs-human", { needs: "answer the questions at #011-late/needs" }),
  job("012-late-gate", "needs-human", {
    note: "gate: spec-approval",
    needs: "answer the questions at #012-late-gate/needs",
  }),
  job("013-edit", "build", { needs: "answer the questions at #013-edit/needs" }),
  job("014-edit-done", "build", { needs: "answer the questions at #014-edit-done/needs" }),
];
const wait = { polling: 50 };

async function putFile(origin, id, name, body) {
  const path = `/api/jobs/sample/${id}/${name}`;
  const current = await fetch(origin + path);
  const condition = current.ok
    ? { "If-Match": current.headers.get("ETag") }
    : { "If-None-Match": "*" };
  const r = await fetch(origin + path, { method: "PUT", headers: condition, body });
  assert.equal(r.status, 200, path);
}

const boardJob = async (origin, id) =>
  (await (await fetch(origin + "/api/board")).json()).jobs.find((j) => j.id === id);

const answersText = async (origin, id) =>
  (await fetch(`${origin}/jobs/sample/${id}/answers.md`, { cache: "no-store" })).text();

const expectedAnswers = (now, picks, other) =>
  `# Answers

For needs.md sha256 ${SHA}, submitted ${now} from the dashboard.

## Question 1: Release path

Which path should the sample take?

Pick: one

- [${picks[0]}] Fast (recommended): ship now, with less soak time.
- [${picks[1]}] Careful: wait a day and watch the metrics.

Other: none

## Question 2: Extras

Which extras should ship with it?

Pick: many

- [${picks[2]}] Docs: write the docs.
- [${picks[3]}] Tests: add more tests.
- [${picks[4]}] Metrics

${other}
`;

test("needs you form", { timeout: 180000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(origin, "sample", SEED);
    await seedBoard(origin, JOBS);
    for (const j of JOBS) await putFile(origin, j.id, "spec.md", "# Spec\n\nSynthetic spec.\n");
    await putFile(origin, "001-needs", "needs.md", NEEDS);
    await putFile(origin, "002-bad", "needs.md", MALFORMED);
    await putFile(origin, "003-steps", "needs.md", STEPS);
    await putFile(origin, "004-done", "needs.md", NEEDS);
    await putFile(origin, "005-conflict", "needs.md", NEEDS);
    for (const id of [
      "006-build",
      "007-other",
      "008-fail",
      "009-human",
      "010-gate",
      "011-late",
      "012-late-gate",
      "013-edit",
      "014-edit-done",
    ])
      await putFile(origin, id, "needs.md", NEEDS);
    const context = await browser.createBrowserContext();
    const page = await context.newPage();
    await page.setViewport({ width: 1280, height: 900 });
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    const open = async (hash) => {
      await page.goto(origin + "/", { waitUntil: "load" });
      await page.evaluate((h) => {
        location.hash = h;
      }, hash);
      await page.waitForFunction(() => document.querySelector("#d-doc h1, #d-doc form"), wait);
    };
    const tab = () => page.$eval(".tab.active", (el) => el.dataset.name);
    const status = () => page.$eval("#ask-status", (el) => el.textContent);
    const fillAndSubmit = async (hash) => {
      await open(hash);
      await page.click("fieldset.ask:nth-of-type(1) input");
      await page.type("fieldset.ask:nth-of-type(2) textarea", "None");
      await page.click("#ask-submit");
    };
    const readOnly = /This job is no longer waiting on you\. The form is read-only\./;

    await t.test("form renders", async () => {
      await open("001-needs");
      assert.equal(await tab(), "needs.md");
      assert.equal(await page.$$eval("fieldset.ask", (e) => e.length), 2);
      assert.equal(
        await page.$$eval("fieldset.ask:nth-of-type(1) input[type=radio]", (e) => e.length),
        2,
      );
      assert.equal(
        await page.$$eval("fieldset.ask:nth-of-type(2) input[type=checkbox]", (e) => e.length),
        3,
      );
      assert.deepEqual(await page.$$eval(".ask-rec", (e) => e.map((x) => x.textContent)), [
        "Recommended",
      ]);
      assert.equal(await page.$$eval("textarea.ask-other", (e) => e.length), 2);
    });

    await t.test("completeness", async () => {
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), true);
      assert.equal(await status(), "Answer every question to submit. 0 of 2 answered.");
      await page.click("fieldset.ask:nth-of-type(1) input");
      assert.equal(await status(), "Answer every question to submit. 1 of 2 answered.");
      await page.type("fieldset.ask:nth-of-type(2) textarea", "  ");
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), true);
      await page.type("fieldset.ask:nth-of-type(2) textarea", "None");
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), false);
      assert.equal(await status(), "");
    });

    await t.test("draft persists", async () => {
      await page.click("fieldset.ask:nth-of-type(2) input[value='1']");
      const check = async () => {
        assert.deepEqual(
          await page.$$eval("#needs-form input:checked", (e) =>
            e.map((x) => x.name + ":" + x.value),
          ),
          ["q0:0", "q1:1"],
        );
        assert.equal(
          await page.$eval("fieldset.ask:nth-of-type(2) textarea", (el) => el.value),
          "  None",
        );
      };
      await page.click('.tab[data-name="spec.md"]');
      await page.click('.tab[data-name="needs.md"]');
      await check();
      await page.reload({ waitUntil: "load" });
      await page.waitForSelector("#needs-form", wait);
      await check();
    });

    await t.test("submit writes answers", async () => {
      await page.click("#ask-submit");
      await page.waitForFunction(
        () => /Saved to answers\.md at /.test(document.getElementById("d-doc").textContent),
        wait,
      );
      const first = await answersText(origin, "001-needs");
      const now = first.match(/submitted (\S+) from/)[1];
      assert.match(now, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
      assert.equal(first, expectedAnswers(now, ["x", " ", " ", "x", " "], "Other:\n> None"));
      await page.click("fieldset.ask:nth-of-type(1) input[value='1']");
      await page.click("#ask-submit");
      await page.waitForFunction(
        () =>
          document.querySelector("#needs-form input[value='1']:checked") &&
          !document.getElementById("ask-submit").disabled,
        wait,
      );
      const second = await answersText(origin, "001-needs");
      const again = second.match(/submitted (\S+) from/)[1];
      assert.equal(second, expectedAnswers(again, [" ", "x", " ", "x", " "], "Other:\n> None"));
      assert.equal((await boardJob(origin, "001-needs")).needs, "answer the questions");
    });

    await t.test("saved confirmation and focus", async () => {
      assert.match(await status(), /^Saved to answers\.md at /);
      assert.equal(await page.evaluate(() => document.activeElement.id), "ask-submit");
    });

    await t.test("needs-human clears needs", async () => {
      await fillAndSubmit("009-human/needs");
      await page.waitForFunction(
        () =>
          document.getElementById("ask-status").textContent ===
          "Saved to answers.md. This job is no longer waiting on you.",
        wait,
      );
      assert.equal(await status(), "Saved to answers.md. This job is no longer waiting on you.");
      const j = await boardJob(origin, "009-human");
      assert.equal(j.stage, "needs-human");
      assert.equal("needs" in j, false);
      assert.equal(j.note, "answered: waiting for pickup to resume this job");
      assert.equal(await page.$('.card.needs-you[data-id="009-human"]'), null);
      await page.waitForSelector('.card[data-id="009-human"] .tags .chip');
      assert.equal(
        await page.$eval('.card[data-id="009-human"] .tags .chip', (el) => el.textContent),
        "needs-human",
      );
    });

    for (const [id, saved] of [
      ["011-late", "Saved to answers.md. This job is no longer waiting on you."],
      ["012-late-gate", "Saved to answers.md. This job still waits at gate: spec-approval."],
    ])
      await t.test(`late redraw keeps the saved message: ${id}`, async () => {
        await open(id + "/needs");
        await page.click("fieldset.ask:nth-of-type(1) input");
        await page.type("fieldset.ask:nth-of-type(2) textarea", "None");
        let held;
        const hold = (request) => {
          const { pathname } = new URL(request.url());
          if (!held && request.method() === "GET" && pathname === `/api/jobs/sample/${id}/`)
            held = request;
          else request.continue();
        };
        await page.setRequestInterception(true);
        page.on("request", hold);
        try {
          await page.click("#ask-submit");
          await page.waitForFunction(
            (text) => document.getElementById("ask-status").textContent === text,
            wait,
            saved,
          );
          assert.ok(held, "the board redraw is still reading the job");
          await page.$eval("#needs-form", (el) => {
            el.dataset.before = "late";
          });
          await held.continue();
          await page.waitForSelector("#needs-form:not([data-before])", wait);
          assert.equal(await status(), saved);
        } finally {
          page.off("request", hold);
          await page.setRequestInterception(false);
        }
      });

    await t.test("gate note kept", async () => {
      await fillAndSubmit("010-gate/needs");
      await page.waitForFunction(
        () =>
          document.getElementById("ask-status").textContent ===
          "Saved to answers.md. This job still waits at gate: spec-approval.",
        wait,
      );
      assert.equal(
        await status(),
        "Saved to answers.md. This job still waits at gate: spec-approval.",
      );
      const j = await boardJob(origin, "010-gate");
      assert.equal("needs" in j, false);
      assert.equal(j.note, "gate: spec-approval");
      assert.notEqual(await page.$('.card.needs-you[data-id="010-gate"]'), null);
    });

    await t.test("submit clears needs", async () => {
      await fillAndSubmit("006-build/needs");
      await page.waitForFunction(
        (re) => new RegExp(re).test(document.getElementById("d-doc").textContent),
        wait,
        readOnly.source,
      );
      assert.match(await answersText(origin, "006-build"), /^# Answers\n\nFor needs\.md sha256 /);
      const j = await boardJob(origin, "006-build");
      assert.equal("needs" in j, false);
      assert.match(j.updated, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
      assert.notEqual(j.updated, "2026-01-01T00:00:00Z");
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), true);
      await page.waitForFunction(
        () =>
          document.getElementById("ask-status").textContent ===
          "Saved to answers.md. This job is no longer waiting on you.",
        wait,
      );
      assert.equal(
        await page.evaluate(() =>
          document.activeElement.matches('.tab.active[data-name="needs.md"]'),
        ),
        true,
      );
    });

    await t.test("other ask kept", async () => {
      await fillAndSubmit("007-other/needs");
      await page.waitForFunction(
        () =>
          document.getElementById("ask-status").textContent.startsWith("Saved to answers.md at "),
        wait,
      );
      assert.match(await answersText(origin, "007-other"), /^# Answers\n\nFor needs\.md sha256 /);
      const j = await boardJob(origin, "007-other");
      assert.equal(j.needs, "approve spec.md");
      assert.equal(j.updated, "2026-01-01T00:00:00Z");
    });

    await t.test("board write fails", async () => {
      await page.setRequestInterception(true);
      const fail = (request) =>
        request.method() === "PATCH" && new URL(request.url()).pathname === "/api/board"
          ? request.respond({ status: 500, body: "fixture failure" })
          : request.continue();
      page.on("request", fail);
      try {
        await fillAndSubmit("008-fail/needs");
        await page.waitForFunction(
          () => /board still shows/.test(document.getElementById("ask-status").textContent),
          wait,
        );
      } finally {
        page.off("request", fail);
        await page.setRequestInterception(false);
      }
      assert.equal(
        await status(),
        "Saved to answers.md, but the board still shows this job waiting on you (saving the board failed: 500 fixture failure). Submit again to retry.",
      );
      const kept = await status();
      await page.click('.tab[data-name="spec.md"]');
      await page.click('.tab[data-name="needs.md"]');
      assert.equal(await status(), kept);
      await page.type("fieldset.ask:nth-of-type(2) textarea", "!");
      assert.match(await status(), /^Saved to answers\.md at /);
      assert.match(await answersText(origin, "008-fail"), /^# Answers\n\nFor needs\.md sha256 /);
      assert.equal(
        (await boardJob(origin, "008-fail")).needs,
        "answer the questions at #008-fail/needs",
      );
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), false);
    });

    for (const [id, boardFails, expected] of [
      ["013-edit", true, /^Saved to answers\.md at /],
      [
        "014-edit-done",
        false,
        /^Saved to answers\.md\. This job is no longer waiting on you\. Your later edit was not saved\.$/,
      ],
    ])
      await t.test(`edit during the reload after a save: ${id}`, async () => {
        await open(id + "/needs");
        await page.click("fieldset.ask:nth-of-type(1) input");
        await page.type("fieldset.ask:nth-of-type(2) textarea", "None");
        const held = [];
        let release = false;
        const hold = (request) => {
          const { pathname } = new URL(request.url());
          if (boardFails && request.method() === "PATCH" && pathname === "/api/board")
            request.respond({ status: 500, body: "fixture failure" });
          else if (!release && request.method() === "GET" && pathname === `/api/jobs/sample/${id}/`)
            held.push(request);
          else request.continue();
        };
        await page.setRequestInterception(true);
        page.on("request", hold);
        try {
          await page.click("#ask-submit");
          await page.waitForFunction(() => needsSaving === false, wait);
          while (!held.length) await new Promise((resolve) => setTimeout(resolve, 20));
          await page.type("fieldset.ask:nth-of-type(2) textarea", "!");
          await page.$eval("#needs-form", (el) => {
            el.dataset.before = "edit";
          });
          release = true;
          for (const request of held) await request.continue();
          await page.waitForFunction(
            () => needsResult && document.querySelector("#needs-form:not([data-before])"),
            wait,
          );
          assert.match(await status(), expected);
          assert.equal(
            await page.$eval("fieldset.ask:nth-of-type(2) textarea", (el) => el.value),
            "None!",
          );
          assert.equal(
            await page.evaluate(() => document.activeElement.tagName),
            boardFails ? "TEXTAREA" : "BUTTON",
          );
        } finally {
          page.off("request", hold);
          await page.setRequestInterception(false);
        }
      });

    await t.test("conflict", async () => {
      await open("005-conflict/needs");
      await page.click("fieldset.ask:nth-of-type(1) input");
      await page.type("fieldset.ask:nth-of-type(2) textarea", "None");
      await putFile(origin, "005-conflict", "answers.md", "# Answers\n\nSomeone else.\n");
      await page.click("#ask-submit");
      await page.waitForFunction(
        () =>
          /changed since this page loaded/.test(document.getElementById("ask-status").textContent),
        wait,
      );
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), false);
    });

    await t.test("malformed", async () => {
      await open("002-bad/needs");
      assert.equal(await page.$("#needs-form"), null);
      assert.match(
        await page.$eval("#d-doc", (el) => el.textContent),
        /needs\.md is not in the question format/,
      );
      assert.match(await page.$eval("#d-doc", (el) => el.textContent), /Only one option/);
    });

    await t.test("steps only", async () => {
      await open("003-steps/needs");
      assert.equal(await page.$("#needs-form"), null);
      assert.equal(await page.$$eval("#d-doc ol li", (e) => e.length), 1);
    });

    await t.test("not waiting", async () => {
      await open("004-done/needs");
      assert.equal(
        await page.$$eval(
          "#needs-form input:not(:disabled), #needs-form textarea:not(:disabled)",
          (e) => e.length,
        ),
        0,
      );
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), true);
      assert.match(
        await page.$eval("#d-doc", (el) => el.textContent),
        /This job is no longer waiting on you\. The form is read-only\./,
      );
    });

    await t.test("clef-flash picks", async () => {
      const record = (sha256) => ({
        sha256,
        model: "@cf/cloudflare/clef-flash",
        at: "2026-01-01T00:00:00.000Z",
        choices: [
          {
            header: "Release path",
            pick: "Fast",
            confidence: 71,
            options: [
              {
                label: "Fast",
                chance: 71,
                reason: "It is the smallest change that solves the item.",
              },
              { label: "Careful", chance: 29, reason: "It avoids auth, data or deploy risk." },
            ],
          },
        ],
      });
      let served;
      await page.setRequestInterception(true);
      const serve = (request) =>
        request.method() === "GET" &&
        new URL(request.url()).pathname === "/api/jobs/sample/001-needs/needs-triage.json"
          ? request.respond({
              status: 200,
              contentType: "application/json",
              body: JSON.stringify(served),
            })
          : request.continue();
      page.on("request", serve);
      try {
        served = record(createHash("sha256").update(NEEDS).digest("hex"));
        await open("001-needs/needs");
        await page.waitForSelector(".ask-model", wait);
        assert.equal(
          await page.$eval(".ask-model", (el) => el.textContent),
          "clef-flash picks Fast at 71%.",
        );
        assert.equal(
          await page.$eval(".ask-why", (el) => el.textContent),
          "71%: It is the smallest change that solves the item.",
        );
        served = record("0".repeat(64));
        await open("001-needs/needs");
        await page.waitForSelector("#needs-form", wait);
        assert.equal(await page.$(".ask-model"), null);
        assert.equal(await page.$(".ask-why"), null);
      } finally {
        page.off("request", serve);
        await page.setRequestInterception(false);
      }
    });

    await t.test("form before clef-flash", async () => {
      const record = {
        sha256: createHash("sha256").update(NEEDS).digest("hex"),
        choices: [
          {
            header: "Release path",
            pick: "Fast",
            confidence: 71,
            options: [
              {
                label: "Fast",
                chance: 71,
                reason: "It is the smallest change that solves the item.",
              },
              { label: "Careful", chance: 29, reason: "It avoids auth, data or deploy risk." },
            ],
          },
        ],
      };
      let held;
      const arrived = new Promise((resolve) => {
        held = resolve;
      });
      await page.setRequestInterception(true);
      const hold = (request) =>
        request.method() === "GET" &&
        new URL(request.url()).pathname === "/api/jobs/sample/001-needs/needs-triage.json"
          ? held(request)
          : request.continue();
      page.on("request", hold);
      try {
        await open("001-needs/needs");
        const request = await arrived;
        await page.waitForSelector("#needs-form", wait);
        assert.equal(await page.$(".ask-model"), null);
        const box = (await page.$$("#needs-form textarea"))[1];
        await box.evaluate((el) => {
          el.value = "";
        });
        await box.click();
        await box.type("Hold");
        await request.respond({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(record),
        });
        await page.waitForSelector(".ask-model", wait);
        assert.equal(
          await page.$eval(".ask-model", (el) => el.textContent),
          "clef-flash picks Fast at 71%.",
        );
        assert.deepEqual(
          await page.evaluate(() => {
            const el = document.activeElement;
            return [el === document.querySelectorAll("#needs-form textarea")[1], el.value];
          }),
          [true, "Hold"],
        );
      } finally {
        page.off("request", hold);
        await page.setRequestInterception(false);
      }
    });

    await t.test("phone keeps the focused box in place", async () => {
      const record = {
        sha256: createHash("sha256").update(NEEDS).digest("hex"),
        choices: [
          {
            header: "Release path",
            pick: "Fast",
            confidence: 71,
            options: [
              {
                label: "Fast",
                chance: 71,
                reason: "It is the smallest change that solves the item.",
              },
              { label: "Careful", chance: 29, reason: "It avoids auth, data or deploy risk." },
            ],
          },
        ],
      };
      let held;
      const arrived = new Promise((resolve) => {
        held = resolve;
      });
      await page.setViewport({ width: 390, height: 844 });
      await page.setRequestInterception(true);
      const hold = (request) =>
        request.method() === "GET" &&
        new URL(request.url()).pathname === "/api/jobs/sample/001-needs/needs-triage.json"
          ? held(request)
          : request.continue();
      page.on("request", hold);
      try {
        await open("001-needs/needs");
        const request = await arrived;
        await page.waitForSelector("#needs-form", wait);
        const box = (await page.$$("#needs-form textarea"))[1];
        await box.evaluate((el) => {
          el.value = "";
          const doc = document.getElementById("d-doc");
          doc.scrollTop +=
            el.getBoundingClientRect().top - doc.getBoundingClientRect().top - doc.clientHeight / 2;
        });
        await box.focus();
        await box.type("Hold");
        const before = await box.evaluate((el) => el.getBoundingClientRect().top);
        await request.respond({
          status: 200,
          contentType: "application/json",
          body: JSON.stringify(record),
        });
        await page.waitForSelector(".ask-model", wait);
        const [focused, after] = await page.evaluate(() => {
          const el = document.activeElement;
          return [
            el === document.querySelectorAll("#needs-form textarea")[1],
            el.getBoundingClientRect().top,
          ];
        });
        assert.equal(focused, true);
        assert.ok(Math.abs(after - before) <= 1, `moved from ${before} to ${after}`);
      } finally {
        page.off("request", hold);
        await page.setRequestInterception(false);
        await page.setViewport({ width: 1280, height: 900 });
      }
    });

    assert.deepEqual(errors, []);
    await context.close();
  });
});

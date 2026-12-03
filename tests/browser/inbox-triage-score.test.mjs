// Triage chips on inbox backlog rows against one owned local Worker.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject } from "../support/browser-server.mjs";

const wait = { polling: 50 };
const BELOW_ITEM = "sample: Add billing totals to the CSV export";
const DENY_ITEM = "sample: Rename the export button";
const MEETS_ITEM = "sample: Add CSV export to the report page";
const MISSING_ITEM = "sample: Add a footer";
const MALFORMED_ITEM = "sample: Add a header";
const EXPLANATION =
  "The change is small and limited to the export, which helps the score. Billing totals sit near the billing work the rules hold, so the score stays low.";
const BELOW_VERDICT = {
  item: BELOW_ITEM,
  decision: "hold",
  confidence: 62,
  threshold: 80,
  reason: "Rated by clef-flash against the project rules.",
  model: "@cf/cloudflare/clef-flash",
  at: new Date(Date.now() - 2 * 3600 * 1000).toISOString(),
  explanation: EXPLANATION,
  explainer: "@cf/ibm-granite/granite-4.0-h-micro",
};
const MEETS_VERDICT = {
  ...BELOW_VERDICT,
  explanation: undefined,
  explainer: undefined,
  item: MEETS_ITEM,
  confidence: 85,
  reason: "it asks questions a person must answer",
  choices: [
    {
      header: "Delimiter",
      pick: "Comma",
      confidence: 82,
      options: [
        { label: "Comma", chance: 82, reason: "It gives the item the most value." },
        {
          label: "Semicolon",
          chance: 13,
          reason: "It is the smallest change that solves the item.",
        },
        { label: "Tab", chance: 5, reason: "There is little reason to pick it." },
      ],
    },
  ],
};

test("inbox triage score", { timeout: 180000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    const send = (method, path, body, headers = {}) =>
      fetch(origin + path, {
        method,
        headers: { "Content-Type": "application/json", ...headers },
        ...(body === undefined ? {} : { body }),
      });
    assert.equal(
      (
        await send(
          "PUT",
          "/api/pipeline/projects/sample",
          '{"schema":1,"triage":{"enabled":true,"threshold":80,"rules":""}}',
          { "If-None-Match": "*" },
        )
      ).status,
      200,
    );
    const posted = await send(
      "POST",
      "/api/backlog/triage",
      JSON.stringify({ item: DENY_ITEM, context: "Recommend: deny\nSynthetic reason." }),
    );
    assert.equal(posted.status, 200);
    assert.equal((await posted.json()).decision, "hold");
    const lines = [BELOW_ITEM, DENY_ITEM, MEETS_ITEM, MISSING_ITEM, MALFORMED_ITEM];
    assert.equal(
      (
        await send(
          "PUT",
          "/api/backlog",
          "# Backlog\n\n" +
            lines
              .map(
                (l) =>
                  `- [ ] ${l}\n` +
                  (l === BELOW_ITEM ? "  Recommend: approve\n  Synthetic reason.\n" : ""),
              )
              .join(""),
          { "If-None-Match": "*", "Content-Type": "text/markdown" },
        )
      ).status,
      200,
    );

    const page = await (await browser.createBrowserContext()).newPage();
    await page.setViewport({ width: 1280, height: 900 });
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    let release;
    const held = new Promise((resolve) => {
      release = resolve;
    });
    let requestedNow;
    const requested = new Promise((resolve) => {
      requestedNow = resolve;
    });
    await page.setRequestInterception(true);
    page.on("request", async (request) => {
      const url = new URL(request.url());
      if (url.pathname !== "/api/backlog/triage/verdicts") return request.continue();
      requestedNow();
      const body = request.postData();
      const { items } = JSON.parse(body);
      const real = await fetch(origin + url.pathname, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body,
      });
      const { verdicts } = await real.json();
      items.forEach((item, i) => {
        if (item === BELOW_ITEM) verdicts[i] = BELOW_VERDICT;
        if (item === MEETS_ITEM) verdicts[i] = MEETS_VERDICT;
        if (item === MALFORMED_ITEM) verdicts[i] = { bad: 1 };
      });
      await held;
      return request.respond({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ verdicts }),
      });
    });
    await page.goto(origin + "/#/inbox", { waitUntil: "domcontentloaded" });
    await page.waitForFunction(
      () => document.querySelectorAll("#inbox-list .inbox-item").length === 5,
      wait,
    );
    const rows = () =>
      page.$$eval("#inbox-list .inbox-item", (els) =>
        els.map((li) => ({
          title: li.querySelector(".inbox-title").textContent,
          chip: li.querySelector(".inbox-triage")?.textContent ?? null,
          text: li.textContent,
        })),
      );

    await t.test("a late reply adds the chip", async () => {
      await requested;
      assert.equal(await page.$$eval(".inbox-triage", (els) => els.length), 0);
    });

    await t.test("a redraw keeps focus on the same button", async () => {
      await page.$$eval(
        "#inbox-list .inbox-item",
        (els, title) =>
          els
            .find((li) => li.querySelector(".inbox-title").textContent === title)
            .querySelector('[data-inbox-decide="denied"]')
            .focus(),
        "Add billing totals to the CSV export",
      );
      release();
      await page.waitForFunction(
        () => document.querySelectorAll(".inbox-triage").length === 3,
        wait,
      );
      const focused = await page.evaluate(() => ({
        decide: document.activeElement.dataset.inboxDecide,
        title: document.activeElement.closest("li")?.querySelector(".inbox-title").textContent,
      }));
      assert.deepEqual(focused, {
        decide: "denied",
        title: "Add billing totals to the CSV export",
      });
    });

    await t.test("chips match the stored verdicts", async () => {
      const shown = await rows();
      assert.deepEqual(Object.fromEntries(shown.map((r) => [r.title, r.chip])), {
        "Add billing totals to the CSV export": "clef-flash 62% · below 80%",
        "Rename the export button": "Triage: deny, no score",
        "Add CSV export to the report page": "clef-flash 85% · meets 80%",
        "Add a footer": null,
        "Add a header": null,
      });
      assert.deepEqual(
        shown.filter((r) => /\b0%/.test(r.text)).map((r) => r.title),
        [],
      );
    });

    await t.test("the row shows the reason and the disagree marker", async () => {
      const whys = await page.$$eval("#inbox-list .inbox-item", (els) =>
        els.map((li) => {
          const why = li.querySelector(".inbox-why");
          return {
            title: li.querySelector(".inbox-title").textContent,
            text: why
              ? [...why.querySelectorAll(":scope > span")].map((el) => el.textContent).join("")
              : null,
            cutTitle: why?.querySelector(":scope > span:not(.chip)")?.hasAttribute("title") ?? null,
            toggle: why?.querySelector("details.inbox-why-full > summary")?.textContent ?? null,
            full: why?.querySelector("details.inbox-why-full > p")?.textContent ?? null,
            meta: li.querySelector(".inbox-meta").textContent,
          };
        }),
      );
      const [below, ...others] = whys;
      assert.equal(below.title, "Add billing totals to the CSV export");
      assert.ok(below.text.startsWith("Signals disagreeWhy 62%: "), below.text);
      assert.ok(below.text.endsWith("…"), below.text);
      assert.equal(
        below.text,
        "Signals disagreeWhy 62%: " + [...EXPLANATION].slice(0, 119).join("") + "…",
      );
      assert.equal(below.cutTitle, false);
      assert.equal(below.toggle, "Show the full reason");
      assert.equal(below.full, "Why 62%: " + EXPLANATION);
      assert.match(below.meta, /Filing agent recommends approve/);
      assert.deepEqual(
        others.map((r) => r.text),
        [null, null, null, null],
      );
    });

    await t.test("Enter on the summary opens the full reason", async () => {
      const closed = await page.$eval(".inbox-why-full", (d) => d.open);
      await page.focus(".inbox-why-full > summary");
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => whyOpen.size === 1, wait);
      const opened = await page.$eval(".inbox-why-full", (d) => ({
        open: d.open,
        key: d.dataset.key,
        height: d.querySelector("p").getBoundingClientRect().height,
      }));
      assert.equal(closed, false);
      assert.equal(opened.open, true);
      assert.match(opened.key, /^[0-9a-f]{12}$/);
      assert.ok(opened.height > 0);
      assert.deepEqual(await page.evaluate(() => [...whyOpen]), [opened.key]);
      assert.equal(
        await page.$eval(".inbox-why > span:not(.chip)", (el) => el.getClientRects().length),
        0,
        "the cut reason hides while the full one shows",
      );
    });

    await t.test("a redraw keeps focus on the Show the full reason toggle", async () => {
      const key = await page.$eval(".inbox-why-full", (d) => d.dataset.key);
      await page.evaluate(() => {
        inboxHtml = "";
        renderInboxPage();
      });
      assert.equal(
        await page.evaluate(
          () =>
            document.activeElement.matches(".inbox-why-full > summary") &&
            document.activeElement.parentElement.dataset.key,
        ),
        key,
      );
      await page.keyboard.press("Enter");
      await page.waitForFunction(() => whyOpen.size === 0, wait);
      assert.equal(await page.$eval(".inbox-why-full", (d) => d.open), false);
      assert.equal(await page.$$eval("[data-inbox-decide]:disabled", (els) => els.length), 0);
    });

    await t.test("the chip stays on one line on a phone", async () => {
      await page.setViewport({ width: 390, height: 844 });
      const layout = await page.evaluate(() => {
        const chip = document.querySelector(".inbox-triage");
        const kind = chip.parentElement.querySelector(".inbox-kind");
        return {
          gap: Math.abs(chip.getBoundingClientRect().top - kind.getBoundingClientRect().top),
          why: Boolean(document.querySelector(".inbox-why")),
          scrollWidth: document.documentElement.scrollWidth,
        };
      });
      assert.ok(layout.why);
      assert.ok(layout.gap <= 2, "chip and kind chip tops differ by " + layout.gap + " px");
      assert.ok(layout.scrollWidth <= 390, "page scrolls sideways to " + layout.scrollWidth);
    });

    assert.deepEqual(errors, []);
  });
});

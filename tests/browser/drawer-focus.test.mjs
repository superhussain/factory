// The job panel rebuilds its tabs and needs form on a tab press and on a live board change.
// Keyboard focus stays on the same control, or moves to the active tab when that control is gone.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";

const SEED = "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n";
const NEEDS = `# Pick a release path

## Question: Release path
Which path should the sample take?
Pick: one
- Fast: ship now.
- Careful: wait a day.

## Question: Extras
Which extras should ship with it?
Pick: many
- Docs: write the docs.
- Tests: add more tests.
`;
const wait = { polling: 50 };
const row = (updated, extra = {}) => ({
  id: "001-focus",
  project: "sample",
  title: "Synthetic focus job",
  stage: "needs-human",
  needs: "answer the questions at #001-focus/needs",
  updated,
  ...extra,
});

async function putFile(origin, name, body, id = "001-focus") {
  const path = `/api/jobs/sample/${id}/${name}`;
  const current = await fetch(origin + path);
  const headers = current.ok
    ? { "If-Match": current.headers.get("ETag") }
    : { "If-None-Match": "*" };
  const r = await fetch(origin + path, { method: "PUT", headers, body });
  assert.equal(r.status, 200, path);
}

test("job panel keeps keyboard focus", { timeout: 180000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(origin, "sample", SEED);
    await seedBoard(origin, [row("2026-01-01T00:00:00Z")]);
    await putFile(origin, "spec.md", "# Spec\n\nSynthetic spec.\n");
    await putFile(origin, "build.md", "# Build\n\nSynthetic build.\n");
    await putFile(origin, "needs.md", NEEDS);
    const page = await browser.newPage();
    await page.setViewport({ width: 1280, height: 900 });
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    const open = async (tab) => {
      await page.goto("about:blank");
      await page.goto(`${origin}/#001-focus/${tab}`, { waitUntil: "load" });
      await page.waitForSelector(`.tab.active[data-name="${tab}.md"]`, wait);
    };
    let minute = 0;
    const liveRedraw = async (extra, more = []) => {
      await page.$eval("#d-tabs .tab", (el) => {
        el.dataset.before = "redraw";
      });
      minute += 1;
      await seedBoard(origin, [
        row(`2026-01-01T00:${String(minute).padStart(2, "0")}:00Z`, extra),
        ...more,
      ]);
      await page.evaluate(() => poll());
      await page.waitForFunction(() => !document.querySelector("#d-tabs [data-before]"), wait);
    };
    const focused = () =>
      page.evaluate(() => document.activeElement.dataset.name ?? document.activeElement.tagName);
    const active = () => page.$eval(".tab.active", (el) => el.dataset.name);

    await t.test("Enter on a tab", async () => {
      await open("build");
      await page.focus('.tab[data-name="spec.md"]');
      await page.keyboard.press("Enter");
      assert.equal(await active(), "spec.md");
      assert.equal(await focused(), "spec.md");
      assert.equal(
        await page.evaluate(() => document.activeElement.matches(":focus-visible")),
        true,
      );
    });

    await t.test("arrow key from a tab", async () => {
      await open("spec");
      await page.focus('.tab[data-name="spec.md"]');
      await page.keyboard.press("ArrowRight");
      assert.notEqual(await active(), "spec.md");
      assert.equal(await focused(), await active());
    });

    await t.test("tab focus ring", async () => {
      await open("spec");
      const ring = () =>
        page.evaluate(() => {
          const el = document.activeElement;
          const probe = document.createElement("i");
          probe.style.color = "var(--accent)";
          document.body.append(probe);
          const accent = getComputedStyle(probe).color;
          probe.remove();
          const s = getComputedStyle(el);
          return [
            el.matches(":focus-visible"),
            s.outlineStyle,
            s.outlineWidth,
            s.outlineColor === accent,
          ];
        });
      await page.focus(".tab.active");
      await page.keyboard.press("Shift");
      assert.deepEqual(await ring(), [true, "solid", "2px", true]);
      await page.focus(".tab:not(.active)");
      await page.keyboard.press("Shift");
      assert.deepEqual(await ring(), [true, "solid", "2px", true]);
    });

    await t.test("live redraw on a tab", async () => {
      await open("build");
      await page.focus('.tab[data-name="spec.md"]');
      await liveRedraw();
      assert.equal(await active(), "build.md");
      assert.equal(await focused(), "spec.md");
    });

    await t.test("live redraw with focus elsewhere", async () => {
      await open("build");
      await page.focus("#d-close");
      await liveRedraw();
      assert.equal(await page.evaluate(() => document.activeElement.id), "d-close");
    });

    await t.test("live redraw while typing an answer", async () => {
      await open("needs");
      await page.type("fieldset.ask:nth-of-type(2) textarea", "Hold");
      await page.keyboard.press("ArrowLeft");
      await liveRedraw();
      await page.keyboard.type("-");
      assert.equal(
        await page.$eval("fieldset.ask:nth-of-type(2) textarea", (el) => el.value),
        "Hol-d",
      );
    });

    await t.test("live redraw on an answer option", async () => {
      await open("needs");
      await page.focus("fieldset.ask:nth-of-type(2) input[value='1']");
      await liveRedraw();
      assert.deepEqual(
        await page.evaluate(() => [document.activeElement.name, document.activeElement.value]),
        ["q1", "1"],
      );
    });

    await t.test("live redraw with new questions", async () => {
      await open("needs");
      await page.focus("fieldset.ask:nth-of-type(2) textarea");
      await putFile(origin, "needs.md", NEEDS.replace("Extras", "Owner"));
      await liveRedraw();
      assert.equal(await focused(), "needs.md");
    });

    await t.test("live redraw to a read-only form", async () => {
      await open("needs");
      await page.focus("fieldset.ask:nth-of-type(2) textarea");
      await liveRedraw({ stage: "build", needs: undefined });
      assert.equal(await page.$eval("#ask-submit", (el) => el.disabled), true);
      assert.equal(await focused(), "needs.md");
    });

    await t.test("live redraw when a job joins and its links appear", async () => {
      await putFile(
        origin,
        "needs.md",
        NEEDS.replace("# Pick a release path", "# 900-other 900-other 900-other"),
      );
      await seedBoard(origin, [row("2026-01-01T00:00:00Z")]);
      await open("needs");
      await page.type("fieldset.ask:nth-of-type(2) textarea", "Hold");
      await liveRedraw(undefined, [{ ...row("2026-01-01T00:00:00Z"), id: "900-other" }]);
      await page.keyboard.type("x");
      assert.equal(
        await page.$eval("fieldset.ask:nth-of-type(2) textarea", (el) => el.value),
        "Holdx",
      );
    });

    await t.test(
      "live redraw when an earlier job link appears before the focused link",
      async () => {
        await putFile(
          origin,
          "needs.md",
          NEEDS.replace("# Pick a release path", "# 800-early 900-other"),
        );
        await seedBoard(origin, [
          row("2026-01-01T00:00:00Z"),
          { ...row("2026-01-01T00:00:00Z"), id: "900-other" },
        ]);
        await open("needs");
        await page.focus("#needs-form a[href]");
        const href = await page.evaluate(() => document.activeElement.getAttribute("href"));
        assert.equal(href, "#900-other");
        await liveRedraw(undefined, [
          { ...row("2026-01-01T00:00:00Z"), id: "800-early" },
          { ...row("2026-01-01T00:00:00Z"), id: "900-other" },
        ]);
        assert.equal(await focused(), "needs.md");
      },
    );

    const next = { ...row("2026-01-01T00:00:00Z"), id: "002-next", title: "Synthetic next job" };
    // Opens 001-focus on its last tab, then holds the next jobs' file requests until release().
    let held = [];
    let holding = false;
    page.on("request", (request) => {
      if (request.interceptResolutionState().action === "disabled") return;
      if (holding && /^\/api\/jobs\/sample\/(?!001-focus\/)/.test(new URL(request.url()).pathname))
        return held.push(request);
      request.continue();
    });
    const openLastTab = async () => {
      await open("needs");
      held = [];
      holding = true;
      // The dashboard service worker hides its fetches from interception, so the page skips it.
      await page.setBypassServiceWorker(true);
      await page.setRequestInterception(true);
      await page.focus('.tab[data-name="needs.md"]');
    };
    const pressToOpen = async (key, id) => {
      await page.keyboard.press(key);
      await page.waitForFunction((id) => openId === id && filesLoading, wait, id);
    };
    const release = async () => {
      holding = false;
      held.forEach((request) => request.continue());
      await page.waitForFunction(() => !filesLoading, wait);
      await page.setRequestInterception(false);
    };

    await t.test("Right on the last tab opens the next job", async () => {
      await putFile(origin, "needs.md", NEEDS);
      await putFile(origin, "spec.md", "# Spec\n\nSynthetic next spec.\n", next.id);
      await putFile(origin, "build.md", "# Build\n\nSynthetic next build.\n", next.id);
      await seedBoard(origin, [row("2026-01-01T00:00:00Z"), next]);
      await openLastTab();
      await pressToOpen("ArrowRight", next.id);
      assert.equal(await page.evaluate(() => document.activeElement.id), "d-tabs");
      await release();
      assert.equal(await active(), "spec.md");
      assert.equal(await focused(), "spec.md");
      assert.equal(
        await page.evaluate(() => document.activeElement.matches(":focus-visible")),
        true,
      );
      await page.keyboard.press("Tab");
      assert.equal(await focused(), "build.md");
    });

    await t.test("Left on the first tab opens the previous job", async () => {
      await open("spec");
      await page.goto(`${origin}/#002-next/spec`);
      await page.waitForFunction(() => openId === "002-next" && activeFile === "spec.md", wait);
      await page.focus('.tab[data-name="spec.md"]');
      await page.keyboard.press("ArrowLeft");
      await page.waitForFunction(() => openId === "001-focus" && !filesLoading, wait);
      assert.equal(await focused(), await active());
    });

    await t.test("focus moved during the load stays put", async () => {
      await openLastTab();
      await pressToOpen("ArrowRight", next.id);
      await page.focus("#d-close");
      await release();
      assert.equal(await active(), "spec.md");
      assert.equal(await page.evaluate(() => document.activeElement.id), "d-close");
    });

    await t.test("focus outside the tabs is not pulled into them", async () => {
      await openLastTab();
      await page.focus("#d-close");
      await pressToOpen("ArrowRight", next.id);
      await release();
      assert.equal(await page.evaluate(() => document.activeElement.id), "d-close");
    });

    await t.test("Right twice before the files load", async () => {
      const third = { ...next, id: "003-third", title: "Synthetic third job" };
      await putFile(origin, "spec.md", "# Spec\n\nSynthetic third spec.\n", third.id);
      await seedBoard(origin, [row("2026-01-01T00:00:00Z"), next, third]);
      await openLastTab();
      await pressToOpen("ArrowRight", next.id);
      await pressToOpen("ArrowRight", third.id);
      await release();
      assert.equal(await active(), "spec.md");
      assert.equal(await focused(), "spec.md");
    });

    await t.test("the next job has no files", async () => {
      await seedBoard(origin, [
        row("2026-01-01T00:00:00Z"),
        { ...next, id: "004-empty", title: "Synthetic empty job" },
      ]);
      await openLastTab();
      await pressToOpen("ArrowRight", "004-empty");
      await release();
      assert.equal(await page.$eval("#d-tabs", (el) => el.hidden), true);
      assert.equal(await page.evaluate(() => document.activeElement.id), "d-close");
    });

    await t.test("Left to a tab past the edge of a phone screen", async () => {
      await putFile(origin, "pre-review.md", "# Pre-review\n\nSynthetic checks.\n");
      await putFile(origin, "decision.md", "# Decision\n\nSynthetic decision.\n");
      await seedBoard(origin, [row("2026-01-01T00:00:00Z"), next]);
      await page.setViewport({ width: 320, height: 844 });
      await page.goto("about:blank");
      await page.goto(`${origin}/#002-next/spec`, { waitUntil: "load" });
      await page.waitForSelector('.tab.active[data-name="spec.md"]', wait);
      await page.focus('.tab[data-name="spec.md"]');
      await page.keyboard.press("ArrowLeft");
      await page.waitForFunction(() => openId === "001-focus" && !filesLoading, wait);
      assert.equal(await focused(), "needs.md");
      const box = await page.$eval(".tab.active", (el) => {
        const r = el.getBoundingClientRect();
        return { left: r.left, right: r.right };
      });
      assert.ok(box.left >= 0 && box.right < 321, JSON.stringify(box));
    });

    assert.deepEqual(errors, []);
  });
});

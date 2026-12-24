// The walkthrough kit in the decision tab's sandboxed frame: the UI-state toggle shows only the
// picked state, and keeps every pane in one place, the number card keeps its
// path on one line at 1280, and Escape in the sample Expanded state resets the sample
// without collapsing the dashboard box. The next Escape collapses it. Its colors and fonts are the
// dashboard's own in both themes, and an expanded page puts its contents beside the text
// with every diagram whole. On a phone every toggle label fits.
// node --test.
import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";
import { waitForBoard } from "../support/board-ready.cjs";

const KIT_HTML = await readFile(
  new URL("../../skills/factory/references/walkthrough.html", import.meta.url),
  "utf8",
);

// Kit token on the left, the dashboard token it copies on the right.
const TOKENS = {
  bg: "bg",
  surface: "panel",
  surface2: "code-bg",
  text: "fg",
  "text-dim": "muted",
  border: "line",
  "border-bright": "muted",
  accent: "accent",
  "accent-dim": "accent-soft",
  ok: "pass-fg",
  "ok-bg": "pass-bg",
  warn: "changes-fg",
  "warn-bg": "changes-bg",
  risk: "alert",
  "risk-bg": "alert-bg",
  sans: "font-sans",
  mono: "font-mono",
};
const readTokens = (names) => {
  const style = getComputedStyle(document.documentElement);
  return names.map((name) => style.getPropertyValue("--" + name).trim());
};

test("the kit's system dark block matches its picked dark block", () => {
  const vars = (start) =>
    KIT_HTML.split(start)[1]
      .split("}")[0]
      .match(/--[\w-]+:[^;]+/g);
  assert.deepEqual(vars(":root:not([data-theme=light]){"), vars(":root[data-theme=dark]{"));
});

// Chrome can swap the frame right after it attaches, so poll for a live one that rendered.
async function kitFrame(page) {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    for (const f of page.frames()) {
      if (f.detached || !f.url().split("#")[0].endsWith("/decision.walkthrough.html")) continue;
      if (await f.$("[data-st=exp]").catch(() => null)) return f;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error("no live page frame rendered within 30s");
}

test("the kit's sample Escape stays in the kit and the number card keeps its path whole", async () => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, [
      {
        id: "001-kit",
        project: "sample",
        stage: "build",
        title: "Synthetic kit",
        updated: "2026-01-01T00:00:00Z",
      },
    ]);
    for (const [path, body, type] of [
      ["001-kit/decision.md", "APPROVE\n\nSynthetic decision.\n", "text/markdown"],
      ["001-kit/decision.walkthrough.html", KIT_HTML, "text/html"],
    ]) {
      const put = await fetch(origin + "/api/jobs/sample/" + path, {
        method: "PUT",
        headers: { "Content-Type": type },
        body,
      });
      assert.equal(put.status, 200, path);
    }

    const context = await browser.createBrowserContext();
    const page = await context.newPage();
    await page.setViewport({ width: 1280, height: 900, deviceScaleFactor: 1 });
    const errors = [],
      external = [],
      csp = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    page.on("console", (message) => {
      if (message.text().includes("Content Security Policy")) csp.push(message.text());
    });
    await page.setRequestInterception(true);
    page.on("request", (request) => {
      if (new URL(request.url()).origin !== origin) {
        external.push(request.url());
        return request.abort();
      }
      return request.continue();
    });
    try {
      await page.goto(origin + "/dashboard.html", { waitUntil: "domcontentloaded" });
      await waitForBoard(page);
      await page.evaluate(() => {
        location.hash = "#001-kit/decision";
      });
      await page.waitForSelector("#d-doc .html-page-frame.loaded");

      let frame = await kitFrame(page);
      assert.deepEqual(
        await frame.$eval(".kpi code", (c) => ({
          text: c.textContent,
          lines: c.getClientRects().length,
        })),
        { text: "web/dashboard.html", lines: 1 },
      );

      for (const theme of ["light", "dark"]) {
        await page.evaluate((value) => {
          const select = document.getElementById("display-theme");
          select.value = value;
          select.dispatchEvent(new Event("change"));
        }, theme);
        await frame.waitForFunction((t) => document.documentElement.dataset.theme === t, {}, theme);
        assert.deepEqual(
          await frame.evaluate(readTokens, Object.keys(TOKENS)),
          await page.evaluate(readTokens, Object.values(TOKENS)),
          `the kit follows the dashboard's ${theme} tokens`,
        );
      }

      await frame.click("[data-st=md]");
      assert.deepEqual(
        await frame.$$eval("[data-statepane]", (panes) =>
          Object.fromEntries(panes.map((p) => [p.dataset.statepane, getComputedStyle(p).display])),
        ),
        { page: "none", md: "grid", exp: "none" },
        "only the picked state shows",
      );
      const gaps = {};
      for (const state of ["page", "md", "exp"]) {
        await frame.click(`[data-st=${state}]`);
        gaps[state] = await frame.$eval(`[data-statepane=${state}]`, (pane) =>
          Math.round(
            pane.getBoundingClientRect().top -
              document.querySelector("#states .filters").getBoundingClientRect().bottom,
          ),
        );
      }
      assert.deepEqual(gaps, { page: 12, md: 12, exp: 12 }, "every pane sits in one place");
      assert.deepEqual(
        await frame.$$eval("[data-statepane]", (panes) => {
          // Scripts off leaves every pane visible.
          for (const pane of panes) pane.hidden = false;
          const boxes = panes.map((pane) => pane.getBoundingClientRect());
          return boxes.slice(1).map((box, i) => Math.round(box.top - boxes[i].bottom));
        }),
        [18, 18],
        "stacked panes keep their gap",
      );
      await frame.click("[data-st=page]");

      const names = await frame.$$eval("nav.toc a", (links) => links.map((a) => a.textContent));
      assert.equal(await frame.evaluate(() => innerWidth < 980), true, "the contents are a strip");
      await frame.focus("nav.toc a");
      const back = names.slice(0, -1).reverse();
      const cutLinks = [];
      for (const [i, name] of [...names.slice(1), ...back].entries()) {
        if (i >= back.length) await page.keyboard.down("Shift");
        await page.keyboard.press("Tab");
        await page.keyboard.up("Shift");
        const shown = await frame.evaluate(() => {
          const link = document.activeElement;
          const { outlineWidth, outlineOffset } = getComputedStyle(link);
          const ring = parseFloat(outlineWidth) + parseFloat(outlineOffset);
          const box = link.getBoundingClientRect();
          const strip = link.parentElement.getBoundingClientRect();
          return {
            name: link.textContent,
            whole: box.left - ring >= strip.left && box.right + ring <= strip.right,
          };
        });
        assert.equal(shown.name, name);
        if (!shown.whole) cutLinks.push(name);
      }
      assert.deepEqual(cutLinks, [], "the contents strip shows each link's whole focus ring");

      // A smooth scroll still running when the test clicks moves the button away from the pointer.
      await page.emulateMediaFeatures([{ name: "prefers-reduced-motion", value: "reduce" }]);
      const target = await frame.$eval("nav.toc .wrap", (strip) => {
        document.activeElement.blur();
        strip.scrollLeft = 0;
        const { right } = strip.getBoundingClientRect();
        const link = [...strip.children].find((a) => a.getBoundingClientRect().right > right);
        const box = link.getBoundingClientRect();
        strip.scrollLeft = box.left + box.width / 2 - right;
        return link.hash;
      });
      const nav = await frame.$("nav.toc .wrap");
      await nav.scrollIntoView();
      const strip = await nav.boundingBox();
      await page.mouse.click(strip.x + strip.width - 4, strip.y + strip.height / 2);
      assert.equal(
        await frame.evaluate(() => location.hash),
        target,
        "a press at the strip's edge opens a partly cut link",
      );

      await page.click("#d-doc .html-page-expand");
      frame = await kitFrame(page);
      assert.deepEqual(
        await frame.evaluate(() => ({
          beside:
            document.querySelector("nav.toc").getBoundingClientRect().right <=
            document.querySelector("main").getBoundingClientRect().left,
          sideways: document.documentElement.scrollWidth > innerWidth,
        })),
        { beside: true, sideways: false },
        "the contents rail sits beside the expanded page",
      );
      await frame.click("[data-flow=today]");
      assert.deepEqual(
        await frame.$$eval("svg.wide", (svgs) =>
          svgs
            .filter((svg) => svg.parentElement.scrollWidth > svg.parentElement.clientWidth)
            .map((svg) => svg.getAttribute("aria-label")),
        ),
        [],
        "every diagram fits beside the contents rail",
      );
      await frame.focus("nav.toc a");
      await page.keyboard.press("Tab");
      assert.equal(
        await frame.evaluate(() => {
          const link = document.activeElement;
          const { outlineWidth, outlineOffset } = getComputedStyle(link);
          const ring = parseFloat(outlineWidth) + parseFloat(outlineOffset);
          const rail = document.querySelector("nav.toc").getBoundingClientRect();
          return (
            link.matches("nav.toc a") && link.getBoundingClientRect().right + ring <= rail.right
          );
        }),
        true,
        "the contents rail shows a link's whole focus ring",
      );
      await page.setViewport({ width: 1160, height: 900, deviceScaleFactor: 1 });
      await frame.waitForFunction(() => innerWidth < 1160);
      const cut = [];
      await frame.$eval("#svg-road [data-id=s1]", (node) => node.focus());
      for (const id of ["s2", "s3", "s4", "s5", "s6"]) {
        await page.keyboard.press("Tab");
        const shown = await frame.$eval("#svg-road", (svg) => {
          const box = document.activeElement.getBoundingClientRect();
          const view = svg.parentElement.getBoundingClientRect();
          return {
            id: document.activeElement.dataset.id,
            whole: box.left >= view.left - 1 && box.right <= view.right + 1,
          };
        });
        assert.equal(shown.id, id);
        if (!shown.whole) cut.push(id);
      }
      assert.deepEqual(cut, [], "a focused diagram box scrolls into view");
      await page.setViewport({ width: 1280, height: 900, deviceScaleFactor: 1 });
      await frame.waitForFunction(() => innerWidth > 1160);
      await frame.click("[data-st=exp]");
      await page.evaluate(() => {
        window.__kitBarrier = new Promise((resolve) =>
          addEventListener("message", (e) => e.data?.type === "kit-test-barrier" && resolve()),
        );
      });
      await page.keyboard.press("Escape");
      await frame.evaluate(() => parent.postMessage({ type: "kit-test-barrier" }, "*"));
      await page.evaluate(() => window.__kitBarrier);
      assert.deepEqual(
        {
          pressed: await frame.$eval("[data-st=page]", (b) => b.getAttribute("aria-pressed")),
          expanded: await page.$eval("#d-doc .html-page", (b) => b.classList.contains("expanded")),
        },
        { pressed: "true", expanded: true },
        "the sample Escape keeps the box expanded",
      );
      await page.keyboard.press("Escape");
      await page.waitForFunction(
        () => !document.querySelector("#d-doc .html-page").classList.contains("expanded"),
      );
      assert.equal(
        await page.evaluate(
          () => document.activeElement === document.querySelector("#d-doc .html-page-expand"),
        ),
        true,
      );

      await page.setViewport({ width: 390, height: 844, deviceScaleFactor: 1 });
      frame = await kitFrame(page);
      await frame.waitForFunction(() => innerWidth < 390);
      assert.deepEqual(
        await frame.$$eval(".seg", (segs) => segs.map((s) => s.scrollWidth <= s.clientWidth)),
        [true, true],
        "every toggle label fits on a phone",
      );

      assert.deepEqual(errors, []);
      assert.deepEqual(external, [], "no external request was attempted");
      assert.deepEqual(csp, [], "no CSP refusal");
    } finally {
      await context.close();
    }
  });
});

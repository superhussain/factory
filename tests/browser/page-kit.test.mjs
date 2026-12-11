// The page.html shell runs in the decision tab's sandboxed frame at desktop and phone
// sizes: 14 kit sections, nav links that land, no sideways scroll, no network, no CSP
// refusals. A nav click keeps the Display theme. Escape in a filled filter clears it,
// and the next Escape inside the expanded frame collapses it.
// node --test.
import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";
import { waitForBoard } from "../support/board-ready.cjs";

const PAGE_HTML = await readFile(
  new URL("../../skills/factory/references/page.html", import.meta.url),
  "utf8",
);

// Chrome can swap the frame right after it attaches, so poll for a live one that rendered.
async function kitFrame(page) {
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    for (const f of page.frames()) {
      if (f.detached || !f.url().split("#")[0].endsWith("/decision.walkthrough.html")) continue;
      const title = await f.$eval("h1", (h) => h.textContent).catch(() => "");
      if (title === "Batch ticket writes") return f;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error("no live page frame rendered within 30s");
}

const setTheme = (page, value) =>
  page.evaluate((v) => {
    const select = document.getElementById("display-theme");
    select.value = v;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  }, value);

test("the page shell renders in a dashboard frame and Escape inside it collapses", async () => {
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
      ["001-kit/decision.walkthrough.html", PAGE_HTML, "text/html"],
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

      // 1. At both sizes: 14 sections, every nav link lands on an id, no sideways scroll.
      for (const [width, height] of [
        [1280, 900],
        [390, 844],
      ]) {
        await page.setViewport({ width, height, deviceScaleFactor: 1 });
        const frame = await kitFrame(page);
        assert.deepEqual(
          await frame.evaluate(() => ({
            sections: document.querySelectorAll("[data-kit]").length,
            missing: [...document.querySelectorAll(".kit-nav a")]
              .map((a) => a.getAttribute("href").slice(1))
              .filter((id) => !document.getElementById(id)),
            links: document.querySelectorAll(".kit-nav a").length,
            fits: document.documentElement.scrollWidth <= window.innerWidth,
          })),
          { sections: 14, missing: [], links: 13, fits: true },
          `${width}x${height}`,
        );
      }

      // 2. With Display Dark, a nav click lands on its section and keeps the theme.
      await page.setViewport({ width: 1280, height: 900, deviceScaleFactor: 1 });
      await setTheme(page, "dark");
      let frame = await kitFrame(page);
      await frame.waitForFunction(() => document.documentElement.dataset.theme === "dark");
      await frame.click('.kit-nav a[href="#criteria"]');
      await frame.waitForFunction(() => location.hash === "#criteria");
      assert.deepEqual(
        await frame.evaluate(() => ({
          hash: location.hash,
          theme: document.documentElement.dataset.theme,
        })),
        { hash: "#criteria", theme: "dark" },
      );
      await setTheme(page, "system");
      await frame.waitForFunction(() => !("theme" in document.documentElement.dataset));

      // 3. Expanded, Escape in a filled filter clears it and the page stays open. The next
      // Escape collapses it, focus on Expand.
      await page.click("#d-doc .html-page-expand");
      assert.equal(
        await page.$eval("#d-doc .html-page", (b) => b.classList.contains("expanded")),
        true,
      );
      frame = await kitFrame(page);
      await frame.type("#kit-filter", "batch");
      assert.equal(await frame.$$eval("#criteria tbody tr[hidden]", (rows) => rows.length), 1);
      await page.keyboard.press("Escape");
      const filtered = await frame.evaluate(() => ({
        value: document.getElementById("kit-filter").value,
        hidden: document.querySelectorAll("#criteria tbody tr[hidden]").length,
      }));
      assert.deepEqual(
        {
          ...filtered,
          expanded: await page.$eval("#d-doc .html-page", (b) => b.classList.contains("expanded")),
        },
        { value: "", hidden: 0, expanded: true },
      );
      await page.keyboard.press("Escape");
      await page.waitForFunction(
        () => !document.querySelector("#d-doc .html-page").classList.contains("expanded"),
      );
      assert.deepEqual(
        await page.evaluate(() => ({
          focused: document.activeElement === document.querySelector("#d-doc .html-page-expand"),
          text: document.querySelector("#d-doc .html-page-expand").textContent,
        })),
        { focused: true, text: "Expand" },
      );

      assert.deepEqual(errors, []);
      assert.deepEqual(external, [], "no external request was attempted");
      assert.deepEqual(csp, [], "no CSP refusal");
    } finally {
      await context.close();
    }
  });
});

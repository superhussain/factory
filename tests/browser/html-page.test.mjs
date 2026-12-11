// A page with an HTML file beside it opens on that file in a sandboxed frame. Page and
// Markdown switch views, Expand fills the window, and a board update keeps the open frame.
// A page without HTML stays markdown, and a merged round page keeps its walkthrough bar.
// node --test.
import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";
import { waitForBoard, clickNow } from "../support/board-ready.cjs";

const SPEC_DOC = `# Spec: page view

Synthetic page fixture.

#### 1. Today

- One.

#### 2. After

- Two.
`;

const MAP_HTML = await readFile(
  new URL("../fixtures/walkthrough-map.html", import.meta.url),
  "utf8",
);

test("an HTML page opens as the page, with Page and Markdown modes", async () => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, [
      {
        id: "001-page",
        project: "sample",
        stage: "build",
        rounds: [{ security: "SKIPPED", ux: "SKIPPED", ui: "PASS", code: "SKIPPED" }],
        title: "Synthetic page",
        updated: "2026-01-01T00:00:00Z",
      },
    ]);
    for (const [path, body, type] of [
      ["001-page/spec.md", SPEC_DOC, "text/markdown"],
      ["001-page/walkthrough.html", MAP_HTML, "text/html"],
      ["001-page/build.md", "# Build\n\nPlain page.\n", "text/markdown"],
      ["001-page/round-1/review-ui.md", "PASS\n\nThe synthetic UI review.\n", "text/markdown"],
      ["001-page/round-1/review-ui.walkthrough.html", MAP_HTML, "text/html"],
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
    await page.setViewport({ width: 1440, height: 900, deviceScaleFactor: 1 });
    try {
      await page.goto(origin + "/dashboard.html", { waitUntil: "domcontentloaded" });
      await waitForBoard(page);
      await page.waitForSelector('.card[data-id="001-page"]');
      await clickNow(page, '.card[data-id="001-page"]');
      await page.waitForSelector("#d-doc .html-page-frame.loaded");

      // 1. Page mode: one sandboxed frame, no stepper, no markdown heading.
      assert.deepEqual(
        await page.evaluate(() => ({
          frames: document.querySelectorAll("#d-doc .html-page-frame").length,
          sandbox: document.querySelector("#d-doc .html-page-frame").getAttribute("sandbox"),
          steppers: document.querySelectorAll("#d-doc .html-stepper").length,
          h1: document.querySelectorAll("#d-doc h1").length,
        })),
        { frames: 1, sandbox: "allow-scripts", steppers: 0, h1: 0 },
      );

      // 4. A re-render in Page mode keeps the same frame element.
      await page.evaluate(() => {
        window.firstFrame = document.querySelector("#d-doc .html-page-frame");
        renderDetail();
      });
      assert.equal(
        await page.evaluate(
          () => document.querySelector("#d-doc .html-page-frame") === window.firstFrame,
        ),
        true,
      );

      // 3. Expand fills the viewport less 12px a side. Escape collapses it, focus on Expand.
      await page.click("#d-doc .html-page-expand");
      assert.deepEqual(
        await page.evaluate(() => {
          const r = document.querySelector("#d-doc .html-page").getBoundingClientRect();
          return [r.x, r.y, r.width, r.height];
        }),
        [12, 12, 1416, 876],
      );
      await page.keyboard.press("Escape");
      assert.deepEqual(
        await page.evaluate(() => ({
          expanded: document.querySelector("#d-doc .html-page").classList.contains("expanded"),
          focused: document.activeElement === document.querySelector("#d-doc .html-page-expand"),
          text: document.querySelector("#d-doc .html-page-expand").textContent,
        })),
        { expanded: false, focused: true, text: "Expand" },
      );

      // Escape pressed inside the walkthrough-map frame collapses it too.
      const expanded = () =>
        page.$eval("#d-doc .html-page", (b) => b.classList.contains("expanded"));
      await page.click("#d-doc .html-page-expand");
      const frame = page
        .frames()
        .find((f) => !f.detached && f.url().split("#")[0].endsWith("/001-page/walkthrough.html"));
      await frame.click("#doc-title");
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

      // The close message from the dashboard window itself leaves the box expanded.
      // The second message arrives after onPageClose has handled the first.
      await page.click("#d-doc .html-page-expand");
      await page.evaluate(
        () =>
          new Promise((resolve) => {
            addEventListener("message", (e) => e.data === "done" && resolve());
            window.postMessage({ type: "factory-page-close", v: 1 }, "*");
            window.postMessage("done", "*");
          }),
      );
      assert.equal(await expanded(), true);
      await page.click("#d-doc .html-page-expand");

      // 2. Markdown shows the markdown and stepper. Page brings the frame back.
      await page.click("#d-doc .html-page-modes button:nth-child(2)");
      await page.waitForSelector("#d-doc .stepper");
      assert.deepEqual(
        await page.evaluate(() => ({
          pressed: document
            .querySelector("#d-doc .html-page-modes button:nth-child(2)")
            .getAttribute("aria-pressed"),
          h1: document.querySelector("#d-doc h1").textContent,
          frames: document.querySelectorAll("#d-doc iframe").length,
          focused: document.activeElement?.textContent,
        })),
        { pressed: "true", h1: "Spec: page view", frames: 0, focused: "Markdown" },
      );
      await page.click("#d-doc .html-page-modes button:nth-child(1)");
      await page.waitForSelector("#d-doc .html-page-frame.loaded");
      assert.equal(await page.evaluate(() => document.activeElement?.textContent), "Page");

      // 5. A page without HTML stays markdown.
      await page.click('.tab[data-name="build.md"]');
      await page.waitForFunction(
        () => document.querySelector("#d-doc h1")?.textContent === "Build",
      );
      assert.equal(await page.evaluate(() => document.querySelectorAll(".html-page").length), 0);

      // 5. A merged round page keeps its Interactive walkthrough bar.
      await page.click('.tab[data-name="review-ui.md"]');
      await page.waitForSelector("#d-doc .html-stepper");
      assert.deepEqual(
        await page.evaluate(() => ({
          bar: document.querySelector("#d-doc .html-stepper-name").textContent,
          pages: document.querySelectorAll(".html-page").length,
        })),
        { bar: "Interactive walkthrough", pages: 0 },
      );
    } finally {
      await context.close();
    }
  });
});

test("a page-named HTML file wins over the walkthrough name", async () => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, [
      {
        id: "002-names",
        project: "sample",
        stage: "build",
        title: "Synthetic names",
        updated: "2026-01-01T00:00:00Z",
      },
    ]);
    for (const [path, body, type] of [
      ["002-names/spec.md", SPEC_DOC, "text/markdown"],
      [
        "002-names/spec.html",
        "<!doctype html><title>Spec page</title><p>Spec page</p>",
        "text/html",
      ],
      ["002-names/walkthrough.html", MAP_HTML, "text/html"],
      ["002-names/build.md", "# Build\n\nPlain page.\n", "text/markdown"],
      ["002-names/build.walkthrough.html", MAP_HTML, "text/html"],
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
    await page.setViewport({ width: 1440, height: 900, deviceScaleFactor: 1 });
    try {
      await page.goto(origin + "/dashboard.html", { waitUntil: "domcontentloaded" });
      await waitForBoard(page);
      await page.waitForSelector('.card[data-id="002-names"]');
      await clickNow(page, '.card[data-id="002-names"]');
      await page.waitForSelector("#d-doc .html-page-frame.loaded");
      assert.equal(
        await page.$eval("#d-doc .html-page-frame", (f) => f.dataset.key),
        "002-names/spec.html",
      );
      await page.evaluate(() => {
        location.hash = "#002-names/build";
      });
      await page.waitForFunction(
        () =>
          document.querySelector("#d-doc .html-page-frame")?.dataset.key ===
          "002-names/build.walkthrough.html",
      );
    } finally {
      await context.close();
    }
  });
});

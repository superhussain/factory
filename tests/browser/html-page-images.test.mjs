// A job's HTML page shows the PNG, JPEG, GIF and WebP files from its own job folder. Another
// job's image, an outside host and fetch stay blocked by the frame CSP. node --test.
import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import { prepareAssets } from "../../tools/assets.mjs";
import { withBrowserFixture, seedProject, seedBoard } from "../support/browser-server.mjs";
import { waitForBoard, clickNow } from "../support/board-ready.cjs";
import { PAGE_IMAGES } from "../support/page-images.mjs";

const PAGE_HTML = await readFile(new URL("../fixtures/page-images.html", import.meta.url), "utf8");

const PROBE =
  "png:loaded jpeg:loaded gif:loaded webp:loaded other:blocked outside:blocked fetch:blocked";

test("a job's HTML page shows its own images and reaches nothing else", async () => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, [
      {
        id: "001-images",
        project: "sample",
        stage: "build",
        title: "Synthetic page images",
        updated: "2026-01-01T00:00:00Z",
      },
    ]);
    for (const [path, body, type] of [
      ["001-images/spec.md", "# Spec: page images\n\nSynthetic page images.\n", "text/markdown"],
      ["001-images/walkthrough.html", PAGE_HTML, "text/html"],
      ...PAGE_IMAGES.map(([name, bytes, type]) => ["001-images/" + name, bytes, type]),
      ["002-other/after-board.png", PAGE_IMAGES[0][1], "image/png"],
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
    const requests = [],
      external = [],
      pageResponses = [];
    await page.setRequestInterception(true);
    page.on("request", (request) => {
      requests.push(request.url());
      if (new URL(request.url()).origin !== origin) {
        external.push(request.url());
        return request.abort();
      }
      return request.continue();
    });
    page.on("response", (response) => {
      if (response.url().split("#")[0].endsWith("/001-images/walkthrough.html"))
        pageResponses.push(response);
    });
    try {
      await page.goto(origin + "/dashboard.html", { waitUntil: "domcontentloaded" });
      await waitForBoard(page);
      await page.waitForSelector('.card[data-id="001-images"]');
      await clickNow(page, '.card[data-id="001-images"]');
      await page.waitForSelector("#d-doc .html-page-frame.loaded");

      const frame = page
        .frames()
        .find((f) => f.url().split("#")[0].endsWith("/001-images/walkthrough.html"));
      assert.ok(frame, "the page frame is attached");
      await frame.waitForFunction(() =>
        document.getElementById("img-probe").textContent.includes("fetch:"),
      );

      // Criterion 2: the job's four images load, and everything else is blocked.
      assert.equal(await frame.$eval("#img-probe", (p) => p.textContent), PROBE);

      // Criterion 3: no request reached another job or another origin.
      assert.deepEqual(
        requests.filter((u) => u.includes("/002-other/")),
        [],
      );
      assert.deepEqual(external, []);
      const served = pageResponses.find((r) => r.request().resourceType() === "document");
      assert.ok(served, "the page's document response was recorded");
      assert.ok(
        served
          .headers()
          ["content-security-policy"].includes(`img-src data: ${origin}/jobs/sample/001-images/;`),
        served.headers()["content-security-policy"],
      );
    } finally {
      await context.close();
    }
  });
});

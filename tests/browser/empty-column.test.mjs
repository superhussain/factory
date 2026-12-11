// An expanded empty column on a phone reads "Nothing here" on one line.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import {
  withBrowserFixture,
  seedProject,
  seedBoard,
  blockLiveEvents,
} from "../support/browser-server.mjs";

const JOBS = [
  {
    id: "004-plain",
    project: "sample",
    title: "004-plain",
    stage: "build",
    round: 1,
    updated: "2026-01-02T12:00:00Z",
  },
];

test("an expanded empty column says Nothing here", { timeout: 120000 }, async () => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, JOBS);
    const errors = [];
    const page = await browser.newPage();
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.setViewport({ width: 390, height: 844, isMobile: true, hasTouch: true });
    await blockLiveEvents(page);
    await page.goto(origin + "/", { waitUntil: "domcontentloaded" });
    await page.waitForSelector('.card[data-id="004-plain"]');
    await page.click('.column-toggle[data-stage="review"]');
    await page.waitForSelector("#column-cards-review:not([hidden])");
    // The text's own box, without the 8 px block padding, so one 12 px line measures under 30 px.
    const empty = await page.$eval("#column-cards-review .empty", (el) => {
      const range = document.createRange();
      range.selectNodeContents(el);
      return { text: el.textContent, height: range.getBoundingClientRect().height };
    });
    assert.equal(empty.text, "Nothing here");
    assert.ok(empty.height < 30, `height ${empty.height}`);
    assert.deepEqual(errors, []);
  });
});

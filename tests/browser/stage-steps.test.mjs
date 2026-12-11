// A Needs you card in a pipeline stage shows five stage dots in its stage chip, with the paused stage filled.
// needs-human keeps its plain chip, a card outside Needs you has no stepper, and at 390 the chip stays inside its card.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import {
  withBrowserFixture,
  seedProject,
  seedBoard,
  blockLiveEvents,
} from "../support/browser-server.mjs";

const AT = "2026-01-02T12:00:00Z";
const job = (id, stage, extra) => ({
  id,
  project: "sample",
  title: id,
  stage,
  round: 1,
  updated: AT,
  ...extra,
});
const JOBS = [
  job("051-sample-retry", "build", { needs: "Pick a retry limit" }),
  job("042-sample-export", "pr-open", {
    escalated: true,
    pr: "https://github.com/example/sample/pull/42",
  }),
  job("046-sample-human", "needs-human", {}),
  job("004-plain", "build", {}),
];

const stepper = (page, id) =>
  page.$eval(`.card.needs-you[data-id="${id}"] .chip.stage-steps`, (chip) => ({
    dots: [...chip.querySelectorAll(".steps i")].map((i) => i.className),
    hidden: chip.querySelector(".steps").getAttribute("aria-hidden"),
    visible: [...chip.childNodes]
      .filter((n) => n.nodeType === 3)
      .map((n) => n.textContent)
      .join(""),
    sr: chip.querySelector(".sr-only").textContent,
    title: chip.title,
  }));

test("stage steps", { timeout: 120000 }, async () => {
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
    await page.setViewport({ width: 1280, height: 800 });
    await blockLiveEvents(page);
    await page.goto(origin + "/", { waitUntil: "domcontentloaded" });
    await page.waitForSelector('.card.needs-you[data-id="051-sample-retry"]');

    assert.deepEqual(await stepper(page, "051-sample-retry"), {
      dots: ["done", "here", "todo", "todo", "todo"],
      hidden: "true",
      visible: "build",
      sr: ", step 2 of 5",
      title: "Paused at build, step 2 of 5",
    });
    assert.deepEqual(await stepper(page, "042-sample-export"), {
      dots: ["done", "done", "done", "done", "here"],
      hidden: "true",
      visible: "pr-open",
      sr: ", step 5 of 5",
      title: "Paused at pr-open, step 5 of 5",
    });
    assert.equal(
      await page.$eval(
        '.card.needs-you[data-id="046-sample-human"] .tags',
        (tags) => tags.innerHTML,
      ),
      '<span class="chip">needs-human</span>',
    );
    assert.equal(await page.$$eval('.card[data-id="004-plain"]', (cards) => cards.length), 1);
    assert.equal(await page.$('.card[data-id="004-plain"] .stage-steps'), null);

    const phone = await browser.newPage();
    phone.on("pageerror", (error) => errors.push(String(error)));
    await phone.setViewport({ width: 390, height: 844, isMobile: true, hasTouch: true });
    await blockLiveEvents(phone);
    await phone.goto(origin + "/", { waitUntil: "domcontentloaded" });
    await phone.waitForSelector('.card.needs-you[data-id="051-sample-retry"] .chip.stage-steps');
    const edges = await phone.$eval(
      '.card.needs-you[data-id="051-sample-retry"] .chip.stage-steps',
      (chip) => ({
        chip: chip.getBoundingClientRect().right,
        card: chip.closest(".card").getBoundingClientRect().right,
      }),
    );
    assert.ok(edges.chip > 0, "stepper chip is laid out at 390");
    assert.ok(edges.chip <= edges.card, `chip right ${edges.chip} > card right ${edges.card}`);
    assert.deepEqual(errors, []);
  });
});

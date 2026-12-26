// A job that names an offline host shows "Waits for <host>" on its card and in the drawer. Both
// clear once the host reports in again or the job is claimed.
import assert from "node:assert/strict";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import {
  withBrowserFixture,
  seedProject,
  seedBoard,
  blockLiveEvents,
  serveHostList,
} from "../support/browser-server.mjs";

const AT = "2026-01-02T12:00:00Z";
const job = (id, needs_host, extra) => ({
  id,
  project: "sample",
  title: id,
  stage: "idea",
  idea: id,
  updated: AT,
  needs_host,
  ...extra,
});
const JOBS = [
  job("205-finish-the-rollout", "host-b", {
    refs: [{ id: "198-sample-export", kind: "follow-up-of" }],
  }),
  job("206-sample-build", "host-b", { stage: "build" }),
  job("207-sample-claimed", "host-b", {
    claim: { at: AT, by: "host-a:00000000-0000-4000-8000-000000000001", device: "host-a" },
  }),
  job("208-sample-closed", "host-b", { stage: "closed", done: AT }),
  job("209-sample-online", "host-a"),
  job("210-sample-unwatched", "host-c"),
  job("211-sample-retired", "host-d"),
  job("212-sample-unknown", "host-x"),
  job("213-sample-none", null),
];
const STATUS = { seen: AT, os: "linux", scheduler: "systemd", doctor: "ok", routes: [] };
const host = (id, label, offline, extra) => ({
  id,
  label,
  state: "active",
  offline,
  token_tail: "0000",
  max_inflight: 1,
  status: STATUS,
  ...extra,
});
const TEXT = "Waits for Host B";

test("needs host chip", { timeout: 120000 }, async () => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, JOBS);
    const hosts = [
      host("host-a", "Host A", false),
      host("host-b", "Host B", true),
      host("host-c", "Host C", true, { status: { ...STATUS, scheduler: "none" } }),
      host("host-d", "Host D", true, { state: "retired" }),
    ];
    const errors = [];
    const page = await browser.newPage();
    page.on("pageerror", (error) => errors.push(String(error)));
    await blockLiveEvents(page);
    await serveHostList(page, hosts);
    await page.goto(origin + "/#205-finish-the-rollout", { waitUntil: "domcontentloaded" });
    await page.waitForSelector(".chip.needs-host");
    const chips = () =>
      page.$$eval(".card", (cards) =>
        Object.fromEntries(
          cards
            .filter((c) => c.querySelector(".chip.needs-host"))
            .map((c) => [c.dataset.id, c.querySelector(".chip.needs-host").textContent]),
        ),
      );
    assert.deepEqual(await chips(), {
      "205-finish-the-rollout": TEXT,
      "206-sample-build": TEXT,
    });
    const card = '.card[data-id="205-finish-the-rollout"]';
    assert.equal(
      await page.$eval(card + " .chip.needs-host", (el) => el.title),
      "Pickup leaves this job alone until Host B is online.",
    );
    assert.equal(await page.$(card + " .chip.held"), null, "a named host skips the batch hold");
    await page.waitForSelector("#d-needs-host:not([hidden])");
    assert.equal(await page.$eval("#d-needs-host", (el) => el.textContent), TEXT);

    // A claim clears the chip and the drawer line, and releasing it brings both back.
    const setClaim = (claim) =>
      page.evaluate((claim) => {
        const j = jobs.find((x) => x.id === "205-finish-the-rollout");
        if (claim) j.claim = claim;
        else delete j.claim;
        document.activeElement?.blur();
        clockTick();
      }, claim);
    await setClaim(JOBS[2].claim);
    assert.deepEqual(await chips(), { "206-sample-build": TEXT });
    assert.equal(await page.$eval("#d-needs-host", (el) => el.hidden), true);
    await setClaim(null);
    assert.equal(await page.$eval("#d-needs-host", (el) => el.hidden), false);

    // The tick rereads the hosts only once five minutes have passed, then the next tick redraws.
    hosts[1].offline = false;
    await page.evaluate(async () => {
      await refreshHostStates();
      clockTick();
    });
    assert.equal(await page.$eval("#d-needs-host", (el) => el.hidden), false);
    const reread = page.waitForResponse((r) => new URL(r.url()).pathname === "/api/hosts");
    await page.evaluate(() => {
      const later = Date.now() + 300001;
      Date.now = () => later;
      clockTick();
    });
    await reread;
    await page.waitForFunction(() => {
      clockTick();
      return document.getElementById("d-needs-host").hidden;
    });
    assert.deepEqual(await chips(), {});
    assert.deepEqual(errors, []);
  });
});

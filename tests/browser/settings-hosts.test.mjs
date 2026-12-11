// Settings Hosts section and the pickup host checkboxes: add, pair code, save, conflict,
// retire and new code against one owned local Worker, then the fixture registry for cards,
// presence, Confirm, the checkbox controls, the save-time check, keyboard and mobile width.
import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { prepareAssets } from "../../tools/assets.mjs";
import {
  withBrowserFixture,
  seedProject,
  seedBoard,
  serveHostList,
} from "../support/browser-server.mjs";
import { waitForBoard } from "../support/board-ready.cjs";

const HOSTS = JSON.parse(
  await readFile(new URL("../fixtures/hosts-list.json", import.meta.url), "utf8"),
);
const CODE = /^[A-HJ-NP-Z2-9]{5}-[A-HJ-NP-Z2-9]{5}$/;
const CONFLICT = "This host changed elsewhere. Your edits are kept. Load latest, then try again.";
const wait = { polling: 50 };
const captureDir = process.env.FACTORY_CAPTURE_DIR;

const freezeClock = (page) =>
  page.evaluateOnNewDocument(() => {
    const RealDate = Date;
    window.Date = class extends RealDate {
      constructor(...args) {
        super(...(args.length ? args : ["2026-01-01T12:00:00Z"]));
      }
      static now() {
        return new RealDate("2026-01-01T12:00:00Z").getTime();
      }
    };
  });
// Host cards are rebuilt by every renderHosts(), and one load renders more than once.
// Find and use a card node in one in-page call so it cannot detach in between.
const setValue = (page, selector, value) =>
  page.evaluate(
    (s, v) => {
      const el = document.querySelector(s);
      el.value = v;
      el.dispatchEvent(new Event("input", { bubbles: true }));
    },
    selector,
    value,
  );
const clickNow = (page, selector) =>
  page.evaluate((s) => document.querySelector(s).click(), selector);
const shoot = async (page, selector, path) =>
  page.screenshot({
    path,
    clip: await page.evaluate((s) => {
      const el = document.querySelector(s);
      if (!el) throw new Error("shoot: no element matches " + s);
      const r = el.getBoundingClientRect();
      return { x: r.x + scrollX, y: r.y + scrollY, width: r.width, height: r.height };
    }, selector),
  });
const read = (page, selector, name) =>
  page.evaluate(
    (s, n) => {
      const el = document.querySelector(s);
      if (!el) throw new Error("read: no element matches " + s);
      if (!(n in el)) throw new Error("read: " + s + " has no property " + n);
      if (el[n] === undefined) throw new Error("read: " + s + "." + n + " is undefined");
      return el[n];
    },
    selector,
    name,
  );
const cardMessage = (page, id) =>
  read(page, `.host-card[data-id="${id}"] .host-msg`, "textContent");
const waitCardMessage = (page, id, text) =>
  page.waitForFunction(
    (i, t) => document.querySelector(`.host-card[data-id="${i}"] .host-msg`)?.textContent === t,
    wait,
    id,
    text,
  );
const badge = (page, id) => read(page, `.host-card[data-id="${id}"] .host-badge`, "textContent");
const rows = (page, group) =>
  page.$$eval(`#${group} label`, (labels) =>
    labels.map((label) => [
      label.querySelector("input").value,
      label.querySelector("input").checked,
      label.querySelector(".host-badge")?.textContent ?? "",
    ]),
  );
const pipelineStatus = (page) => page.$eval("#pipeline-status", (el) => el.textContent);
const waitScopeOption = (page) =>
  page.waitForSelector('#pipeline-scope option[value="projects/sample"]', wait);

test("settings hosts", { timeout: 240000 }, async (t) => {
  await prepareAssets();
  await withBrowserFixture(async ({ browser, origin }) => {
    await seedProject(
      origin,
      "sample",
      "---\nrepo: example/sample\nbase: main\ntitle: Synthetic sample\n---\n",
    );
    await seedBoard(origin, [
      {
        id: "001-sample",
        project: "sample",
        title: "Synthetic sample job",
        stage: "spec",
        updated: "2026-01-01T00:00:00Z",
      },
    ]);
    const errors = [];
    const context = await browser.createBrowserContext();
    const open = async (hash, list) => {
      const page = await context.newPage();
      await page.setViewport({ width: 1280, height: 900 });
      page.on("pageerror", (error) => errors.push(String(error)));
      page.on("dialog", (dialog) => dialog.accept());
      if (list !== undefined) {
        await freezeClock(page);
        await serveHostList(page, list);
      }
      await page.goto(origin + "/" + hash, { waitUntil: "domcontentloaded" });
      await page.waitForSelector("#settings-page:not([hidden])", wait);
      return page;
    };

    const live = await open("#/settings/hosts");

    await t.test("hosts H1 route and add host with a one-time code", async () => {
      await live.waitForSelector("#settings-hosts:not([hidden])", wait);
      assert.equal(
        await live.$eval("#settings-nav-hosts", (el) => el.getAttribute("aria-current")),
        "page",
      );
      assert.equal(await live.evaluate(() => document.activeElement?.id), "hosts-settings-heading");
      await live.waitForFunction(
        () =>
          document.getElementById("hosts-status").textContent === "No hosts yet. Add one below.",
        wait,
      );
      await live.click("#settings-back");
      await live.waitForFunction(() => document.getElementById("settings-page").hidden, wait);
      await live.goBack();
      await live.waitForSelector("#settings-hosts:not([hidden])", wait);

      await live.type("#host-add-id", "test-host");
      await live.type("#host-add-label", "Test host");
      await live.click("#host-add-save");
      await live.waitForSelector("#host-code:not([hidden])", wait);
      const command = await read(live, "#host-code-command", "textContent");
      const code = command.split(" ").at(-1);
      assert.match(code, CODE);
      assert.equal(command, "<installed-skill>/runtime/factory host pair test-host " + code);
      assert.ok(
        (await read(live, "#host-code-text", "textContent")).startsWith(
          "Pairing code for test-host: " + code + ". It works once and expires at ",
        ),
      );
      await live.waitForSelector('.host-card[data-id="test-host"]', wait);
      assert.equal(await badge(live, "test-host"), "Pending pairing");
      const leaks = await live.evaluate(
        (c) =>
          [
            JSON.stringify({ ...sessionStorage }),
            JSON.stringify({ ...localStorage }),
            location.href,
          ].filter((text) => text.includes(c) || text.includes(c.replace("-", ""))),
        code,
      );
      assert.deepEqual(leaks, []);
      await live.click("#host-code-done");
      await assert.rejects(read(live, "#host-code", "hiddn"), /has no property hiddn/);
      await assert.rejects(
        shoot(live, "#no-such-node", "unused.png"),
        /shoot: no element matches #no-such-node/,
      );
      await live.evaluate(() => {
        Object.defineProperty(HTMLElement.prototype, "factoryProbe", {
          value: undefined,
          configurable: true,
        });
      });
      try {
        await assert.rejects(
          read(live, "#host-code", "factoryProbe"),
          /read: #host-code\.factoryProbe is undefined/,
        );
      } finally {
        await live.evaluate(() => {
          delete HTMLElement.prototype.factoryProbe;
        });
      }
      assert.equal(await read(live, "#host-code", "hidden"), true);
      assert.equal(await read(live, "#host-code-command", "textContent"), "");
    });

    await t.test("hosts H2 save and conflict keep typed values", async () => {
      await setValue(live, "#host-test-host-label", "Renamed");
      await setValue(live, "#host-test-host-max", "3");
      await clickNow(live, '[aria-label="Save Test host"]');
      await waitCardMessage(live, "test-host", "Saved.");
      await live.reload({ waitUntil: "domcontentloaded" });
      await waitForBoard(live);
      await live.waitForSelector('.host-card[data-id="test-host"]', wait);
      assert.equal(await read(live, "#host-test-host-label", "value"), "Renamed");
      assert.equal(await read(live, "#host-test-host-max", "value"), "3");
      await setValue(live, "#host-test-host-max", "0");
      await clickNow(live, '[aria-label="Save Renamed"]');
      await waitCardMessage(live, "test-host", "Saved.");
      await live.reload({ waitUntil: "domcontentloaded" });
      await waitForBoard(live);
      await live.waitForSelector('.host-card[data-id="test-host"]', wait);
      assert.equal(await read(live, "#host-test-host-max", "value"), "0");
      assert.ok(
        (await read(live, '.host-card[data-id="test-host"]', "textContent")).includes(
          "Picks up: nothing while paused. Max in flight is 0.",
        ),
      );
      await setValue(live, "#host-test-host-max", "");
      await clickNow(live, '[aria-label="Save Renamed"]');
      await waitCardMessage(
        live,
        "test-host",
        "Could not save: max_inflight: must be a whole number from 0 to 5",
      );
      assert.equal((await (await fetch(origin + "/api/hosts")).json())[0].max_inflight, 0);
      await setValue(live, "#host-test-host-max", "0");

      const [current] = await (await fetch(origin + "/api/hosts")).json();
      const patch = await fetch(origin + "/api/hosts/test-host", {
        method: "PATCH",
        headers: { "If-Match": current.etag, "Content-Type": "application/json" },
        body: JSON.stringify({ label: "Elsewhere" }),
      });
      assert.equal(patch.status, 200);
      await setValue(live, "#host-test-host-label", "Mine");
      await clickNow(live, '[aria-label="Save Renamed"]');
      await waitCardMessage(live, "test-host", CONFLICT);
      assert.equal(
        await live.evaluate(() =>
          document.querySelector('.host-card[data-id="test-host"] .host-msg').getAttribute("role"),
        ),
        "alert",
      );
      assert.equal(await read(live, "#host-test-host-label", "value"), "Mine");
    });

    await t.test("hosts H3 retire then new code", async () => {
      await live.click("#hosts-load");
      await live.waitForSelector('[aria-label="Retire Elsewhere"]', wait);
      assert.equal(await read(live, "#host-test-host-label", "value"), "Mine");
      await clickNow(live, '[aria-label="Retire Elsewhere"]');
      await waitCardMessage(live, "test-host", "Retired.");
      await live.waitForFunction(
        () =>
          document.querySelector('.host-card[data-id="test-host"] .host-badge')?.textContent ===
          "Retired",
        wait,
      );
      await clickNow(live, '[aria-label="New code Elsewhere"]');
      await live.waitForSelector("#host-code:not([hidden])", wait);
      assert.match((await read(live, "#host-code-command", "textContent")).split(" ").at(-1), CODE);
      await live.waitForFunction(
        () =>
          document.querySelector('.host-card[data-id="test-host"] .host-badge')?.textContent ===
          "Pending pairing",
        wait,
      );
      await live.click("#settings-nav-pipeline");
      await live.waitForSelector("#settings-pipeline:not([hidden])", wait);
      assert.equal(await read(live, "#host-code", "hidden"), true);
      await live.close();
    });

    await t.test("hosts H4 fixture cards, presence and Confirm", async (st) => {
      const page = await open("#/settings/hosts", HOSTS);
      let confirmed = null;
      page.on("request", (request) => {
        const path = new URL(request.url()).pathname;
        if (request.method() === "PATCH" && path === "/api/hosts/new-box") {
          confirmed = { body: request.postData(), ifMatch: request.headers()["if-match"] };
          return request.respond(
            { status: 200, contentType: "application/json", body: JSON.stringify(HOSTS[1]) },
            1,
          );
        }
        if (request.method() === "GET" && path === "/api/pipeline/effective/sample")
          return request.respond(
            {
              status: 200,
              contentType: "application/json",
              body: JSON.stringify({ pickup: { enabled: true, hosts: ["studio-mac"] } }),
            },
            1,
          );
      });
      await page.click("#hosts-load");
      await page.waitForFunction(
        () =>
          document.querySelectorAll(".host-card").length === 5 &&
          document.querySelector('.host-card[data-id="studio-mac"]').textContent.includes("sample"),
        wait,
      );
      const cards = await page.evaluate(() =>
        [...document.querySelectorAll(".host-card")].map((li) => ({
          id: li.dataset.id,
          heading: li.querySelector("h4").textContent,
          seen: li.querySelector(".host-seen")?.textContent ?? null,
          actions: [...li.querySelectorAll(".actions button")].map((b) => b.textContent),
          routes: li.querySelector(".host-routes")?.querySelectorAll("tbody tr").length ?? null,
          routeInputs: li.querySelectorAll(".host-routes input").length,
          noRoutes: li.querySelector(".host-routes-empty")?.textContent ?? null,
          picks: [...li.querySelectorAll("p")].find((p) => p.textContent.startsWith("Picks up"))
            ?.textContent,
        })),
      );
      assert.deepEqual(cards, [
        {
          id: "lab-linux",
          heading: "Lab Linux",
          seen: "Offline, last seen 13 h ago",
          actions: ["Save", "Retire"],
          routes: null,
          routeInputs: 0,
          noRoutes: "No routes reported.",
          picks: "Picks up: no projects",
        },
        {
          id: "new-box",
          heading: "New box",
          seen: "No heartbeat yet",
          actions: ["Save", "Confirm", "Retire"],
          routes: null,
          routeInputs: 0,
          noRoutes: null,
          picks: "Picks up: no projects",
        },
        {
          id: "old-laptop",
          heading: "Old laptop",
          seen: null,
          actions: ["Save", "New code"],
          routes: null,
          routeInputs: 0,
          noRoutes: null,
          picks: "Picks up: no projects",
        },
        {
          id: "spare-pc",
          heading: "Spare PC",
          seen: "No heartbeat yet",
          actions: ["Save", "Retire", "New code"],
          routes: null,
          routeInputs: 0,
          noRoutes: null,
          picks: "Picks up: no projects",
        },
        {
          id: "studio-mac",
          heading: "Studio Mac",
          seen: "Seen 3 min ago",
          actions: ["Save", "Retire"],
          routes: 2,
          routeInputs: 0,
          noRoutes: null,
          picks: "Picks up: sample",
        },
      ]);
      assert.deepEqual(
        await page.evaluate(() => [
          document.querySelector("#host-studio-mac-max").getAttribute("aria-describedby"),
          document.querySelector("#host-studio-mac-max-help").textContent,
        ]),
        [
          "host-studio-mac-max-help",
          "Set 0 to pause pickup on this host. Jobs waiting on a human never count toward this limit.",
        ],
      );
      const studio = await read(page, '.host-card[data-id="studio-mac"]', "textContent");
      assert.ok(
        studio.includes(
          "macOS, launchd, last pickup 2026-01-01 11:00 UTC. Bundle 1a2b3c4. Doctor ok.",
        ),
        studio,
      );
      assert.ok(studio.includes("fallbackopencodeexample-model-bnone2026-01-01 13:00 UTC"), studio);
      assert.ok(
        (await read(page, '.host-card[data-id="lab-linux"]', "textContent")).includes(
          "Doctor failed: schedule-entry.",
        ),
      );
      await clickNow(page, '[aria-label="Confirm New box"]');
      await waitCardMessage(page, "new-box", "Confirmed. It picks up work now.");
      assert.deepEqual(confirmed, { body: '{"state":"active"}', ifMatch: '"etag-new-box"' });
      assert.equal(await cardMessage(page, "new-box"), "Confirmed. It picks up work now.");

      await st.test("hosts H6 keyboard and mobile width on hosts", async () => {
        const wanted = await page.evaluate(() =>
          [...document.querySelectorAll("#hosts-list button, #hosts-list input")].map(
            (el) => el.id || el.getAttribute("aria-label"),
          ),
        );
        const reached = new Set();
        await page.focus("#hosts-settings-heading");
        for (let i = 0; i < wanted.length + 10; i++) {
          await page.keyboard.press("Tab");
          reached.add(
            await page.evaluate(
              () => document.activeElement.id || document.activeElement.getAttribute("aria-label"),
            ),
          );
        }
        assert.deepEqual(
          wanted.filter((name) => !reached.has(name)),
          [],
        );
        await page.setViewport({ width: 390, height: 844 });
        await page.waitForFunction(() => document.documentElement.scrollWidth <= 390, wait);
      });
      await page.close();
    });

    await t.test("hosts H7 paused pill and Confirm copy", async () => {
      const paused = HOSTS.map((h) =>
        h.id === "new-box" || h.id === "old-laptop" ? { ...h, max_inflight: 0 } : h,
      );
      const page = await open("#/settings/hosts", paused);
      page.on("request", (request) => {
        const path = new URL(request.url()).pathname;
        if (request.method() === "PATCH" && path === "/api/hosts/new-box")
          return request.respond(
            {
              status: 200,
              contentType: "application/json",
              body: JSON.stringify({ ...paused.find((h) => h.id === "new-box"), state: "active" }),
            },
            1,
          );
      });
      await page.click("#hosts-load");
      await page.waitForFunction(() => document.querySelectorAll(".host-card").length === 5, wait);
      const pills = (id) =>
        page.evaluate(
          (s) => [...document.querySelectorAll(s)].map((el) => el.textContent),
          `.host-card[data-id="${id}"] .host-badge`,
        );
      assert.deepEqual(await pills("new-box"), ["Paired, not confirmed", "Paused"]);
      assert.deepEqual(await pills("old-laptop"), ["Retired"]);
      assert.deepEqual(await pills("studio-mac"), ["Active"]);
      await clickNow(page, '[aria-label="Confirm New box"]');
      await waitCardMessage(
        page,
        "new-box",
        "Confirmed. It stays paused while Max in flight is 0.",
      );
      await page.close();
    });

    await t.test("hosts H8 triage and doctor failures show in the alert color", async () => {
      const failing = HOSTS.map((h) =>
        h.id === "studio-mac"
          ? { ...h, status: { ...h.status, triage_failed_since: "2026-01-01T09:00:00Z" } }
          : h,
      );
      const page = await open("#/settings/hosts", failing);
      await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: "light" }]);
      await page.click("#hosts-load");
      await page.waitForFunction(() => document.querySelectorAll(".host-card").length === 5, wait);
      const card = '.host-card[data-id="studio-mac"]';
      const lab = '.host-card[data-id="lab-linux"]';
      if (captureDir) {
        await mkdir(captureDir, { recursive: true });
        await shoot(page, card, join(captureDir, "host-card-1280.png"));
        await shoot(page, lab, join(captureDir, "host-card-doctor-1280.png"));
        await page.setViewport({ width: 390, height: 844 });
        await shoot(page, card, join(captureDir, "host-card-390.png"));
      }
      // One in-page read, so a renderHosts() rebuild cannot split the values.
      const alerts = () =>
        page.evaluate(
          (studio, linux) => {
            const q = (s) => document.querySelector(s);
            const spoken = (el) =>
              [...el.childNodes]
                .filter((n) => !(n.nodeType === 1 && n.getAttribute("aria-hidden") === "true"))
                .map((n) => n.textContent)
                .join("");
            const meta = [...document.querySelectorAll(`${studio} p`)].find((p) =>
              p.textContent.startsWith("macOS, launchd"),
            );
            return {
              triage: spoken(q(`${studio} .host-triage`)),
              triageColor: getComputedStyle(q(`${studio} .host-triage`)).color,
              labTriage: q(`${linux} .host-triage`) !== null,
              doctor: spoken(q(`${linux} .host-doctor`)),
              doctorColor: getComputedStyle(q(`${linux} .host-doctor`)).color,
              studioDoctor: q(`${studio} .host-doctor`) !== null,
              metaColor: getComputedStyle(meta).color,
              icons: [studio, linux].map((s) => {
                const i = q(`${s} .host-alert-icon`);
                return [i.getAttribute("aria-hidden"), i.textContent];
              }),
            };
          },
          card,
          lab,
        );
      const text = {
        triage:
          "Warning: Backlog triage failing since 2026-01-01 09:00 UTC. Pickup still launches ideas. " +
          "See the host's pickup log for the error.",
        labTriage: false,
        doctor: "Warning: Doctor failed: schedule-entry.",
        icons: [
          ["true", "⚠︎"],
          ["true", "⚠︎"],
        ],
        studioDoctor: false,
      };
      assert.deepEqual(await alerts(), {
        ...text,
        triageColor: "rgb(209, 52, 47)",
        doctorColor: "rgb(209, 52, 47)",
        metaColor: "rgb(107, 114, 128)",
      });
      await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: "dark" }]);
      assert.deepEqual(await alerts(), {
        ...text,
        triageColor: "rgb(255, 107, 94)",
        doctorColor: "rgb(255, 107, 94)",
        metaColor: "rgb(156, 163, 175)",
      });
      await page.close();
    });

    await t.test("hosts H12 status dot before each name", async () => {
      const page = await open("#/settings/hosts", HOSTS);
      await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: "light" }]);
      await page.click("#hosts-load");
      await page.waitForFunction(() => document.querySelectorAll(".host-card").length === 5, wait);
      // One in-page read, so a renderHosts() rebuild cannot detach the cards first.
      const dots = await page.evaluate(() =>
        [...document.querySelectorAll(".host-card")].map((card) => {
          const dot = card.querySelector(".host-dot");
          return [
            card.dataset.id,
            dot && [
              dot.className,
              getComputedStyle(dot).backgroundColor,
              dot.getAttribute("aria-hidden"),
              card.firstElementChild === dot,
            ],
          ];
        }),
      );
      const offline = ["host-dot is-offline", "rgb(107, 114, 128)", "true", true];
      assert.deepEqual(Object.fromEntries(dots), {
        "studio-mac": ["host-dot is-online", "rgb(46, 157, 91)", "true", true],
        "lab-linux": offline,
        "new-box": offline,
        "spare-pc": offline,
        "old-laptop": null,
      });
      await page.close();
    });

    await t.test("hosts H9 the routes table fits the card at phone width", async () => {
      const page = await open("#/settings/hosts", HOSTS);
      await page.click("#hosts-load");
      await page.waitForFunction(() => document.querySelectorAll(".host-card").length === 5, wait);
      const table = '.host-card[data-id="studio-mac"] .host-routes';
      const fallback = `${table} tbody tr:last-child`;
      const display = () =>
        page.evaluate(
          (s) => getComputedStyle(document.querySelector(s)).display,
          `${fallback} td:last-child`,
        );
      // The accessibility tree can lag a resize or a late renderHosts(), so re-query and retry.
      const tableNode = async () => {
        for (let attempt = 1; attempt <= 40; attempt++) {
          const node = await page.accessibility.snapshot({
            root: await page.$(table),
            interestingOnly: false,
          });
          if (node) return [node.role, node.name];
          await new Promise((resolve) => setTimeout(resolve, 50));
        }
        throw new Error("tableNode: no accessibility node for " + table + " after 40 tries");
      };
      const roleOf = (s) => page.evaluate((q) => document.querySelector(q).getAttribute("role"), s);
      await page.setViewport({ width: 390, height: 844 });
      assert.equal(
        await page.evaluate((s) => {
          const el = document.querySelector(s);
          return el.scrollWidth <= el.clientWidth;
        }, table),
        true,
      );
      assert.equal(await read(page, `${fallback} td`, "textContent"), "fallback");
      assert.deepEqual(
        await page.evaluate(
          (s) => [...document.querySelectorAll(s)].map((el) => el.dataset.label),
          `${fallback} td`,
        ),
        ["Route", "Provider", "Model", "Effort", "Limited until"],
      );
      assert.equal(await display(), "block");
      assert.deepEqual(await tableNode(), ["table", "Routes (set on the device)"]);
      assert.deepEqual(
        [
          await roleOf(`${table} thead`),
          await roleOf(`${table} tbody`),
          await roleOf(`${table} tr`),
          await roleOf(`${table} th`),
          await roleOf(`${fallback} td:last-child`),
        ],
        ["rowgroup", "rowgroup", "row", "columnheader", "cell"],
      );
      await page.setViewport({ width: 1280, height: 900 });
      assert.equal(await display(), "table-cell");
      assert.deepEqual(await tableNode(), ["table", "Routes (set on the device)"]);
      assert.equal(
        await page.evaluate(
          (s) => getComputedStyle(document.querySelector(s)).textAlign,
          `${table} caption`,
        ),
        "left",
      );
      await page.close();
    });
    await t.test("hosts H11 the stop form leaves a gap above the host list", async () => {
      const page = await open("#/settings/hosts", HOSTS);
      await page.waitForSelector("#halt-form:not([hidden])", wait);
      await page.waitForSelector('.host-card[data-id="lab-linux"]', wait);
      for (const { width, height } of [
        { width: 1280, height: 900 },
        { width: 390, height: 844 },
      ]) {
        await page.setViewport({ width, height });
        assert.equal(
          await page.evaluate(() =>
            Math.round(
              document.querySelector("#hosts-list .host-card").getBoundingClientRect().top -
                document.getElementById("halt-stop").getBoundingClientRect().bottom,
            ),
          ),
          16,
          `gap at ${width}`,
        );
      }
      await page.close();
    });

    await t.test(
      "hosts H10 a bundle over a day behind origin shows in the alert color",
      async () => {
        const behind = {
          "studio-mac": "2025-12-30T14:00:00Z",
          "lab-linux": "2026-01-01T06:00:00Z",
        };
        const lagging = HOSTS.map((h) =>
          behind[h.id] ? { ...h, status: { ...h.status, bundle_behind_since: behind[h.id] } } : h,
        );
        const page = await open("#/settings/hosts", lagging);
        await page.emulateMediaFeatures([{ name: "prefers-color-scheme", value: "light" }]);
        await page.click("#hosts-load");
        await page.waitForFunction(
          () => document.querySelectorAll(".host-card").length === 5,
          wait,
        );
        const card = '.host-card[data-id="studio-mac"]';
        const lab = '.host-card[data-id="lab-linux"]';
        if (captureDir) {
          await mkdir(captureDir, { recursive: true });
          await shoot(page, card, join(captureDir, "host-card-bundle-lag-1280.png"));
          await page.setViewport({ width: 390, height: 844 });
          await shoot(page, card, join(captureDir, "host-card-bundle-lag-390.png"));
          await page.setViewport({ width: 1280, height: 900 });
        }
        assert.deepEqual(
          await page.evaluate(
            (studio, linux) => {
              const line = document.querySelector(`${studio} .host-bundle`);
              return {
                spoken: [...line.childNodes]
                  .filter((n) => !(n.nodeType === 1 && n.getAttribute("aria-hidden") === "true"))
                  .map((n) => n.textContent)
                  .join(""),
                color: getComputedStyle(line).color,
                labBundle: document.querySelector(`${linux} .host-bundle`) !== null,
              };
            },
            card,
            lab,
          ),
          {
            spoken:
              "Warning: Bundle 1a2b3c4 is over a day behind origin. It lacks merges since " +
              "2025-12-30 14:00 UTC. Reinstall it as docs/upgrade.md step 4 says.",
            color: "rgb(209, 52, 47)",
            labBundle: false,
          },
        );
        await page.close();
      },
    );

    await t.test("hosts H5 pickup checkboxes and the save-time check", async (st) => {
      const current = await fetch(origin + "/api/pipeline/projects/sample");
      const put = await fetch(origin + "/api/pipeline/projects/sample", {
        method: "PUT",
        headers: {
          ...(current.ok ? { "If-Match": current.headers.get("ETag") } : { "If-None-Match": "*" }),
          "Content-Type": "application/json",
        },
        body: JSON.stringify({
          schema: 1,
          pickup: { enabled: true, hosts: ["studio-mac", "old-laptop", "ghost-host"] },
        }),
      });
      assert.equal(put.status, 200);
      const page = await open("#/settings/pipeline", HOSTS);
      await waitScopeOption(page);
      await page.select("#pipeline-scope", "projects/sample");
      await page.waitForFunction(
        () => document.querySelectorAll("#pipeline-pickup-hosts input").length === 4,
        wait,
      );
      assert.deepEqual(await rows(page, "pipeline-pickup-hosts"), [
        ["lab-linux", false, ""],
        ["studio-mac", true, ""],
        ["old-laptop", true, "Retired"],
        ["ghost-host", true, "Not registered"],
      ]);
      await page.click('#pipeline-pickup-hosts input[value="lab-linux"]');
      assert.equal(
        await pipelineStatus(page),
        "Fix before saving: pickup.hosts: not registered: ghost-host",
      );
      assert.equal(await page.$eval("#pipeline-save", (el) => el.disabled), true);
      assert.equal(
        await page.$eval("#pipeline-pickup-hosts", (el) => el.getAttribute("aria-invalid")),
        "true",
      );
      await page.click('#pipeline-pickup-hosts input[value="ghost-host"]');
      assert.equal(await pipelineStatus(page), "Unsaved changes");
      assert.equal(await page.$$eval("#pipeline-pickup-hosts input", (els) => els.length), 3);
      assert.equal(await page.evaluate(() => document.activeElement.value), "lab-linux");
      await page.click("#pipeline-save");
      await page.waitForFunction(
        () => document.getElementById("pipeline-status").textContent.startsWith("Saved as version"),
        wait,
      );
      const stored = await (await fetch(origin + "/api/pipeline/projects/sample")).json();
      assert.deepEqual(stored.pickup.hosts, ["studio-mac", "old-laptop", "lab-linux"]);

      await page.click("#settings-nav-projects");
      await page.waitForFunction(
        () => document.querySelectorAll("#project-pickup-hosts input").length === 3,
        wait,
      );
      assert.deepEqual(await rows(page, "project-pickup-hosts"), [
        ["lab-linux", true, ""],
        ["studio-mac", true, ""],
        ["old-laptop", true, "Retired"],
      ]);

      await st.test("hosts H6 keyboard and mobile width on pickup", async () => {
        await page.click("#settings-nav-pipeline");
        await page.waitForSelector("#settings-pipeline:not([hidden])", wait);
        await page.select("#pipeline-scope", "projects/sample");
        await page.waitForFunction(
          () => !document.querySelector("#pipeline-pickup-hosts input").disabled,
          wait,
        );
        await page.focus("#pipeline-pickup-mode");
        const reached = [];
        for (let i = 0; i < 3; i++) {
          await page.keyboard.press("Tab");
          reached.push(await page.evaluate(() => document.activeElement.value));
        }
        assert.deepEqual(reached, ["lab-linux", "studio-mac", "old-laptop"]);
        await page.keyboard.press("Space");
        assert.equal(await pipelineStatus(page), "Unsaved changes");
        await page.setViewport({ width: 390, height: 844 });
        await page.waitForFunction(() => document.documentElement.scrollWidth <= 390, wait);
      });
      await page.close();

      const failed = await open("#/settings/pipeline", null);
      await waitScopeOption(failed);
      await failed.select("#pipeline-scope", "projects/sample");
      await failed.waitForFunction(
        () =>
          document
            .getElementById("pipeline-pickup-hosts")
            .textContent.includes("Could not load registered hosts. Stored hosts show by id.") &&
          document.querySelectorAll("#pipeline-pickup-hosts input").length === 3,
        wait,
      );
      assert.deepEqual(await rows(failed, "pipeline-pickup-hosts"), [
        ["studio-mac", true, ""],
        ["old-laptop", true, ""],
        ["lab-linux", true, ""],
      ]);
      await failed.click('#pipeline-pickup-hosts input[value="old-laptop"]');
      assert.equal(await pipelineStatus(failed), "Unsaved changes");
      assert.equal(await failed.$eval("#pipeline-save", (el) => el.disabled), false);
      await failed.close();
    });

    assert.deepEqual(errors, []);
    await context.close();
  });
});

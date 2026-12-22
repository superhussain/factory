// The inbox event's sessions list, and which rows the desktop card can open.
import assert from "node:assert/strict";
import test from "node:test";
import { createInbox } from "../../paseo-plugin/shared/arrivals.ts";
import { factoryInbox, INBOX_MAX_BUFFER } from "../../paseo-plugin/shared/inbox.ts";
import { openableSessions, sessionDetail } from "../../paseo-plugin/shared/sessions.ts";

const ROW = (id, server, agent) => ({ id, project: "sample", title: "", server, agent });
const HOSTS = [
  { serverId: "host-1", label: "Host One", status: "online" },
  { serverId: "host-2", label: "Host Two", status: "offline" },
  { serverId: "host-3", label: "Host Three", status: "connecting" },
  { serverId: "host-4", label: "Host Four", status: "error" },
  { serverId: "host-5", label: "Host Five", status: "idle" },
];

test("sessions default to none and reject a bad agent id", () => {
  assert.deepEqual(factoryInbox.event.parse({ count: 0 }).sessions, []);
  const bad = { count: 0, sessions: [ROW("412-sample-job", "host-1", "bad id")] };
  assert.equal(factoryInbox.event.safeParse(bad).success, false);
});

test("openableSessions drops unknown hosts and adds the host label", () => {
  const rows = openableSessions(
    [ROW("412-sample-job", "host-1", "agt-412"), ROW("414-sample-away", "host-9", "agt-414")],
    HOSTS,
  );
  assert.deepEqual(
    rows.map((r) => [r.id, r.host]),
    [["412-sample-job", "Host One"]],
  );
  assert.equal(sessionDetail(rows[0]), "412-sample-job on Host One");
});

test("openableSessions marks rows on an offline host", () => {
  const rows = openableSessions(
    [ROW("412-sample-job", "host-1", "agt-412"), ROW("415-sample-offline", "host-2", "agt-415")],
    HOSTS,
  );
  assert.deepEqual(
    rows.map((r) => r.online),
    [true, false],
  );
  assert.equal(sessionDetail(rows[1]), "415-sample-offline on Host Two (offline)");
});

test("openableSessions labels each host state", () => {
  const rows = openableSessions(
    ["host-1", "host-2", "host-3", "host-4", "host-5"].map((h) => ROW("1-" + h, h, "agt-1")),
    HOSTS,
  );
  assert.deepEqual(
    rows.map((r) => [r.state, r.online]),
    [
      ["online", true],
      ["offline", false],
      ["connecting", false],
      ["error", false],
      ["offline", false],
    ],
  );
  assert.deepEqual(
    rows.map((r) => sessionDetail(r)),
    [
      "1-host-1 on Host One",
      "1-host-2 on Host Two (offline)",
      "1-host-3 on Host Three (connecting)",
      "1-host-4 on Host Four (unreachable)",
      "1-host-5 on Host Five (offline)",
    ],
  );
});

test("the inbox store keeps the latest sessions", () => {
  const inbox = createInbox(() => {});
  assert.deepEqual(inbox.sessions(), []);
  const sessions = [ROW("412-sample-job", "host-1", "agt-412")];
  inbox.apply({ count: 0, jobs: [], sessions });
  assert.deepEqual(inbox.sessions(), sessions);
});

test("the inbox buffer holds three full lists of non-ASCII rows", () => {
  const text = (n) => "é".repeat(n);
  const jobs = Array.from({ length: 500 }, () => ({
    id: "a".repeat(128),
    project: text(128),
    title: text(200),
  }));
  const sessions = Array.from({ length: 500 }, () => ({
    id: "a".repeat(128),
    project: text(128),
    title: text(200),
    server: "a".repeat(64),
    agent: "a".repeat(64),
  }));
  const backlog = Array.from({ length: 500 }, () => ({
    key: "a".repeat(12),
    feature: text(200),
    link: "a".repeat(200),
  }));
  const escaped = JSON.stringify({ jobs, sessions, backlog }).replace(
    /[\u007f-\uffff]/g,
    (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0"),
  );
  assert.ok(escaped.length < INBOX_MAX_BUFFER / 2, String(escaped.length));
});

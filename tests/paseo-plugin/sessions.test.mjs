// The inbox event's sessions list, and which rows the desktop card can open.
import assert from "node:assert/strict";
import test from "node:test";
import { createInbox } from "../../paseo-plugin/shared/arrivals.ts";
import { factoryInbox } from "../../paseo-plugin/shared/inbox.ts";
import { openableSessions, sessionDetail } from "../../paseo-plugin/shared/sessions.ts";

const ROW = (id, server, agent) => ({ id, project: "sample", title: "", server, agent });
const HOSTS = [
  { serverId: "host-1", label: "Host One", status: "online" },
  { serverId: "host-2", label: "Host Two", status: "offline" },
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

test("the inbox store keeps the latest sessions", () => {
  const inbox = createInbox(() => {});
  assert.deepEqual(inbox.sessions(), []);
  const sessions = [ROW("412-sample-job", "host-1", "agt-412")];
  inbox.apply({ count: 0, jobs: [], sessions });
  assert.deepEqual(inbox.sessions(), sessions);
});

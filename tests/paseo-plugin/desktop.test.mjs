// The desktop card's workspace order and body text.
import assert from "node:assert/strict";
import test from "node:test";
import { desktopBody, recentFirst } from "../../paseo-plugin/shared/desktop.ts";

test("the most recent workspace comes first", () => {
  const ws1 = {
    id: "ws-1",
    lastPromptAt: "2026-12-21T09:00:00Z",
    createdAt: "2026-12-01T00:00:00Z",
  };
  const ws2 = { id: "ws-2", lastPromptAt: null, createdAt: "2026-12-20T00:00:00Z" };
  const ws3 = { id: "ws-3", lastPromptAt: null, createdAt: null };
  const order = [ws3, ws2, ws1].sort(recentFirst).map((w) => w.id);
  assert.deepEqual(order, ["ws-1", "ws-2", "ws-3"]);
  assert.equal(recentFirst(ws1, ws1), 0);
});

test("the body names the dashboard host", () => {
  assert.match(
    desktopBody("factory.example.test"),
    /^Paseo desktop opens factory\.example\.test in a browser tab/,
  );
});

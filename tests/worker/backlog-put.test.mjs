// PUT /api/backlog: a body with a control character is refused and nothing is stored.
import assert from "node:assert/strict";
import test from "node:test";
import { loadProduction, memoryBucket } from "../support/worker.mjs";

const { serveFactory } = await loadProduction();
const device = { verified: true, kind: "service", client_id: "client-aaaa" };

async function put(bucket, body) {
  const response = await serveFactory(
    new Request("http://local/api/backlog", {
      method: "PUT",
      headers: { "Content-Type": "text/markdown", "If-None-Match": "*" },
      body,
    }),
    { BUCKET: bucket },
    device,
  );
  return { status: response.status, text: await response.text() };
}

test("an escape byte is refused and nothing is stored", async () => {
  const bucket = memoryBucket();
  const result = await put(bucket, "# Backlog\n- [ ] factory: Fix it\x1b[31m red\n");
  assert.deepEqual(result, { status: 400, text: "backlog contains control characters" });
  assert.ok(!bucket.objects.has("backlog.md"));
});

test("a C1 control is refused", async () => {
  const bucket = memoryBucket();
  const result = await put(bucket, "# Backlog\n- [ ] factory: a\n  Context:\u0085next\n");
  assert.deepEqual(result, { status: 400, text: "backlog contains control characters" });
  assert.ok(!bucket.objects.has("backlog.md"));
});

test("tab, LF and CR are accepted", async () => {
  const bucket = memoryBucket();
  const body = "# Backlog\r\n- [ ] factory: a\tb\n";
  const result = await put(bucket, body);
  assert.equal(result.status, 200);
  assert.equal(bucket.objects.get("backlog.md").bytes.toString(), body);
});

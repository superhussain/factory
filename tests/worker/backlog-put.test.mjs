// PUT /api/backlog: a body with a control or bidi override character is refused, the reply names
// the line of the first one, and nothing is stored.
import assert from "node:assert/strict";
import test from "node:test";
import { loadProduction, memoryBucket } from "../support/worker.mjs";

const { serveFactory } = await loadProduction();
const device = { verified: true, kind: "service", client_id: "client-aaaa" };

async function put(bucket, body, cond = { "If-None-Match": "*" }) {
  const response = await serveFactory(
    new Request("http://local/api/backlog", {
      method: "PUT",
      headers: { "Content-Type": "text/markdown", ...cond },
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
  assert.deepEqual(result, { status: 400, text: "backlog contains control characters on line 2" });
  assert.ok(!bucket.objects.has("backlog.md"));
});

test("a C1 control is refused", async () => {
  const bucket = memoryBucket();
  const result = await put(bucket, "# Backlog\n- [ ] factory: a\n  Context:\u0085next\n");
  assert.deepEqual(result, { status: 400, text: "backlog contains control characters on line 3" });
  assert.ok(!bucket.objects.has("backlog.md"));
});

test("tab, LF and CR are accepted", async () => {
  const bucket = memoryBucket();
  const body = "# Backlog\r\n- [ ] factory: a\tb\n";
  const result = await put(bucket, body);
  assert.equal(result.status, 200);
  assert.equal(bucket.objects.get("backlog.md").bytes.toString(), body);
});

test("a bidi override is refused and nothing is stored", async () => {
  const bucket = memoryBucket();
  const result = await put(bucket, "# Backlog\n- [ ] factory: Ship \u202egnp.exe\n");
  assert.deepEqual(result, { status: 400, text: "backlog contains control characters on line 2" });
  assert.ok(!bucket.objects.has("backlog.md"));
});

test("every bidi override and isolate is refused", async () => {
  for (const cp of [0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067, 0x2068, 0x2069]) {
    const bucket = memoryBucket();
    const result = await put(bucket, `# Backlog\n- [ ] factory: a ${String.fromCodePoint(cp)} b\n`);
    assert.deepEqual(result, {
      status: 400,
      text: "backlog contains control characters on line 2",
    });
    assert.ok(!bucket.objects.has("backlog.md"));
  }
});

test("right-to-left text and LRM are accepted", async () => {
  const bucket = memoryBucket();
  const body = "# Backlog\n- [ ] factory: \u05e9\u05dc\u05d5\u05dd \u200e ok\n";
  const result = await put(bucket, body);
  assert.equal(result.status, 200);
  assert.equal(bucket.objects.get("backlog.md").bytes.toString(), body);
});

test("the first refused character's line is named", async () => {
  const bucket = memoryBucket();
  const result = await put(
    bucket,
    "# Backlog\r\n- [ ] factory: a\r\n- [ ] factory: b\x07\r\n- [ ] factory: c\u202e\n",
  );
  assert.deepEqual(result, { status: 400, text: "backlog contains control characters on line 3" });
  assert.ok(!bucket.objects.has("backlog.md"));
});

test("a stored control character blocks an If-Match rewrite", async () => {
  const bucket = memoryBucket();
  const text = "# Backlog\n- [ ] factory: Ship it\n- [ ] factory: Fix it\x1b[31m red\n";
  const seeded = await bucket.put("backlog.md", text);
  const result = await put(bucket, text + "- [ ] factory: New\n", { "If-Match": seeded.httpEtag });
  assert.deepEqual(result, { status: 400, text: "backlog contains control characters on line 3" });
  assert.equal(bucket.objects.get("backlog.md").bytes.toString(), text);
});

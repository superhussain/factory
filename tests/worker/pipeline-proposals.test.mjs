// /api/pipeline/proposals: retro's stage-note edits to person-only scopes and file edits to
// unlisted projects. A bound host queues them, a signed-in person approves or denies them, and
// only an approve writes a pipeline or project key.
import assert from "node:assert/strict";
import test, { mock } from "node:test";
import { loadProduction, memoryBucket } from "../support/worker.mjs";

mock.timers.enable({ apis: ["Date"], now: Date.parse("2026-11-17T09:04:00Z") });

const { serveFactory } = await loadProduction();
const person = { verified: true, kind: "user", email: "person@example.test" };
const host = { verified: true, kind: "service", client_id: "client-host-a" };
const unbound = { verified: true, kind: "service", client_id: "client-other" };
const RUN = "20261117T090000Z-a1b2c3";
const ID = `${RUN}-0`;
const NOTE = "Read a file before your first Edit or Write to it.";
const SUMMARY = "Build note: read a file before the first edit";
const FINDING = "Agents Edit or Write without a prior Read";
const RUNNING = { paused: false, projects: ["factory"], self: [] };
const PROPOSAL = {
  schema: "factory.retro-proposal/1",
  run: RUN,
  index: 0,
  scope: "global",
  stage: "build",
  note: NOTE,
  summary: SUMMARY,
  finding: FINDING,
};
const FILE_PROPOSAL = {
  schema: "factory.retro-file-proposal/1",
  run: "20261203T090000Z-d4e5f6",
  index: 0,
  file: "sample/notes.md",
  find: "- Run pnpm test.",
  replace: "- Run pnpm test:protocol for Worker changes.",
  summary: "Notes: name the Worker test command",
  finding: "Agents run the wrong test for Worker changes",
};
const FILE_ID = "20261203T090000Z-d4e5f6-0";
const NOTES = "project-documents/sample/notes.md";
const SAMPLE_NOTES =
  "# Sample notes\n\n- Use synthetic data in every test.\n- Keep fixtures under tests/fixtures.\n- Run pnpm test.\n- Keep the dev server on port 8221.\n- Name each capture by its view.\n\n## Release\n";
const json = { "Content-Type": "application/json" };

async function setup({ autonomy = RUNNING } = {}) {
  const bucket = memoryBucket();
  const send = async (method, path, { body, principal = person, headers = {} } = {}) => {
    const init = { method, headers };
    if (body !== undefined) init.body = body;
    const response = await serveFactory(
      new Request("http://local" + path, init),
      { BUCKET: bucket },
      principal,
    );
    return { status: response.status, text: await response.text(), headers: response.headers };
  };
  for (const slug of ["factory", "sample"])
    bucket.objects.set(`projects/${slug}.md`, {
      key: `projects/${slug}.md`,
      bytes: Buffer.from("---\n---\n"),
      httpEtag: '"p"',
    });
  const pair = async (id, principal) => {
    const created = await send("POST", "/api/hosts", {
      body: JSON.stringify({ id, label: id }),
      headers: json,
    });
    const { code } = JSON.parse(created.text);
    const paired = await send("POST", `/api/hosts/${id}/pair`, {
      body: JSON.stringify({ code }),
      headers: json,
      principal,
    });
    assert.equal(paired.status, 200);
  };
  await pair("host-a", host);
  const notes = await send("PUT", "/api/project-documents/sample/notes.md", {
    body: "- Run pnpm test.\n",
    headers: { "Content-Type": "text/markdown; charset=utf-8", "If-None-Match": "*" },
  });
  assert.equal(notes.status, 200);
  await bucket.put(
    "board.json",
    JSON.stringify({ updated: "2026-11-17T09:00:00Z", jobs: [], ...(autonomy && { autonomy }) }),
  );
  const propose = (fields = {}, principal = host) =>
    send("POST", "/api/pipeline/proposals", {
      body: JSON.stringify({ ...PROPOSAL, ...fields }),
      headers: json,
      principal,
    });
  const decide = (decision, { id = ID, principal = person } = {}) =>
    send("POST", `/api/pipeline/proposals/${id}`, {
      body: JSON.stringify({ decision }),
      headers: json,
      principal,
    });
  const list = async () => JSON.parse((await send("GET", "/api/pipeline/proposals")).text);
  const pipelineKeys = () => [...bucket.objects.keys()].filter((k) => k.startsWith("pipeline"));
  const savePipeline = (scope, doc, headers = { "If-None-Match": "*" }) =>
    send("PUT", `/api/pipeline/${scope}`, {
      body: JSON.stringify(doc),
      headers: { ...json, ...headers },
    });
  const proposeFile = (fields = {}, principal = host) =>
    send("POST", "/api/pipeline/proposals", {
      body: JSON.stringify({ ...FILE_PROPOSAL, ...fields }),
      headers: json,
      principal,
    });
  return { bucket, send, pair, propose, proposeFile, decide, list, pipelineKeys, savePipeline };
}

test("a bound host's proposal is stored as the running example and writes no pipeline key", async () => {
  const s = await setup();
  const r = await s.propose();
  assert.deepEqual([r.status, JSON.parse(r.text)], [200, { id: ID, added: true }]);
  const stored = JSON.parse(s.bucket.objects.get("pipeline-proposals.json").bytes);
  assert.deepEqual(stored, {
    schema: 1,
    proposals: [
      {
        id: ID,
        scope: "global",
        stage: "build",
        note: NOTE,
        base_note: "",
        summary: SUMMARY,
        finding: FINDING,
        run: RUN,
        host: "host-a",
        proposed_at: "2026-11-17T09:04:00Z",
      },
    ],
  });
  assert.deepEqual(s.pipelineKeys(), ["pipeline-proposals.json"]);
  assert.deepEqual(await s.list(), { proposals: [{ ...stored.proposals[0], current: "" }] });
});

test("a project scope stores its stored note as base_note, and finding may be null", async () => {
  const s = await setup();
  await s.savePipeline("projects/sample", { schema: 1, stage_notes: { build: "Run the tests." } });
  const r = await s.propose({ scope: "projects/sample", finding: null });
  assert.equal(r.status, 200);
  const [p] = (await s.list()).proposals;
  assert.deepEqual(
    [p.scope, p.base_note, p.finding, p.current],
    ["projects/sample", "Run the tests.", null, "Run the tests."],
  );
});

test("the same id, or the same scope, stage and note, answers added false and stores nothing", async () => {
  const s = await setup();
  await s.propose();
  const puts = s.bucket.calls.filter(([op]) => op === "put").length;
  const again = await s.propose({ summary: "Another summary" });
  assert.deepEqual(JSON.parse(again.text), { id: ID, added: false });
  const same = await s.propose({ run: "20261118T090000Z-d4e5f6", index: 1 });
  assert.deepEqual(JSON.parse(same.text), { id: ID, added: false });
  assert.equal(s.bucket.calls.filter(([op]) => op === "put").length, puts);
  assert.equal((await s.list()).proposals.length, 1);
});

test("at most 20 open proposals per host; a duplicate still answers added false at the cap", async () => {
  const s = await setup();
  for (let n = 0; n < 20; n++) {
    const r = await s.propose({ run: `run-${n}`, note: `${NOTE} Case ${n}.` });
    assert.equal(r.status, 200);
  }
  const over = await s.propose({ run: "run-20", note: `${NOTE} Case 20.` });
  assert.deepEqual(
    [over.status, over.text],
    [429, "retro proposal cap: 20 open from host host-a; a person decides some first"],
  );
  const file = await s.proposeFile();
  assert.deepEqual([file.status, file.text], [over.status, over.text]);
  const dup = await s.propose({ run: "run-3", note: `${NOTE} Case 3.` });
  assert.deepEqual(JSON.parse(dup.text), { id: "run-3-0", added: false });
  const hostB = { verified: true, kind: "service", client_id: "client-host-b" };
  await s.pair("host-b", hostB);
  const other = await s.propose({ run: "run-b", note: `${NOTE} Host b.` }, hostB);
  assert.deepEqual([other.status, JSON.parse(other.text)], [200, { id: "run-b-0", added: true }]);
  assert.equal((await s.list()).proposals.length, 21);
});

test("each POST refusal answers its exact status and text and stores nothing", async () => {
  const keys = { ...PROPOSAL };
  delete keys.finding;
  const cases = [
    ["person", {}, person, 403, "retro edits come only from a bound host"],
    ["unbound token", {}, unbound, 403, "retro edits come only from a bound host"],
    [
      "missing key",
      { body: keys },
      host,
      400,
      "body: needs keys schema, run, index, scope, stage, note, summary, finding",
    ],
    [
      "extra key",
      { extra: 1 },
      host,
      400,
      "body: needs keys schema, run, index, scope, stage, note, summary, finding",
    ],
    [
      "schema",
      { schema: "factory.retro-edit/1" },
      host,
      400,
      "schema: must be factory.retro-proposal/1",
    ],
    ["run", { run: "a b" }, host, 400, "run: must be 1 to 64 of A-Z a-z 0-9 _ -"],
    ["index", { index: 2 }, host, 400, "index: must be 0 or 1"],
    ["scope", { scope: "pipeline/global" }, host, 400, "scope: must be global or projects/<slug>"],
    ["missing project", { scope: "projects/gone" }, host, 404, "not found"],
    ["stage", { stage: "babysit" }, host, 400, null],
    [
      "too long",
      { note: "x".repeat(601) },
      host,
      413,
      "retro edit changes more than 600 characters",
    ],
    ["note text", { note: "See https://example.test/x" }, host, 400, "note: links are not allowed"],
    ["summary", { summary: "" }, host, 400, "summary: must be one line of 1 to 120 characters"],
    [
      "finding empty",
      { finding: "" },
      host,
      400,
      "finding: must be null or one line of 1 to 80 characters",
    ],
    [
      "finding long",
      { finding: "x".repeat(81) },
      host,
      400,
      "finding: must be null or one line of 1 to 80 characters",
    ],
    [
      "finding two lines",
      { finding: "a\nb" },
      host,
      400,
      "finding: must be null or one line of 1 to 80 characters",
    ],
    [
      "finding number",
      { finding: 1 },
      host,
      400,
      "finding: must be null or one line of 1 to 80 characters",
    ],
  ];
  for (const [name, fields, principal, status, text] of cases) {
    const s = await setup();
    const r = fields.body
      ? await s.send("POST", "/api/pipeline/proposals", {
          body: JSON.stringify(fields.body),
          headers: json,
          principal,
        })
      : await s.propose(fields, principal);
    assert.equal(r.status, status, name);
    if (text) assert.equal(r.text, text, name);
    else assert.match(r.text, /^stage: must be one of /, name);
    assert.deepEqual(s.pipelineKeys(), [], name);
  }
});

test("exactly 600 changed characters passes", async () => {
  const s = await setup();
  assert.equal((await s.propose({ note: "x".repeat(600) })).status, 200);
});

test("paused or missing autonomy refuses with 409", async () => {
  for (const autonomy of [{ ...RUNNING, paused: true }, null]) {
    const s = await setup({ autonomy });
    const r = await s.propose();
    assert.deepEqual([r.status, r.text], [409, "autonomy is paused; no retro proposal"]);
    assert.deepEqual(s.pipelineKeys(), []);
  }
});

test("a stored scope that no longer validates refuses the proposal with 409", async () => {
  const s = await setup();
  s.bucket.objects.set("pipeline/global.json", {
    key: "pipeline/global.json",
    bytes: Buffer.from("{not json"),
    httpEtag: '"g"',
  });
  const r = await s.propose();
  assert.equal(r.status, 409);
  assert.match(r.text, /^stored pipeline configuration no longer validates/);
});

test("approve saves the next version as the person with summary and run, then drops it", async () => {
  const s = await setup();
  await s.savePipeline("global", { schema: 1, merge: "human" });
  await s.propose();
  const r = await s.decide("approve");
  assert.deepEqual(
    [r.status, JSON.parse(r.text)],
    [200, { scope: "global", version: 2, saved: true }],
  );
  const stored = JSON.parse(s.bucket.objects.get("pipeline/global.json").bytes);
  assert.deepEqual(stored, { schema: 1, merge: "human", stage_notes: { build: NOTE } });
  const [latest] = JSON.parse((await s.send("GET", "/api/pipeline/history/global")).text);
  assert.deepEqual(
    [latest.version, latest.saved_by, latest.summary, latest.run, "host" in latest],
    [2, "person@example.test", SUMMARY, RUN, false],
  );
  assert.deepEqual(await s.list(), { proposals: [] });
  const retry = await s.decide("approve");
  assert.deepEqual([retry.status, retry.text], [404, `no open proposal ${ID}`]);
});

test("an approve after a deny in another tab saves nothing", async () => {
  const s = await setup();
  await s.savePipeline("global", { schema: 1, merge: "human" });
  await s.propose();
  const get = s.bucket.get.bind(s.bucket);
  let denied = false;
  s.bucket.get = async (key, ...rest) => {
    if (key === "pipeline/global.json" && !denied) {
      denied = true;
      await s.bucket.put("pipeline-proposals.json", JSON.stringify({ schema: 1, proposals: [] }));
    }
    return get(key, ...rest);
  };
  const r = await s.decide("approve");
  assert.deepEqual([r.status, r.text], [404, `no open proposal ${ID}`]);
  const history = JSON.parse((await s.send("GET", "/api/pipeline/history/global")).text);
  assert.deepEqual(
    history.map((entry) => entry.version),
    [1],
  );
});

test("an approve whose save loses a race puts the proposal back", async () => {
  const s = await setup();
  await s.savePipeline("global", { schema: 1, merge: "human" });
  await s.propose();
  const get = s.bucket.get.bind(s.bucket);
  s.bucket.get = async (key, ...rest) => {
    const read = await get(key, ...rest);
    if (key === "pipeline/global.json") {
      const stored = s.bucket.objects.get(key);
      s.bucket.objects.set(key, { ...stored, httpEtag: '"moved"' });
    }
    return read;
  };
  const r = await s.decide("approve");
  assert.notEqual(r.status, 200);
  assert.deepEqual(
    (await s.list()).proposals.map((p) => p.id),
    [ID],
  );
});

test("an approve whose save throws puts the proposal back", async () => {
  const s = await setup();
  await s.savePipeline("global", { schema: 1, merge: "human" });
  await s.propose();
  const put = s.bucket.put.bind(s.bucket);
  s.bucket.put = async (key, ...rest) => {
    if (key === "pipeline/global.json") throw new Error("R2 down");
    return put(key, ...rest);
  };
  await assert.rejects(s.decide("approve"));
  assert.deepEqual(
    (await s.list()).proposals.map((p) => p.id),
    [ID],
  );
});

test("a retry after a save answers saved false and drops the proposal", async () => {
  const s = await setup();
  await s.propose();
  const saved = await s.savePipeline("global", { schema: 1, stage_notes: { build: NOTE } });
  assert.equal(saved.status, 200);
  const r = await s.decide("approve");
  assert.deepEqual(
    [r.status, JSON.parse(r.text)],
    [200, { scope: "global", version: 1, saved: false }],
  );
  assert.deepEqual(await s.list(), { proposals: [] });
});

test("a saved false answer counts a document with no version metadata as version 1", async () => {
  const s = await setup();
  await s.propose();
  s.bucket.objects.set("pipeline/global.json", {
    key: "pipeline/global.json",
    bytes: Buffer.from(JSON.stringify({ schema: 1, stage_notes: { build: NOTE } })),
    httpEtag: '"g"',
  });
  const r = await s.decide("approve");
  assert.deepEqual(JSON.parse(r.text), { scope: "global", version: 1, saved: false });
});

test("approve refuses 409 when the stored note moved, and keeps the proposal", async () => {
  const s = await setup();
  await s.propose();
  await s.savePipeline("global", { schema: 1, stage_notes: { build: "Run the tests." } });
  const r = await s.decide("approve");
  assert.deepEqual(
    [r.status, r.text],
    [
      409,
      "the build note changed after retro proposed this; deny it and let the next retro propose again",
    ],
  );
  assert.equal((await s.list()).proposals[0].current, "Run the tests.");
  const deny = await s.decide("deny");
  assert.deepEqual([deny.status, JSON.parse(deny.text)], [200, { id: ID, denied: true }]);
});

test("deny drops the proposal and leaves every pipeline key unchanged", async () => {
  const s = await setup();
  await s.savePipeline("global", { schema: 1, merge: "human" });
  await s.propose();
  const before = new Map(
    s
      .pipelineKeys()
      .filter((k) => k !== "pipeline-proposals.json")
      .map((k) => [k, s.bucket.objects.get(k).httpEtag]),
  );
  const r = await s.decide("deny");
  assert.deepEqual([r.status, JSON.parse(r.text)], [200, { id: ID, denied: true }]);
  const after = new Map(
    s
      .pipelineKeys()
      .filter((k) => k !== "pipeline-proposals.json")
      .map((k) => [k, s.bucket.objects.get(k).httpEtag]),
  );
  assert.deepEqual(after, before);
  assert.deepEqual(await s.list(), { proposals: [] });
  const again = await s.decide("deny");
  assert.deepEqual([again.status, again.text], [404, `no open proposal ${ID}`]);
});

test("approve on a project scope whose project file is gone answers 404", async () => {
  const s = await setup();
  await s.propose({ scope: "projects/sample" });
  s.bucket.objects.delete("projects/sample.md");
  assert.equal((await s.decide("approve")).status, 404);
});

test("approve on a stored scope that no longer validates answers 409", async () => {
  const s = await setup();
  await s.propose();
  s.bucket.objects.set("pipeline/global.json", {
    key: "pipeline/global.json",
    bytes: Buffer.from("{not json"),
    httpEtag: '"g"',
  });
  const r = await s.decide("approve");
  assert.equal(r.status, 409);
  assert.match(r.text, /^stored pipeline configuration no longer validates/);
});

test("decide takes only an exact approve or deny body", async () => {
  const s = await setup();
  await s.propose();
  const text = 'body must be {"decision": "approve"} or {"decision": "deny"}';
  for (const body of [{}, { decision: "maybe" }, { decision: "deny", why: "x" }, ["deny"]]) {
    const r = await s.send("POST", `/api/pipeline/proposals/${ID}`, {
      body: JSON.stringify(body),
      headers: json,
    });
    assert.deepEqual([r.status, r.text], [400, text]);
  }
  assert.equal((await s.list()).proposals.length, 1);
});

test("service tokens cannot read or decide proposals", async () => {
  const s = await setup();
  await s.propose();
  const text = "pipeline proposals are read and decided only by a signed-in person";
  for (const principal of [host, unbound]) {
    const get = await s.send("GET", "/api/pipeline/proposals", { principal });
    assert.deepEqual([get.status, get.text], [403, text]);
    for (const decision of ["approve", "deny"]) {
      const r = await s.decide(decision, { principal });
      assert.deepEqual([r.status, r.text], [403, text]);
    }
  }
  assert.equal((await s.list()).proposals.length, 1);
  assert.deepEqual(s.pipelineKeys(), ["pipeline-proposals.json"]);
});

test("the list is oldest first and other methods answer 404", async () => {
  const s = await setup();
  await s.propose({ run: "run-b" });
  mock.timers.setTime(Date.parse("2026-11-17T08:00:00Z"));
  await s.propose({ run: "run-a", note: `${NOTE} Again.` });
  mock.timers.setTime(Date.parse("2026-11-17T09:04:00Z"));
  assert.deepEqual(
    (await s.list()).proposals.map((p) => p.id),
    ["run-a-0", "run-b-0"],
  );
  assert.equal((await s.send("PUT", "/api/pipeline/proposals")).status, 404);
  assert.equal((await s.send("GET", "/api/pipeline/proposals/run-a-0")).status, 404);
});

test("the retro route still refuses global as person-only", async () => {
  const s = await setup();
  const r = await s.send("PUT", "/api/pipeline/retro/global", {
    body: JSON.stringify({
      schema: "factory.retro-edit/1",
      run: RUN,
      base_version: 0,
      stage: "build",
      note: NOTE,
      summary: SUMMARY,
    }),
    headers: json,
    principal: host,
  });
  assert.deepEqual(
    [r.status, r.text],
    [403, "retro edits only allowlisted project scopes; global is person-only"],
  );
});

test("an approve whose save lands and then throws leaves the proposal dropped", async () => {
  const s = await setup();
  await s.savePipeline("global", { schema: 1, merge: "human" });
  await s.propose();
  const put = s.bucket.put.bind(s.bucket);
  s.bucket.put = async (key, ...rest) => {
    const saved = await put(key, ...rest);
    if (key === "pipeline/global.json") throw new Error("R2 answer lost");
    return saved;
  };
  await assert.rejects(s.decide("approve"));
  assert.deepEqual(await s.list(), { proposals: [] });
});

test("an approve whose save throws after another writer lands puts the proposal back", async () => {
  const s = await setup();
  await s.savePipeline("global", { schema: 1, merge: "human" });
  await s.propose();
  const put = s.bucket.put.bind(s.bucket);
  s.bucket.put = async (key, ...rest) => {
    if (key !== "pipeline/global.json") return put(key, ...rest);
    await put("pipeline/global.json", JSON.stringify({ schema: 1, merge: "auto" }), {
      customMetadata: { version: "9" },
    });
    throw new Error("R2 down");
  };
  await assert.rejects(s.decide("approve"));
  assert.deepEqual(
    (await s.list()).proposals.map((p) => p.id),
    [ID],
  );
  assert.equal(s.bucket.objects.get("pipeline/global.json").customMetadata.version, "9");
});

test("a bound host's file proposal is stored as the running example and writes no project key", async () => {
  const s = await setup();
  const r = await s.proposeFile();
  assert.deepEqual([r.status, JSON.parse(r.text)], [200, { id: FILE_ID, added: true }]);
  const record = {
    id: FILE_ID,
    kind: "file",
    file: "sample/notes.md",
    find: "- Run pnpm test.",
    replace: "- Run pnpm test:protocol for Worker changes.",
    summary: "Notes: name the Worker test command",
    finding: "Agents run the wrong test for Worker changes",
    run: "20261203T090000Z-d4e5f6",
    host: "host-a",
    proposed_at: "2026-11-17T09:04:00Z",
  };
  const stored = JSON.parse(s.bucket.objects.get("pipeline-proposals.json").bytes);
  assert.deepEqual(stored, { schema: 1, proposals: [record] });
  assert.equal(s.bucket.objects.get(NOTES).customMetadata.version, "1");
  assert.deepEqual(await s.list(), {
    proposals: [{ ...record, context: { before: "", after: "\n" } }],
  });
});

test("the list carries the lines around a file proposal's find", async () => {
  const s = await setup();
  await s.bucket.put(NOTES, SAMPLE_NOTES);
  await s.proposeFile();
  assert.deepEqual((await s.list()).proposals[0].context, {
    before: "\n- Use synthetic data in every test.\n- Keep fixtures under tests/fixtures.\n",
    after: "\n- Keep the dev server on port 8221.\n- Name each capture by its view.\n",
  });
  await s.bucket.put(NOTES, "- Run pnpm test.\n- Run pnpm test.\n");
  assert.equal((await s.list()).proposals[0].context, null);
});

test("file proposal context keeps leading empty lines and stops 3 lines after a find ending in a newline", async () => {
  const s = await setup();
  await s.proposeFile();
  await s.bucket.put(NOTES, "\n\n- Run pnpm test.\nZ\n");
  assert.deepEqual((await s.list()).proposals[0].context, { before: "\n\n", after: "\nZ\n" });
  const t = await setup();
  await t.proposeFile({ find: "- Run pnpm test.\n" });
  await t.bucket.put(NOTES, SAMPLE_NOTES);
  assert.deepEqual((await t.list()).proposals[0].context, {
    before: "\n- Use synthetic data in every test.\n- Keep fixtures under tests/fixtures.\n",
    after: "- Keep the dev server on port 8221.\n- Name each capture by its view.\n",
  });
});

test("the same file, find and replace answers added false and stores nothing", async () => {
  const s = await setup();
  await s.proposeFile();
  const puts = s.bucket.calls.filter(([op]) => op === "put").length;
  const again = await s.proposeFile({ run: "20261204T090000Z-a1a1a1", summary: "Another one" });
  assert.deepEqual(JSON.parse(again.text), { id: FILE_ID, added: false });
  assert.equal(s.bucket.calls.filter(([op]) => op === "put").length, puts);
  assert.equal((await s.list()).proposals.length, 1);
});

test("each file proposal refusal answers its exact status and text and stores nothing", async () => {
  const keys = { ...FILE_PROPOSAL };
  delete keys.finding;
  const needs = "body: needs keys schema, run, index, file, find, replace, summary, finding";
  const fileText =
    "file: must be <slug>/ and one of project.md, notes.md, decisions.md, runbook.md";
  const findingText = "finding: must be null or one line of 1 to 80 characters";
  const cases = [
    ["person", {}, person, 403, "retro edits come only from a bound host"],
    ["unbound token", {}, unbound, 403, "retro edits come only from a bound host"],
    ["missing key", { body: keys }, host, 400, needs],
    ["extra key", { extra: 1 }, host, 400, needs],
    ["run", { run: "a b" }, host, 400, "run: must be 1 to 64 of A-Z a-z 0-9 _ -"],
    ["index", { index: 2 }, host, 400, "index: must be 0 or 1"],
    ["file shape", { file: "notes.md" }, host, 400, fileText],
    ["file name", { file: "sample/other.md" }, host, 400, fileText],
    ["file number", { file: 1 }, host, 400, fileText],
    ["missing project", { file: "gone/notes.md" }, host, 404, "not found"],
    ["find empty", { find: "" }, host, 400, "find: must be 1 to 600 characters"],
    ["find long", { find: "x".repeat(601) }, host, 400, "find: must be 1 to 600 characters"],
    [
      "replace long",
      { replace: "x".repeat(601) },
      host,
      400,
      "replace: must be at most 600 characters",
    ],
    [
      "no match",
      { find: "- Run pnpm lint." },
      host,
      409,
      "find: must match the stored text exactly once",
    ],
    [
      "too many changes",
      { replace: "x".repeat(600) },
      host,
      413,
      "retro edit changes more than 600 characters",
    ],
    [
      "frontmatter",
      { file: "sample/project.md", find: "---\n---\n", replace: "---\ntitle: x\n---\n" },
      host,
      403,
      "retro edits never change project frontmatter",
    ],
    ["text", { replace: "See https://example.test/x" }, host, 400, null],
    ["summary", { summary: "" }, host, 400, "summary: must be one line of 1 to 120 characters"],
    ["finding empty", { finding: "" }, host, 400, findingText],
    ["finding long", { finding: "x".repeat(81) }, host, 400, findingText],
    ["finding two lines", { finding: "a\nb" }, host, 400, findingText],
  ];
  for (const [name, fields, principal, status, text] of cases) {
    const s = await setup();
    const r = fields.body
      ? await s.send("POST", "/api/pipeline/proposals", {
          body: JSON.stringify(fields.body),
          headers: json,
          principal,
        })
      : await s.proposeFile(fields, principal);
    assert.equal(r.status, status, name);
    if (text) assert.equal(r.text, text, name);
    else assert.match(r.text, /links are not allowed/, name);
    assert.equal(s.bucket.objects.has("pipeline-proposals.json"), false, name);
  }
  for (const autonomy of [{ ...RUNNING, paused: true }, null]) {
    const s = await setup({ autonomy });
    const r = await s.proposeFile();
    assert.deepEqual([r.status, r.text], [409, "autonomy is paused; no retro proposal"]);
  }
});

test("approve saves the file's next version as the person, then drops the proposal", async () => {
  const s = await setup();
  await s.proposeFile();
  const r = await s.decide("approve", { id: FILE_ID });
  assert.deepEqual(
    [r.status, JSON.parse(r.text)],
    [200, { file: "sample/notes.md", version: 2, saved: true }],
  );
  assert.equal(
    s.bucket.objects.get(NOTES).bytes.toString(),
    "- Run pnpm test:protocol for Worker changes.\n",
  );
  const [latest] = JSON.parse((await s.send("GET", "/api/project-history/sample/notes.md")).text);
  assert.deepEqual(
    [latest.version, latest.saved_by, latest.summary, latest.run, "host" in latest],
    [2, "person@example.test", FILE_PROPOSAL.summary, FILE_PROPOSAL.run, false],
  );
  assert.deepEqual(await s.list(), { proposals: [] });
  const retry = await s.decide("approve", { id: FILE_ID });
  assert.deepEqual([retry.status, retry.text], [404, `no open proposal ${FILE_ID}`]);
});

test("a person can approve a file proposal that changes a project's threat model", async () => {
  const s = await setup();
  const text =
    "---\nrepo: example/sample\nbase: main\ntitle: Sample\n---\n\n### Threat model\n\nTrusted: the owner.\n";
  for (const key of ["projects/sample.md", "project-history/sample/project.md/000001.md"])
    await s.bucket.put(key, text);
  const edit = { find: "the owner", replace: "the owner and the team" };
  const added = await s.proposeFile({ file: "sample/project.md", ...edit });
  assert.deepEqual(JSON.parse(added.text), { id: FILE_ID, added: true });
  const r = await s.decide("approve", { id: FILE_ID });
  assert.equal(r.status, 200);
  assert.equal(
    s.bucket.objects.get("projects/sample.md").bytes.toString(),
    text.replace(edit.find, edit.replace),
  );
});

test("approve refuses 409 when find moved, keeps the proposal, and deny leaves the file", async () => {
  const s = await setup();
  await s.proposeFile();
  await s.bucket.put(NOTES, "- Run the tests.\n");
  const etag = s.bucket.objects.get(NOTES).httpEtag;
  const r = await s.decide("approve", { id: FILE_ID });
  assert.deepEqual(
    [r.status, r.text],
    [
      409,
      "sample/notes.md changed after retro proposed this; deny it and let the next retro propose again",
    ],
  );
  assert.equal((await s.list()).proposals.length, 1);
  const deny = await s.decide("deny", { id: FILE_ID });
  assert.deepEqual([deny.status, JSON.parse(deny.text)], [200, { id: FILE_ID, denied: true }]);
  assert.equal(s.bucket.objects.get(NOTES).httpEtag, etag);
  assert.deepEqual(await s.list(), { proposals: [] });
});

test("approve on a file whose project is gone answers 404", async () => {
  const s = await setup();
  await s.proposeFile();
  s.bucket.objects.delete("projects/sample.md");
  assert.equal((await s.decide("approve", { id: FILE_ID })).status, 404);
});

test("a file approve whose save throws before landing puts the proposal back", async () => {
  const s = await setup();
  await s.proposeFile();
  const put = s.bucket.put.bind(s.bucket);
  s.bucket.put = async (key, ...rest) => {
    if (key === NOTES) throw new Error("R2 down");
    return put(key, ...rest);
  };
  await assert.rejects(s.decide("approve", { id: FILE_ID }));
  assert.deepEqual(
    (await s.list()).proposals.map((p) => p.id),
    [FILE_ID],
  );
});

test("a file approve whose save lands and then throws leaves the proposal dropped", async () => {
  const s = await setup();
  await s.proposeFile();
  const put = s.bucket.put.bind(s.bucket);
  s.bucket.put = async (key, ...rest) => {
    const saved = await put(key, ...rest);
    if (key === NOTES) throw new Error("R2 answer lost");
    return saved;
  };
  await assert.rejects(s.decide("approve", { id: FILE_ID }));
  assert.deepEqual(await s.list(), { proposals: [] });
});

test("a file approve whose save throws after another writer lands puts the proposal back", async () => {
  const s = await setup();
  await s.proposeFile();
  const put = s.bucket.put.bind(s.bucket);
  s.bucket.put = async (key, ...rest) => {
    if (key !== NOTES) return put(key, ...rest);
    await put(NOTES, "- Another tab's note.\n", { customMetadata: { version: "9" } });
    throw new Error("R2 down");
  };
  await assert.rejects(s.decide("approve", { id: FILE_ID }));
  assert.deepEqual(
    (await s.list()).proposals.map((p) => p.id),
    [FILE_ID],
  );
  assert.equal(s.bucket.objects.get(NOTES).customMetadata.version, "9");
});

test("the list flags only a file proposal that changes the project's threat model", async () => {
  const text =
    "---\nrepo: example/sample\nbase: main\ntitle: Sample\n---\n\n## Security\n\n### Threat model\n\n- Defends against a stranger on the network.\n- Defends against a lost laptop.\n- Defends against a crafted pull request.\n- Out of scope: a crafted folder name.\n\n## UX\n\nCheck the mobile view.\n";
  const file = "sample/project.md";
  const inside = { file, find: "a crafted folder name", replace: "every folder name" };
  const outside = { file, find: "the mobile view", replace: "the mobile and desktop views" };
  const notes = { file: "sample/notes.md", find: inside.find, replace: inside.replace };
  for (const [fields, flag] of [
    [inside, true],
    [outside, undefined],
    [notes, undefined],
  ]) {
    const s = await setup();
    await s.bucket.put("projects/sample.md", text);
    await s.bucket.put(NOTES, text);
    const added = await s.proposeFile(fields);
    assert.deepEqual(JSON.parse(added.text), { id: FILE_ID, added: true });
    const [p] = (await s.list()).proposals;
    assert.equal(p.threat_model, flag, fields.replace);
    assert.equal(p.context.before.includes("Threat model"), false);
    const stored = JSON.parse(s.bucket.objects.get("pipeline-proposals.json").bytes);
    assert.equal("threat_model" in stored.proposals[0], false);
    if (!flag) continue;
    await s.bucket.put("projects/sample.md", text.replace(inside.find, "a folder name"));
    const [stale] = (await s.list()).proposals;
    assert.deepEqual([stale.context, stale.threat_model], [null, undefined]);
  }
});

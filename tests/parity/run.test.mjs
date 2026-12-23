// Self-tests for the parity runner and its tool stub.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  appendFileSync,
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, join, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  SLOW,
  expand,
  feedOrder,
  httpFixture,
  loadCases,
  mayHaveTimedOut,
  readIds,
  requestLines,
  runCase,
  runSide,
  runTags,
  selectCases,
  settleCalls,
} from "./run.mjs";
import { paseoFixture } from "./paseo-daemon.mjs";
import { launcher } from "./stub.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const RUN = join(HERE, "run.mjs");
const BIN = resolve(process.env.FACTORY_BIN || join(HERE, "../../rust/target/host/factory"));
const noBin = !existsSync(BIN) && `no factory binary at ${BIN}`;
const windows = process.platform === "win32" && "stub launchers and the runner are POSIX only";

function temp(t) {
  const dir = mkdtempSync(join(tmpdir(), "parity-test-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function script(path, body) {
  writeFileSync(path, body);
  chmodSync(path, 0o755);
  return path;
}

// run.mjs's main in its own process: [exit code, stdout, stderr].
function run(args, env = {}) {
  const base = { ...process.env };
  delete base.FACTORY_BIN;
  const r = spawnSync(process.execPath, [RUN, ...args], {
    env: { ...base, ...env },
    encoding: "utf8",
    timeout: 120_000,
  });
  return [r.status, r.stdout, r.stderr];
}

const caseById = (id) => loadCases().find((c) => c.id === id);

test("runTags names explore's run tag", () => {
  assert.equal(runTags("20261124T120000Z-7f7e96"), "{run}");
  for (const other of ["20261124T120000Z-7F7E96", "20261124T120001Z-7f7e96", "run-1"]) {
    assert.equal(runTags(other), other);
  }
});

test("the stub replays, logs and rejects unrecorded calls", { skip: windows }, (t) => {
  const dir = temp(t);
  const [bin, stub] = [join(dir, "bin"), join(dir, "stub")];
  mkdirSync(bin);
  mkdirSync(stub);
  launcher(bin, "gh");
  writeFileSync(
    join(stub, "gh.json"),
    JSON.stringify([{ argv: ["pr", "view"], stdout: "x\n", stderr: "", code: 0 }]),
  );
  const env = { ...process.env, PATH: bin + delimiter + process.env.PATH, FACTORY_STUB_DIR: stub };
  const gh = (...args) => {
    const r = spawnSync("gh", args, { env, encoding: "utf8", timeout: 60_000 });
    return [r.status, r.stdout, r.stderr];
  };
  assert.deepEqual(gh("pr", "view"), [0, "x\n", ""]);
  assert.deepEqual(gh("pr", "view"), [0, "x\n", ""]);
  assert.deepEqual(gh("api", "y"), [127, "", "stub: no recorded response for gh api y\n"]);
  const calls = readFileSync(join(stub, "gh.calls.jsonl"), "utf8").trim().split("\n");
  assert.deepEqual(calls.map(JSON.parse), [
    { argv: ["pr", "view"] },
    { argv: ["pr", "view"] },
    { argv: ["api", "y"] },
  ]);
});

test("the launcher quotes a tool name with shell characters", { skip: windows }, (t) => {
  const dir = temp(t);
  launcher(dir, "it's $x");
  const r = spawnSync(join(dir, "it's $x"), ["y"], {
    env: { ...process.env, FACTORY_STUB_DIR: dir },
    encoding: "utf8",
    timeout: 60_000,
  });
  assert.deepEqual([r.status, r.stderr], [127, "stub: no recorded response for it's $x y\n"]);
});

test("a wrong binary fails", { skip: windows }, (t) => {
  const wrong = script(join(temp(t), "wrong"), "#!/bin/sh\necho wrong\n");
  const [code, out, err] = run(["--bin", wrong, "--case", "main/no-args"]);
  assert.deepEqual([code, err], [1, ""]);
  const lines = out.trimEnd().split("\n");
  assert.equal(lines[0], "FAIL main/no-args: exit code differs");
  assert.deepEqual(lines.slice(1, 3), ["--- golden", "+++ bin"]);
  assert.equal(lines.at(-1), "parity: 0 passed, 1 failed");
});

test("a case killed once runs again alone and passes", { skip: windows || noBin }, (t) => {
  const dir = temp(t);
  const marker = join(dir, "marker");
  const once = script(
    join(dir, "once"),
    `#!/bin/sh\n[ -e '${marker}' ] && exec '${BIN}' "$@"\ntouch '${marker}'\nkill -9 $$\n`,
  );
  const [code, out, err] = run(["--bin", once, "--case", "main/no-args"]);
  assert.deepEqual([code, err], [0, ""]);
  const lines = out.trimEnd().split("\n");
  assert.match(lines[0], /^RETRY main\/no-args: exit code differs after \d+ s$/);
  assert.deepEqual(lines.slice(-2), [
    "PASS main/no-args (retried)",
    "parity: 1 passed, 0 failed, 1 retried",
  ]);
});

test("a case killed twice fails, and at most 20 cases run again", { skip: windows }, (t) => {
  const always = script(join(temp(t), "always"), "#!/bin/sh\nkill -9 $$\n");
  const [code, out] = run(["--bin", always, "--case", "main/no-args"]);
  assert.equal(code, 1);
  assert.ok(out.includes("\nFAIL main/no-args: exit code differs\n"), out);
  assert.equal(out.trimEnd().split("\n").at(-1), "parity: 0 passed, 1 failed, 1 retried");
  const n = selectCases(loadCases(), ["arity/*"], []).length;
  assert.ok(n > 20);
  const many = run(["--bin", always, "--case", "arity/*"])[1];
  assert.equal(many.trimEnd().split("\n").at(-1), `parity: 0 passed, ${n} failed, 20 retried`);
});

test("a case that cannot be killed fails and the others still run", { skip: windows }, (t) => {
  const dir = temp(t);
  const pid = join(dir, "pid");
  const stuck = script(
    join(dir, "stuck"),
    `#!/bin/sh\n[ $# = 0 ] || exit 77\necho $$ > '${pid}'\nexec sleep 100\n`,
  );
  // Every process of the run gets a SIGKILL that fails as the kernel's EPERM does, and a 1 s limit instead of 60 s.
  const preload = join(dir, "preload.mjs");
  writeFileSync(
    preload,
    'import { ChildProcess } from "node:child_process";\n' +
      "ChildProcess.prototype.kill = function () {\n" +
      '  this.emit("error", Object.assign(new Error("kill EPERM"), { code: "EPERM" }));\n' +
      "  return false;\n" +
      "};\n" +
      "const real = globalThis.setTimeout;\n" +
      "globalThis.setTimeout = (f, ms, ...rest) => real(f, ms === 60_000 ? 1_000 : ms, ...rest);\n",
  );
  const [code, out, err] = run(
    ["--bin", stuck, "--case", "main/no-args", "--case", "arity/hold/0", "--jobs", "1"],
    { NODE_OPTIONS: `--import=${preload}` },
  );
  const left = Number(readFileSync(pid, "utf8"));
  t.after(() => process.kill(left, "SIGKILL"));
  assert.deepEqual([code, err], [1, ""]);
  const lines = out.trimEnd().split("\n");
  assert.ok(lines.includes("FAIL main/no-args: kill EPERM"), out);
  assert.ok(lines.includes("FAIL arity/hold/0: exit code differs"), out);
  assert.equal(lines.at(-1), "parity: 0 passed, 2 failed");
  assert.equal(process.kill(left, 0), true, "the run waited for the stuck binary");
});

test("only a slow or killed failure may have timed out", () => {
  const lines = [
    "FAIL main/x: stdout differs",
    "--- golden",
    "+++ bin",
    "@@ line 1 @@",
    "-a",
    "+b",
  ];
  assert.equal(mayHaveTimedOut(lines, 9_999), false);
  assert.equal(mayHaveTimedOut(lines, 10_000), true);
  assert.equal(mayHaveTimedOut([...lines.slice(0, 4), "-0", "+-9"], 1), true);
  assert.equal(mayHaveTimedOut([], 60_000), false);
});

test("settleCalls gives up 15 s after the last call, not the first", async (t) => {
  const log = join(temp(t), "paseo.calls.jsonl");
  t.mock.timers.enable({ apis: ["setTimeout", "Date"] });
  const tick = async (ms) => {
    t.mock.timers.tick(ms);
    await new Promise((r) => setImmediate(r));
  };
  let settled = false;
  const wait = settleCalls(log, 3).then(() => (settled = true));
  for (let i = 0; i < 2; i++) {
    await tick(14_000);
    appendFileSync(log, "{}\n");
  }
  await tick(14_000);
  assert.equal(settled, false);
  await tick(15_000);
  assert.equal(settled, true);
  await wait;
});

test("--case narrows an --ids run to the named cases", { skip: windows }, (t) => {
  const dir = temp(t);
  const ids = join(dir, "ids.txt");
  writeFileSync(ids, "main/no-args\ndoctor/extra\n");
  const wrong = script(join(dir, "wrong"), "#!/bin/sh\necho wrong\n");
  const [code, out, err] = run(["--bin", wrong, "--ids", ids, "--case", "main/no-args"]);
  assert.deepEqual(
    [code, out.trimEnd().split("\n").at(-1), err],
    [1, "parity: 0 passed, 1 failed", ""],
  );
});

test("a --case outside the --ids cases exits 2", { skip: windows }, (t) => {
  const ids = join(temp(t), "ids.txt");
  writeFileSync(ids, "doctor/extra\n");
  assert.deepEqual(run(["--ids", ids, "--case", "main/no-args"]), [
    2,
    "",
    "parity: no case in --ids matches main/no-args\n",
  ]);
});

test("selectCases keeps only the --case cases inside --ids", () => {
  const cases = loadCases();
  const kept = selectCases(
    cases,
    ["retro/admit-lesson-cards-three", "ops/archive-labels-not-array"],
    readIds(join(HERE, "../../rust/parity")),
  );
  assert.deepEqual(
    kept.map((c) => c.id),
    ["ops/archive-labels-not-array", "retro/admit-lesson-cards-three"],
  );
  assert.deepEqual(selectCases(cases, [], []), cases);
});

test("an ids file or --case that matches no case exits 2", { skip: windows }, (t) => {
  const ids = join(temp(t), "ids.txt");
  writeFileSync(ids, "# comment\nmain/no-args\nnope/*\n");
  assert.deepEqual(run(["--ids", ids]), [2, "", "parity: no case matches nope/*\n"]);
  assert.deepEqual(run(["--case", "nope"]), [2, "", "parity: no case matches nope\n"]);
});

test("a missing ids file or binary exits 2", { skip: windows }, (t) => {
  const dir = temp(t);
  const missing = join(dir, "missing");
  assert.deepEqual(run(["--ids", missing]), [2, "", `parity: no such file or folder ${missing}\n`]);
  assert.deepEqual(run(["--bin", missing]), [2, "", `parity: not executable ${missing}\n`]);
  assert.deepEqual(run(["--bin", dir]), [2, "", `parity: not executable ${dir}\n`]);
  assert.deepEqual(run([], { FACTORY_BIN: missing }), [
    2,
    "",
    `parity: not executable ${missing}\n`,
  ]);
});

test("the cases cover CLI v1 with unique ids", () => {
  const ids = loadCases().map((c) => c.id);
  assert.equal(new Set(ids).size, ids.length);
  assert.ok(ids.includes("arity/claim/2"));
  assert.ok(ids.includes("arity/claim/4"));
  assert.deepEqual(
    ids.filter((id) => id.startsWith("arity/ideas/")),
    [],
  );
});

test("an HTTP case records its requests and home", { skip: windows || noBin }, async () => {
  const fields = Object.fromEntries(await runSide(caseById("pipeline/view"), [BIN]));
  assert.equal(fields["exit code"], "0");
  assert.deepEqual(fields.requests.split("\n").map(JSON.parse), [
    {
      method: "GET",
      path: "/api/pipeline/effective/sample",
      body: "",
      headers: {
        "cf-access-client-id": "parity-client-id",
        "cf-access-client-secret": "parity-client-secret",
        "user-agent": "factory",
      },
    },
  ]);
  assert.ok(fields["home tree"].includes("b'---\\napi_url: {api}\\ndevice: parity\\n---\\n'"));
});

test("the host's access token never reaches a side", { skip: windows }, async (t) => {
  const show = join(temp(t), "show.mjs");
  writeFileSync(
    show,
    "const env = process.env;\n" +
      'console.log(env.FACTORY_ACCESS_CLIENT_ID ?? "None", env.FACTORY_ACCESS_CLIENT_SECRET ?? "None");\n',
  );
  const saved = [process.env.FACTORY_ACCESS_CLIENT_ID, process.env.FACTORY_ACCESS_CLIENT_SECRET];
  process.env.FACTORY_ACCESS_CLIENT_ID = "host-id";
  process.env.FACTORY_ACCESS_CLIENT_SECRET = "host-secret";
  t.after(() => {
    for (const [key, value] of [
      ["FACTORY_ACCESS_CLIENT_ID", saved[0]],
      ["FACTORY_ACCESS_CLIENT_SECRET", saved[1]],
    ])
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
  });
  const fields = Object.fromEntries(
    await runSide(caseById("main/no-args"), [process.execPath, show]),
  );
  assert.equal(fields.stdout, "None None\n");
});

test("a request the golden lacks fails the case", { skip: windows || noBin }, (t) => {
  const drift = script(
    join(temp(t), "drift.mjs"),
    `#!${process.execPath}\n` +
      'import { spawnSync } from "node:child_process";\n' +
      'import { readFileSync } from "node:fs";\n' +
      "const args = process.argv.slice(2);\n" +
      'const home = args[args.indexOf("--home") + 1];\n' +
      'const origin = /api_url: (\\S+)/.exec(readFileSync(home + "/config.md", "utf8"))[1];\n' +
      'await fetch(origin + "/extra");\n' +
      `process.exit(spawnSync(${JSON.stringify(BIN)}, args, { stdio: "inherit" }).status);\n`,
  );
  const [code, out, err] = run(["--bin", drift, "--case", "pipeline/view"]);
  assert.deepEqual([code, err], [1, ""]);
  const lines = out.split("\n");
  assert.equal(lines[0], "FAIL pipeline/view: requests differs");
  assert.ok(
    lines.some((line) => line.startsWith("+{") && line.includes('"path": "/extra"')),
    out,
  );
});

test("--record refuses a run whose exit the case does not expect", { skip: windows }, async (t) => {
  const ok = join(temp(t), "ok.mjs");
  writeFileSync(ok, "");
  const c = { ...caseById("pipeline/view"), exit: 3 };
  assert.deepEqual(await runCase(c, [process.execPath, ok], true), [
    "FAIL pipeline/view: exit 0, case expects 3",
  ]);
});

test("a case lives in its subsystem file and its id is unique", (t) => {
  const dir = temp(t);
  const row = { id: "pipeline/x", argv: [], home: null, stubs: {} };
  writeFileSync(join(dir, "board.json"), JSON.stringify({ version: 1, cases: [row] }));
  assert.throws(() => loadCases(dir), {
    message: "parity: board.json: case pipeline/x belongs in pipeline.json",
  });
  rmSync(join(dir, "board.json"));
  writeFileSync(join(dir, "pipeline.json"), JSON.stringify({ version: 1, cases: [row, row] }));
  assert.throws(() => loadCases(dir), { message: "parity: duplicate case id pipeline/x" });
});

test("an ids folder reads every file, each under its own subsystem", { skip: windows }, (t) => {
  const dir = temp(t);
  writeFileSync(join(dir, "main.txt"), "# comment\nmain/no-args\n");
  writeFileSync(join(dir, "doctor.txt"), "doctor/extra\n");
  assert.deepEqual(readIds(dir), ["doctor/extra", "main/no-args"]);
  writeFileSync(join(dir, "board.txt"), "main/no-args\n");
  assert.deepEqual(run(["--ids", dir]), [
    2,
    "",
    "parity: board.txt: pattern main/no-args must start with board/\n",
  ]);
});

test("an ids folder runs every case it names", { skip: windows || noBin }, (t) => {
  const dir = temp(t);
  writeFileSync(join(dir, "main.txt"), "# comment\nmain/no-args\n");
  writeFileSync(join(dir, "doctor.txt"), "doctor/extra\n");
  const [code, out, err] = run(["--ids", dir, "--bin", BIN]);
  assert.deepEqual(
    [code, out.trimEnd().split("\n").at(-1), err],
    [0, "parity: 2 passed, 0 failed", ""],
  );
});

test("expand replaces known names only", () => {
  const values = { home: "/h", tmp: "/t", api: "http://a", today: "2026-01-02" };
  assert.equal(
    expand("{home} {tmp} {api} {today} {other}", values),
    "/h /t http://a 2026-01-02 {other}",
  );
});

test("stub values are JSON-escaped", () => {
  const values = { home: 'a"b\\c' };
  const jsonValues = Object.fromEntries(
    Object.entries(values).map(([k, v]) => [k, JSON.stringify(v).slice(1, -1)]),
  );
  assert.deepEqual(JSON.parse(expand(JSON.stringify(["{home}/x"]), jsonValues)), ['a"b\\c/x']);
});

test("home files, stubs and routes are expanded", { skip: windows }, async (t) => {
  const dir = temp(t);
  mkdirSync(join(dir, "homes/placeholders"), { recursive: true });
  writeFileSync(join(dir, "homes/placeholders/f.txt"), "{home}|{api}|{today}");
  const side = join(dir, "side.mjs");
  writeFileSync(
    side,
    'import { readFileSync } from "node:fs";\n' +
      'import { dirname } from "node:path";\n' +
      "const home = process.argv[2];\n" +
      'const [h, api, day] = readFileSync(home + "/f.txt", "utf8").split("|");\n' +
      'const stub = JSON.parse(readFileSync(process.env.FACTORY_STUB_DIR + "/gh.json", "utf8"));\n' +
      'const body = await (await fetch(api + "/day/" + day)).text();\n' +
      "console.log(h === home, api.startsWith('http://127.0.0.1:'), /^\\d{4}-\\d\\d-\\d\\d$/.test(day),\n" +
      "  JSON.stringify(stub) === JSON.stringify([dirname(home)]), body === dirname(home));\n",
  );
  const c = {
    id: "main/placeholders",
    argv: ["{home}"],
    home: "placeholders",
    stubs: { gh: ["{tmp}"] },
    routes: { "GET /day/{today}": [200, "{tmp}"] },
  };
  const fields = Object.fromEntries(await runSide(c, [process.execPath, side], join(dir, "homes")));
  assert.deepEqual(
    [fields["exit code"], fields.stdout],
    ["0", "true true true true true\n"],
    fields.stderr,
  );
});

test("a PATCH is served and its authorization recorded", async () => {
  const server = await httpFixture({ "PATCH /x": [200, "ok"] });
  const reply = await fetch(server.origin + "/x", {
    method: "PATCH",
    body: "{}",
    headers: { Authorization: "Bearer fake" },
  });
  assert.equal(await reply.text(), "ok");
  await server.close();
  const line = JSON.parse(requestLines(server, (data) => data)[0]);
  assert.deepEqual([line.method, line.headers.authorization], ["PATCH", "Bearer fake"]);
});

test("skip_stderr leaves stderr out of a case", { skip: windows }, async (t) => {
  const noisy = join(temp(t), "noisy.mjs");
  writeFileSync(noisy, 'process.stderr.write("noise\\n");\n');
  const c = { id: "main/noisy", argv: [], home: null, stubs: {} };
  const stderr = async (extra) =>
    Object.fromEntries(await runSide({ ...c, ...extra }, [process.execPath, noisy])).stderr;
  assert.equal(await stderr({}), "noise\n");
  assert.equal(await stderr({ skip_stderr: true }), "");
});

test("no_gh leaves gh off PATH and keeps the other stubs", { skip: windows }, async (t) => {
  const probe = join(temp(t), "probe.mjs");
  writeFileSync(
    probe,
    'import { spawnSync } from "node:child_process";\n' +
      'const status = (tool) => { const r = spawnSync(tool, ["x"]); return r.error ? r.error.code : r.status; };\n' +
      'console.log(status("gh"), status("git"));\n',
  );
  const c = { id: "main/probe", argv: [], home: null, stubs: {} };
  const stdout = async (extra) =>
    Object.fromEntries(await runSide({ ...c, ...extra }, [process.execPath, probe])).stdout;
  assert.equal(await stdout({}), "127 127\n");
  assert.equal(await stdout({ no_gh: true }), "ENOENT 127\n");
});

test("settle_paseo_calls waits for a detached child's late calls", { skip: windows }, async (t) => {
  const parent = join(temp(t), "parent.mjs");
  writeFileSync(
    parent,
    'import { spawn } from "node:child_process";\n' +
      'const child = `setTimeout(() => require("node:child_process").spawnSync("paseo", ["late"]), 500)`;\n' +
      'spawn(process.execPath, ["-e", child], { detached: true, stdio: "ignore" }).unref();\n',
  );
  const c = { id: "main/late", argv: [], home: null, stubs: {}, settle_paseo_calls: 1 };
  const fields = Object.fromEntries(await runSide(c, [process.execPath, parent]));
  assert.equal(fields["paseo calls"], '{"argv": ["late"]}\n');
});

test("the slow cases exist and the workers take them first, then the rest in case order", () => {
  const ids = new Set(loadCases().map((c) => c.id));
  for (const id of SLOW) assert.ok(ids.has(id), id);
  const cases = ["a/one", SLOW[1], "a/two", SLOW[0], "a/three"].map((id) => ({ id }));
  assert.deepEqual(feedOrder(cases), [3, 1, 0, 2, 4]);
  // A shard without them keeps case order.
  assert.deepEqual(feedOrder(cases.filter((c) => !SLOW.includes(c.id))), [0, 1, 2]);
});

test("the Paseo fixture answers a hello and a workspace request", async () => {
  const paseo = await paseoFixture({ workspace: { labels: ["poc"] } });
  const ws = new WebSocket(`ws://${paseo.listen}/ws`);
  const answer = (frame) =>
    new Promise((done, fail) => {
      ws.onmessage = (event) => done(JSON.parse(event.data).message);
      ws.onerror = fail;
      ws.send(JSON.stringify(frame));
    });
  await new Promise((done, fail) => {
    ws.onopen = done;
    ws.onerror = fail;
  });
  await answer({ type: "hello", clientId: "sample", clientType: "cli", protocolVersion: 1 });
  const { payload } = await answer({
    type: "session",
    message: { type: "fetch_workspace_request", requestId: "labels", workspaceId: "wks_0a1b" },
  });
  assert.equal(payload.requestId, "labels");
  assert.deepEqual(payload.workspace.labels, ["poc"]);
  ws.close();
  await paseo.close();
});

test("the Paseo fixture routes to a connected host", async () => {
  const paseo = await paseoFixture({ hosts: { srv_far: { id: "agent-1", status: "idle" } } });
  const ws = new WebSocket(`ws://${paseo.listen}/ws`);
  const answer = (frame) =>
    new Promise((done, fail) => {
      ws.onmessage = (event) => done(JSON.parse(event.data).message);
      ws.onerror = fail;
      ws.send(JSON.stringify(frame));
    });
  await new Promise((done, fail) => {
    ws.onopen = done;
    ws.onerror = fail;
  });
  const session = (message) => ({ type: "session", message });
  const hello = { type: "hello", clientId: "sample", clientType: "cli", protocolVersion: 1 };
  const open = (serverId) =>
    answer(session({ type: "hosts.route.open.request", requestId: "route", serverId }));
  const frame = async (inner) => {
    const data = JSON.stringify(inner);
    const sent = { type: "hosts.route.frame.request", routeId: "route-1", binary: false, data };
    return JSON.parse((await answer(session(sent))).payload.data).message;
  };
  await answer(hello);
  assert.equal((await open("srv_far")).payload.routeId, "route-1");
  const fetch = session({ type: "fetch_agent_request", requestId: "agent", agentId: "agent-1" });
  assert.equal((await frame(hello)).payload.status, "server_info");
  assert.equal((await frame(fetch)).payload.agent, null);
  await frame({ ...hello, capabilities: { all_providers: true, projectless_workspaces: true } });
  assert.equal((await frame(fetch)).payload.agent.status, "idle");
  assert.equal((await open("srv_nope")).payload.code, "host_unknown");
  ws.close();
  await paseo.close();
});

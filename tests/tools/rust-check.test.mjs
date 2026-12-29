// tools/rust-check.mjs: when it skips, what it records, and what a seed copies. Every step goes to a
// fake runner and the toolchain is a fixed string, so no cargo runs inside a test.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  rmSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { STEPS, main } from "../../tools/rust-check.mjs";

const ALL = STEPS.map((s) => s.name);
const HIT = ["host build"];

function write(root, path, text) {
  mkdirSync(dirname(join(root, path)), { recursive: true });
  writeFileSync(join(root, path), text);
}

function git(root, ...args) {
  const identity = ["-c", "user.name=sample", "-c", "user.email=sample@example.invalid"];
  const { status, stderr } = spawnSync("git", [...identity, ...args], {
    cwd: root,
    encoding: "utf8",
  });
  assert.equal(status, 0, stderr);
}

function repo(t) {
  const dir = mkdtempSync(join(tmpdir(), "rust-check-test-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const root = join(dir, "repo");
  for (const file of ["Cargo.lock", "Cargo.toml", "factory/Cargo.toml", "factory/src/main.rs"])
    write(root, `rust/${file}`, "one\n");
  write(root, ".gitignore", "/rust/target/\n/.context/\n");
  git(root, "init", "-q");
  git(root, "add", "-A");
  git(root, "commit", "-qm", "one");
  return { root, cache: join(dir, "cache") };
}

// The names of the steps one call ran, and its exit code.
function check(t, { root, cache }, { argv = [], fail, during, toolchain = "rustc 1" } = {}) {
  t.mock.method(console, "log", () => {});
  t.mock.method(console, "error", () => {});
  const ran = [];
  const run = (command) => {
    const { name } = STEPS.find((s) => s.argv === command);
    ran.push(name);
    during?.();
    return name === fail ? 101 : 0;
  };
  const code = main(argv, { root, cache, run, toolchain: () => toolchain });
  t.mock.restoreAll();
  return { ran, code };
}

function build(root) {
  for (const profile of ["debug", "host"]) {
    write(root, `rust/target/${profile}/build/sample-dep/1/out`, "dep");
    write(root, `rust/target/${profile}/build/factory/1/out`, "crate");
    write(root, `rust/target/${profile}/incremental/factory/1`, "crate");
  }
}

test("the steps are the full Rust check", () => {
  assert.deepEqual(
    STEPS.map((s) => [s.cwd, ...s.argv.slice(s.name === "parity" ? 1 : 0)].join(" ")),
    [
      "rust cargo clippy --locked --all-targets -- -D warnings",
      "rust cargo test --locked",
      "rust cargo build --profile host --locked",
      ". tests/parity/run.mjs --bin rust/target/host/factory",
    ],
  );
});

test("a tree that passed runs only the host build, also after it is committed", (t) => {
  const at = repo(t);
  write(at.root, "rust/factory/src/main.rs", "two\n");
  write(at.root, "rust/factory/src/new.rs", "new\n");
  assert.deepEqual(check(t, at), { ran: ALL, code: 0 });
  git(at.root, "add", "-A");
  git(at.root, "commit", "-qm", "two");
  assert.deepEqual(check(t, at), { ran: HIT, code: 0 });
});

test("a changed file, an untracked file and another toolchain each run every step", (t) => {
  const at = repo(t);
  check(t, at);
  assert.deepEqual(check(t, at, { toolchain: "rustc 2" }).ran, ALL);
  write(at.root, "rust/factory/src/new.rs", "new\n");
  assert.deepEqual(check(t, at).ran, ALL);
  write(at.root, "rust/factory/src/main.rs", "two\n");
  assert.deepEqual(check(t, at).ran, ALL);
});

test("a same-size edit in the second of its git add runs every step", async (t) => {
  const at = repo(t);
  check(t, at);
  // Git also compares ctime, which a test cannot set, so all three writes share one real second.
  await sleep(1020 - (Date.now() % 1000));
  write(at.root, "rust/factory/src/main.rs", "one\n");
  git(at.root, "add", "-A");
  write(at.root, "rust/factory/src/main.rs", "two\n");
  await sleep(1100);
  assert.deepEqual(check(t, at).ran, ALL);
});

test("a check leaves no untracked file content in the git store", (t) => {
  const at = repo(t);
  write(at.root, "note.txt", "sample note\n");
  check(t, at);
  const run = (...args) => spawnSync("git", args, { cwd: at.root, encoding: "utf8" });
  const blob = run("hash-object", "note.txt").stdout.trim();
  assert.match(blob, /^[0-9a-f]{40}$/);
  assert.notEqual(run("cat-file", "-e", blob).status, 0);
});

test("a failed step stops the run, keeps its exit code and records nothing", (t) => {
  const at = repo(t);
  assert.deepEqual(check(t, at, { fail: "cargo clippy" }), { ran: ["cargo clippy"], code: 101 });
  assert.deepEqual(check(t, at, { fail: "cargo test" }), {
    ran: ["cargo clippy", "cargo test"],
    code: 101,
  });
  assert.deepEqual(check(t, at, { fail: "parity" }), { ran: ALL, code: 101 });
  assert.deepEqual(check(t, at).ran, ALL);
});

test("files that change during the run record nothing", (t) => {
  const at = repo(t);
  check(t, at, { during: () => write(at.root, "rust/factory/src/main.rs", "two\n") });
  assert.deepEqual(check(t, at).ran, ALL);
});

test("a pass older than 7 days runs every step", (t) => {
  const at = repo(t);
  check(t, at);
  const old = new Date(Date.now() - 8 * 86400_000);
  for (const name of readdirSync(join(at.cache, "passes")))
    utimesSync(join(at.cache, "passes", name), old, old);
  assert.deepEqual(check(t, at).ran, ALL);
});

test("seed copies the dependencies and leaves the factory crate out", (t) => {
  const at = repo(t);
  const target = join(at.root, "rust", "target");
  assert.deepEqual(check(t, at, { argv: ["seed"] }), { ran: [], code: 0 });
  assert.equal(existsSync(target), false);
  build(at.root);
  check(t, at);
  rmSync(target, { recursive: true });
  check(t, at, { argv: ["seed"] });
  for (const profile of ["debug", "host"]) {
    assert.deepEqual(readdirSync(join(target, profile)), ["build"]);
    assert.deepEqual(readdirSync(join(target, profile, "build")), ["sample-dep"]);
  }
});

test("seed leaves an existing target alone and ignores another lockfile's cache", (t) => {
  const at = repo(t);
  const target = join(at.root, "rust", "target");
  build(at.root);
  check(t, at);
  check(t, at, { argv: ["seed"] });
  assert.equal(existsSync(join(target, "host", "build", "factory")), true);
  rmSync(target, { recursive: true });
  write(at.root, "rust/Cargo.lock", "two\n");
  check(t, at, { argv: ["seed"] });
  assert.equal(existsSync(target), false);
});

test("the cache keeps two seeds", (t) => {
  const at = repo(t);
  build(at.root);
  for (const toolchain of ["rustc 1", "rustc 2", "rustc 3"]) check(t, at, { toolchain });
  assert.equal(readdirSync(join(at.cache, "deps")).length, 2);
});

test("a pass replaces a seed that lacks the clippy output, also when it runs only the host build", (t) => {
  const at = repo(t);
  const deps = join(at.cache, "deps");
  const clippy = (hash) =>
    write(at.root, `rust/target/debug/build/sample-dep/${hash}/out`, "clippy");
  const saved = () => {
    const [seed, ...rest] = readdirSync(deps);
    assert.deepEqual(rest, []);
    return readdirSync(join(deps, seed, "debug", "build", "sample-dep"));
  };
  build(at.root);
  check(t, at);
  assert.deepEqual(saved(), ["1"]);
  clippy("2");
  assert.deepEqual(check(t, at).ran, HIT);
  assert.deepEqual(saved(), ["1", "2"]);
  clippy("3");
  write(at.root, "rust/factory/src/main.rs", "two\n");
  assert.deepEqual(check(t, at, { fail: "parity" }).code, 101);
  assert.deepEqual(saved(), ["1", "2"]);
  assert.deepEqual(check(t, at).ran, ALL);
  assert.deepEqual(saved(), ["1", "2", "3"]);
});

test("a target without the clippy output never replaces a seed that has it", (t) => {
  const at = repo(t);
  const unit = (hash) => join(at.root, "rust/target/debug/build/sample-dep", hash);
  build(at.root);
  write(unit("2"), "out", "clippy");
  check(t, at);
  rmSync(unit("2"), { recursive: true });
  for (const hash of ["3", "4"]) write(unit(hash), "out", "other");
  check(t, at);
  const [seed] = readdirSync(join(at.cache, "deps"));
  assert.deepEqual(readdirSync(join(at.cache, "deps", seed, "debug", "build", "sample-dep")), [
    "1",
    "2",
  ]);
});

test("a stopped copy never counts as a seed and is deleted after a day", (t) => {
  const at = repo(t);
  const deps = join(at.cache, "deps");
  build(at.root);
  check(t, at, { toolchain: "rustc 1" });
  const [first] = readdirSync(deps);
  for (const name of ["tmp-1", "tmp-2"]) write(deps, `${name}/out`, "half");
  const old = new Date(Date.now() - 2 * 86400_000);
  utimesSync(join(deps, "tmp-1"), old, old);
  check(t, at, { toolchain: "rustc 2" });
  const kept = readdirSync(deps);
  assert.equal(kept.length, 3);
  assert.ok(kept.includes(first));
  assert.ok(kept.includes("tmp-2"));
});

test("an unusable cache never fails the check or the seed", (t) => {
  const at = repo(t);
  writeFileSync(at.cache, "a file, not a folder");
  assert.deepEqual(check(t, at), { ran: ALL, code: 0 });
  assert.equal(check(t, at, { argv: ["seed"] }).code, 0);
});

test("an unknown argument prints usage and exits 2", (t) => {
  assert.deepEqual(check(t, repo(t), { argv: ["fast"] }), { ran: [], code: 2 });
});

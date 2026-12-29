#!/usr/bin/env node
// The full Rust check: Clippy, cargo test, the host build and the parity harness. A tree that already
// passed on this host runs only the host build. `seed` fills a new worktree's rust/target from this host's cache.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = fileURLToPath(new URL("..", import.meta.url));
const CACHE = join(homedir(), ".cache", "factory-rust-check");
const PASS_DAYS = 7;
const SEEDS_KEPT = 2;
const PROFILES = ["debug", "host"];
const HOST_BUILD = {
  name: "host build",
  argv: ["cargo", "build", "--profile", "host", "--locked"],
  cwd: "rust",
};
export const STEPS = [
  {
    name: "cargo clippy",
    argv: ["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"],
    cwd: "rust",
  },
  { name: "cargo test", argv: ["cargo", "test", "--locked"], cwd: "rust" },
  HOST_BUILD,
  {
    name: "parity",
    argv: [process.execPath, "tests/parity/run.mjs", "--bin", "rust/target/host/factory"],
    cwd: ".",
  },
];

function spawn(argv, cwd) {
  const { error, status } = spawnSync(argv[0], argv.slice(1), {
    cwd,
    stdio: ["ignore", "inherit", "inherit"],
  });
  // pre-review reads 127 as a missing program and 130 as a canceled run.
  return error ? 127 : (status ?? 130);
}

function rustc(root) {
  const { status, stdout } = spawnSync("rustc", ["-vV"], {
    cwd: join(root, "rust"),
    encoding: "utf8",
  });
  if (status !== 0) throw new Error("rustc -vV failed");
  return stdout;
}

const sha256 = (parts) => createHash("sha256").update(JSON.stringify(parts)).digest("hex");

// The git tree of the files on disk, tracked or not, so a commit of them keeps the same key.
// New objects go to the temporary folder, so an untracked file never stays in the repository's store.
function workingTree(root) {
  const dir = mkdtempSync(join(tmpdir(), "rust-check-"));
  const env = { ...process.env, GIT_INDEX_FILE: join(dir, "index") };
  const git = (...args) => {
    const { status, stdout, stderr } = spawnSync("git", args, { cwd: root, env, encoding: "utf8" });
    if (status !== 0) throw new Error(`git ${args[0]} failed: ${stderr}`);
    return stdout.trim();
  };
  try {
    const gitDir = resolve(root, git("rev-parse", "--git-dir"));
    // Git rereads a file as new as the index, so the copy must keep the index's own time.
    cpSync(join(gitDir, "index"), join(dir, "index"), { preserveTimestamps: true });
    const store = git("rev-parse", "--path-format=absolute", "--git-path", "objects");
    env.GIT_OBJECT_DIRECTORY = join(dir, "objects");
    env.GIT_ALTERNATE_OBJECT_DIRECTORIES = store;
    mkdirSync(env.GIT_OBJECT_DIRECTORY);
    git("add", "-A");
    return git("write-tree");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const passKey = (root, toolchain) => sha256([workingTree(root), toolchain(root), process.version]);

const depsKey = (root, toolchain) =>
  sha256([
    toolchain(root),
    ...["Cargo.lock", "Cargo.toml", "factory/Cargo.toml"].map((f) =>
      readFileSync(join(root, "rust", f), "utf8"),
    ),
  ]);

// Every compiled dependency, without the factory crate and the incremental folders.
function copyDeps(from, to) {
  for (const profile of PROFILES) {
    const build = join(from, profile, "build");
    for (const name of readdirSync(build))
      if (name !== "factory")
        cpSync(join(build, name), join(to, profile, "build", name), {
          recursive: true,
          preserveTimestamps: true,
          verbatimSymlinks: true,
        });
  }
}

// Copy under a temporary name first, so a stopped copy never looks complete.
function copyWhole(from, to, temp) {
  try {
    copyDeps(from, temp);
    renameSync(temp, to);
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
}

function seed({ root, cache, toolchain }) {
  const target = join(root, "rust", "target");
  if (existsSync(target) || !existsSync(join(cache, "deps"))) return;
  const from = join(cache, "deps", depsKey(root, toolchain));
  if (!existsSync(from)) return;
  mkdirSync(join(root, ".context"), { recursive: true });
  copyWhole(from, target, join(root, ".context", `rust-seed-${process.pid}`));
  utimesSync(from, new Date(), new Date());
  console.log("rust-check: rust/target seeded from this host's cache");
}

// The compiled units of every dependency, as <profile>/build/<package>/<hash>.
const units = (dir) =>
  PROFILES.flatMap((profile) =>
    readdirSync(join(dir, profile, "build"))
      .filter((name) => name !== "factory")
      .flatMap((name) =>
        readdirSync(join(dir, profile, "build", name)).map((hash) => join(profile, name, hash)),
      ),
  );

// A target replaces a seed only when it has every unit of that seed and more, such as the ones clippy
// compiles. So a target without them never replaces a seed that has them.
function extendsSeed(target, saved) {
  const have = new Set(units(target));
  const kept = units(saved);
  return have.size > kept.length && kept.every((unit) => have.has(unit));
}

function saveDeps({ root, cache, toolchain }) {
  const target = join(root, "rust", "target");
  if (!PROFILES.every((profile) => existsSync(join(target, profile, "build")))) return;
  const deps = join(cache, "deps");
  const to = join(deps, depsKey(root, toolchain));
  if (existsSync(to) && !extendsSeed(target, to)) return;
  mkdirSync(deps, { recursive: true, mode: 0o700 });
  const temp = join(deps, `tmp-${process.pid}`);
  const [next, old] = [`${temp}-next`, `${temp}-old`];
  try {
    copyWhole(target, next, temp);
    if (existsSync(to)) renameSync(to, old);
    renameSync(next, to);
  } finally {
    for (const dir of [next, old]) rmSync(dir, { recursive: true, force: true });
  }
  const age = (name) => statSync(join(deps, name)).mtimeMs;
  const names = readdirSync(deps);
  const seeds = names.filter((n) => !n.startsWith("tmp-")).sort((a, b) => age(b) - age(a));
  const stopped = names.filter((n) => n.startsWith("tmp-") && Date.now() - age(n) > 86400_000);
  for (const name of [...stopped, ...seeds.slice(SEEDS_KEPT)])
    rmSync(join(deps, name), { recursive: true, force: true });
}

function passedAt(cache, key) {
  const file = join(cache, "passes", key);
  if (!existsSync(file)) return null;
  const { mtime } = statSync(file);
  return Date.now() - mtime.getTime() < PASS_DAYS * 86400_000 ? mtime : null;
}

function savePass(cache, key) {
  const passes = join(cache, "passes");
  mkdirSync(passes, { recursive: true, mode: 0o700 });
  for (const name of readdirSync(passes))
    if (!passedAt(cache, name)) rmSync(join(passes, name), { force: true });
  writeFileSync(join(passes, key), "");
}

// The cache only saves time, so a cache error is a warning and the check goes on without it.
function optional(work) {
  try {
    return work();
  } catch (error) {
    console.error(`rust-check: cache skipped: ${error.message}`);
    return null;
  }
}

export function main(argv, { root = ROOT, cache = CACHE, run = spawn, toolchain = rustc } = {}) {
  const context = { root, cache, toolchain };
  if (argv.length > 1 || (argv.length === 1 && argv[0] !== "seed")) {
    console.error("usage: rust-check.mjs [seed]");
    return 2;
  }
  optional(() => seed(context));
  if (argv[0] === "seed") return 0;
  const key = optional(() => passKey(root, toolchain));
  const passed = key && optional(() => passedAt(cache, key));
  if (passed)
    console.log(
      `rust-check: this tree passed on this host at ${passed.toISOString()}; running only the host build`,
    );
  for (const { name, argv: command, cwd } of passed ? [HOST_BUILD] : STEPS) {
    const code = run(command, join(root, cwd));
    if (code !== 0) {
      console.error(`rust-check: ${name} failed with exit code ${code}`);
      return code;
    }
  }
  if (!key) return 0;
  optional(() => {
    if (passed) return;
    if (passKey(root, toolchain) !== key) {
      console.log("rust-check: passed, not recorded because files changed during the run");
      return;
    }
    savePass(cache, key);
    console.log("rust-check: passed and recorded for this host");
  });
  optional(() => saveDeps(context));
  return 0;
}

if (process.argv[1] === fileURLToPath(import.meta.url))
  process.exitCode = main(process.argv.slice(2));

// Nx graph guard: the three concern projects stay script-backed and cacheable,
// no target command invokes Python, and nx.json carries no lint/format
// configuration (job 108 owns those targets) or credential-shaped strings.
import assert from "node:assert/strict";
import test from "node:test";
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const read = (name) => readFileSync(new URL(`../../${name}`, import.meta.url), "utf8");

const nxText = read("nx.json");
const nx = JSON.parse(nxText);
const manifest = JSON.parse(read("package.json"));

const PROJECT_FILES = ["worker/project.json", "web/project.json", "tools/project.json"];
const PROJECT_NAMES = ["worker-hosted", "web-dashboard", "tooling"];
const TARGETS = {
  auth: "pnpm run test:auth",
  protocol: "pnpm run test:protocol",
  assets: "pnpm run test:assets",
  deploy: "pnpm run test:deploy",
  local: "pnpm run test:local",
  browser: "pnpm run test:browser",
  verify: "pnpm run test:verify",
};
const OUTPUTS = {
  auth: [],
  protocol: [],
  assets: ["{workspaceRoot}/.build"],
  deploy: [],
  local: [],
  browser: [],
  verify: [],
};
const INPUTS = {
  auth: [
    "default",
    "shared",
    "{workspaceRoot}/tests/worker/access.test.mjs",
    "{workspaceRoot}/tests/worker/entry-auth.test.mjs",
  ],
  protocol: [
    "default",
    "shared",
    "{workspaceRoot}/tests/worker/project-settings.test.mjs",
    "{workspaceRoot}/tests/worker/project-documents.test.mjs",
    "{workspaceRoot}/tests/worker/protocol-v1.test.mjs",
    "{workspaceRoot}/tests/worker/coverage.test.mjs",
    "{workspaceRoot}/tests/worker/lockfile.test.mjs",
    "{workspaceRoot}/nx.json",
    "{workspaceRoot}/tests/worker/nx-config.test.mjs",
    "{workspaceRoot}/tests/worker/public-repo-notes.test.mjs",
    "{workspaceRoot}/docs/repo-security.md",
  ],
  assets: [
    "default",
    "shared",
    "{workspaceRoot}/worker/**/*",
    "{workspaceRoot}/tools/assets.mjs",
    "{workspaceRoot}/THIRD_PARTY_NOTICES.md",
  ],
  deploy: [
    "default",
    "shared",
    "{workspaceRoot}/tests/tools/**",
    "{workspaceRoot}/tests/fixtures/deployment-valid.json",
    "{workspaceRoot}/docs/cloudflare.md",
  ],
  local: [
    "default",
    "shared",
    "!{workspaceRoot}/tools/deploy.mjs",
    "{workspaceRoot}/tests/support/**/*",
    "{workspaceRoot}/tests/fixtures/project-documents.md",
    "{workspaceRoot}/tests/fixtures/project-document-notes.md",
    "{workspaceRoot}/tests/fixtures/project-settings.md",
    "{workspaceRoot}/worker/**/*",
    "{workspaceRoot}/web/**/*",
    "{workspaceRoot}/tests/worker/local-http.mjs",
    "{workspaceRoot}/tests/worker/http-v1.test.mjs",
    "{workspaceRoot}/tests/worker/project-api.test.mjs",
    "{workspaceRoot}/tests/worker/project-documents-api.test.mjs",
    "{workspaceRoot}/rust/Cargo.lock",
    "{workspaceRoot}/rust/factory/**/*",
    "{workspaceRoot}/THIRD_PARTY_NOTICES.md",
    "{workspaceRoot}/.node-version",
  ],
  browser: [
    "default",
    "shared",
    "!{workspaceRoot}/tools/deploy.mjs",
    "{workspaceRoot}/tests/browser/**/*",
    "{workspaceRoot}/tests/fixtures/browser-cases.json",
    "{workspaceRoot}/tests/fixtures/inbox-count.json",
    "{workspaceRoot}/tests/fixtures/project-documents.md",
    "{workspaceRoot}/tests/fixtures/project-document-notes.md",
    "{workspaceRoot}/tests/fixtures/project-settings-board.json",
    "{workspaceRoot}/tests/fixtures/hosts-list.json",
    "{workspaceRoot}/tests/fixtures/walkthrough-map.html",
    "{workspaceRoot}/tests/fixtures/walkthrough-rich.html",
    "{workspaceRoot}/tests/fixtures/retro-backlog-context.txt",
    "{workspaceRoot}/skills/factory/references/pickup.md",
    "{workspaceRoot}/skills/factory/references/walkthrough.html",
    "{workspaceRoot}/tsconfig.json",
    "{workspaceRoot}/tests/support/**/*",
    "{workspaceRoot}/worker/**/*",
    "{workspaceRoot}/web/**/*",
    "{workspaceRoot}/THIRD_PARTY_NOTICES.md",
    "{workspaceRoot}/.node-version",
    { env: "FACTORY_BROWSER_SHARD" },
  ],
  verify: [
    "default",
    "shared",
    "{workspaceRoot}/tests/tools/verify.test.mjs",
    "{workspaceRoot}/tests/tools/secret-scan.test.mjs",
    "{workspaceRoot}/tests/tools/stage-notes-check.test.mjs",
    "{workspaceRoot}/tests/tools/rust-check.test.mjs",
    "{workspaceRoot}/docs/repo-security.md",
    "{workspaceRoot}/.gitleaks.toml",
    { runtime: "node --version" },
  ],
};

test("nx.json parses into a local cache over the shared inputs", () => {
  assert.equal(nx.cacheDirectory, ".nx/cache");
  assert.equal(nx.defaultBase, "main");
  assert.deepEqual(nx.namedInputs, {
    default: ["{projectRoot}/**/*"],
    shared: [
      "{workspaceRoot}/package.json",
      "{workspaceRoot}/pnpm-lock.yaml",
      "{workspaceRoot}/.node-version",
    ],
  });
});

test("every affected target is cacheable with its designed inputs and outputs", () => {
  assert.deepEqual(Object.keys(nx.targetDefaults), Object.keys(TARGETS));
  for (const [target, inputs] of Object.entries(INPUTS)) {
    const definition = nx.targetDefaults[target];
    assert.equal(definition.cache, true, `${target} is cacheable`);
    assert.deepEqual(definition.outputs, OUTPUTS[target], `${target} caches its outputs`);
    assert.deepEqual(definition.inputs, inputs, `${target} inputs match the design`);
  }
});

test("browser runs beside local on its own ports", () => {
  const tooling = JSON.parse(read("tools/project.json"));
  assert.equal(tooling.targets.browser.dependsOn, undefined);
  assert.equal(tooling.targets.local.dependsOn, undefined);
  assert.doesNotMatch(read("tests/browser/run.mjs"), /port: 82(20|21)/);
});

test("every declared target runs an existing package.json script", () => {
  const declared = new Set();
  const names = [];
  for (const file of PROJECT_FILES) {
    const project = JSON.parse(read(file));
    names.push(project.name);
    for (const [target, definition] of Object.entries(project.targets ?? {})) {
      declared.add(target);
      assert.equal(
        definition.command,
        TARGETS[target],
        `${project.name}:${target} runs its own script`,
      );
      assert.ok(
        manifest.scripts[definition.command.replace("pnpm run ", "")],
        `${project.name}:${target} names a real package.json script`,
      );
    }
  }
  assert.deepEqual(names, PROJECT_NAMES);
  assert.deepEqual([...declared].sort(), Object.keys(TARGETS).sort());
});

test("no target command invokes Python and nx.json declares no lint or format configuration", () => {
  assert.doesNotMatch(nxText, /lint|format/);
  for (const file of PROJECT_FILES) {
    for (const [target, definition] of Object.entries(JSON.parse(read(file)).targets ?? {})) {
      assert.doesNotMatch(
        definition.command,
        /python|\.py\b/,
        `${file}:${target} stays Python-free`,
      );
    }
  }
});

test("nx.json carries no credential-shaped strings", () => {
  assert.doesNotMatch(
    nxText.replaceAll("tests/tools/secret-scan.test.mjs", ""),
    /token|secret|password|api[_-]?key|credential|bearer/i,
  );
  assert.doesNotMatch(nxText, /\b[0-9a-f]{32,}\b/i);
  assert.doesNotMatch(nxText, /[A-Za-z0-9+/]{40,}={0,2}/);
});

test("nx.json connects to no remote cache", () => {
  for (const key of ["nxCloudId", "nxCloudAccessToken", "nxCloudUrl", "tasksRunnerOptions"]) {
    assert.equal(nx[key], undefined, key);
  }
  assert.doesNotMatch(nxText.replaceAll("docs/cloudflare.md", ""), /cloud/i);
});

test("test:protocol prepares the .build assets before its suites", () => {
  assert.match(
    manifest.scripts["test:protocol"],
    /^node tools\/assets\.mjs --prepare && node --test /,
  );
});

test("test:auth prepares the .build assets before its suites", () => {
  assert.match(manifest.scripts["test:auth"], /^node tools\/assets\.mjs --prepare && node --test /);
});

test("assets --prepare names pnpm install when node_modules is missing", () => {
  // realpathSync: macOS tmp is a symlink, which would defeat the isMain check.
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "assets-prepare-")));
  try {
    mkdirSync(join(dir, "tools"));
    copyFileSync(new URL("../../tools/assets.mjs", import.meta.url), join(dir, "tools/assets.mjs"));
    const run = spawnSync(process.execPath, [join(dir, "tools/assets.mjs"), "--prepare"], {
      encoding: "utf8",
    });
    assert.equal(run.status, 1);
    assert.ok(
      run.stderr.includes(
        "node_modules/mermaid/dist/mermaid.min.js is missing. Run mise exec -- pnpm install --frozen-lockfile first.",
      ),
      run.stderr,
    );
    assert.equal(existsSync(join(dir, ".build")), false);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

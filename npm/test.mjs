import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const npmDir = path.dirname(fileURLToPath(import.meta.url));
const repoDir = path.dirname(npmDir);

function cargoVersion() {
  const text = fs.readFileSync(path.join(repoDir, "Cargo.toml"), "utf8");
  const match = text.match(/^version\s*=\s*"([^"]+)"/m);
  assert.ok(match, "version not found in Cargo.toml");
  return match[1];
}

function readJson(filePath) {
  return JSON.parse(fs.readFileSync(filePath, "utf8"));
}

test("all npm packages match Cargo.toml version and have no install scripts", () => {
  const version = cargoVersion();
  const main = readJson(path.join(npmDir, "twinpatch/package.json"));
  assert.equal(main.name, "twinpatch");
  assert.equal(main.version, version);
  assert.equal(main.license, "MIT");
  assert.equal(main.scripts, undefined, "main package must have no install scripts");

  const expectedPlatforms = [
    ["twinpatch-linux-x64", "linux", "x64"],
    ["twinpatch-linux-arm64", "linux", "arm64"],
    ["twinpatch-darwin-x64", "darwin", "x64"],
    ["twinpatch-darwin-arm64", "darwin", "arm64"],
  ];

  for (const [name, platform, arch] of expectedPlatforms) {
    assert.equal(main.optionalDependencies[name], version);
    const pkg = readJson(path.join(npmDir, "platforms", name, "package.json"));
    assert.equal(pkg.name, name);
    assert.equal(pkg.version, version);
    assert.equal(pkg.license, "MIT");
    assert.deepEqual(pkg.os, [platform]);
    assert.deepEqual(pkg.cpu, [arch]);
    assert.equal(pkg.scripts, undefined, `${name} must have no install scripts`);
  }
});

test("launcher runs the resolved binary and forwards arguments and exit code", () => {
  const currentPkg = `twinpatch-${process.platform}-${process.arch}`;
  const candidates = [
    path.join(repoDir, "target/debug/twinpatch"),
    path.join(repoDir, "target/release/twinpatch"),
  ].filter((candidate) => fs.existsSync(candidate));
  candidates.sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
  const builtBinary = candidates[0];
  assert.ok(builtBinary, "run cargo build before npm/test.mjs");

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "twinpatch-npm-test-"));
  try {
    const launcher = path.join(tmp, "bin/twinpatch.js");
    fs.mkdirSync(path.dirname(launcher), { recursive: true });
    fs.copyFileSync(path.join(npmDir, "twinpatch/bin/twinpatch.js"), launcher);

    const pkgBinDir = path.join(tmp, "node_modules", currentPkg, "bin");
    fs.mkdirSync(pkgBinDir, { recursive: true });
    fs.symlinkSync(builtBinary, path.join(pkgBinDir, "twinpatch"));

    const versionRun = spawnSync(process.execPath, [launcher, "--version"], {
      encoding: "utf8",
    });
    assert.equal(versionRun.status, 0, versionRun.stderr);
    assert.equal(versionRun.stdout.trim(), `twinpatch ${cargoVersion()}`);

    // No arguments without a terminal prints help and exits 0.
    const helpRun = spawnSync(process.execPath, [launcher], {
      encoding: "utf8",
    });
    assert.equal(helpRun.status, 0, helpRun.stderr);
    assert.match(helpRun.stdout, /Usage: twinpatch/);

    // `npx twinpatch demo --plain` starts cleanly and deletes its temp folder.
    const demoRun = spawnSync(process.execPath, [launcher, "demo", "--plain"], {
      input: "n\n",
      encoding: "utf8",
      env: { ...process.env, TMPDIR: tmp },
    });
    assert.equal(demoRun.status, 0, demoRun.stderr);
    assert.match(demoRun.stdout, /Two fake agents work at the same time/);
    assert.match(demoRun.stdout, /is deleted\./);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("launcher gives a clear error when the platform binary package is missing", () => {
  const currentPkg = `twinpatch-${process.platform}-${process.arch}`;
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "twinpatch-npm-missing-"));
  try {
    const launcher = path.join(tmp, "bin/twinpatch.js");
    fs.mkdirSync(path.dirname(launcher), { recursive: true });
    fs.copyFileSync(path.join(npmDir, "twinpatch/bin/twinpatch.js"), launcher);

    const run = spawnSync(process.execPath, [launcher, "--version"], {
      encoding: "utf8",
    });
    assert.equal(run.status, 1);
    assert.match(run.stderr, new RegExp(currentPkg));
    assert.match(run.stderr, /--no-optional/);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("release workflow uses least-privilege permissions, draft release, and npm approval gate", () => {
  const workflow = fs.readFileSync(
    path.join(repoDir, ".github/workflows/release.yml"),
    "utf8"
  );
  const top = workflow.split("\njobs:\n")[0];
  assert.match(top, /^permissions:\n  contents: read$/m, "top-level permissions must be read-only");
  assert.doesNotMatch(top, /contents:\s*write/, "top-level permissions must not grant contents: write");

  const releaseJob = workflow.split("\n  release:\n")[1].split("\n  publish-npm:\n")[0];
  assert.match(releaseJob, /^    permissions:\n      contents: write$/m, "release job must grant contents: write");
  assert.match(releaseJob, /gh release create[\s\S]*--draft/, "GitHub Release must be created as a draft");

  const npmJob = workflow.split("\n  publish-npm:\n")[1];
  assert.doesNotMatch(npmJob, /id-token/, "publish-npm must not request unused id-token permission");
  assert.match(npmJob, /^    permissions:\n      contents: read$/m, "publish-npm must keep contents: read");
  assert.match(npmJob, /^    environment:\s*\S+/m, "publish-npm must require a GitHub Environment approval gate");
});

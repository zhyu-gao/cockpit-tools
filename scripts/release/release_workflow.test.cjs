const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const crypto = require("node:crypto");
const { spawnSync } = require("node:child_process");
const test = require("node:test");

const workflowPath = path.join(__dirname, "..", "..", ".github", "workflows", "release.yml");
const workflow = fs.readFileSync(workflowPath, "utf8");
const repoRoot = path.resolve(__dirname, "../..");
const bash = process.platform === "win32"
  ? path.join(process.env.ProgramFiles, "Git", "bin", "bash.exe")
  : "bash";

function jobBody(name, nextName) {
  const startMarker = `  ${name}:`;
  const start = workflow.indexOf(startMarker);
  assert.notEqual(start, -1, `missing ${name} job`);
  const end = nextName ? workflow.indexOf(`  ${nextName}:`, start + startMarker.length) : workflow.length;
  assert.notEqual(end, -1, `missing ${nextName} job`);
  return workflow.slice(start, end);
}

function shellScripts(job) {
  return [...job.matchAll(/        run: \|\r?\n((?:          .*\r?\n|\r?\n)+)/g)]
    .map((match) => match[1].replace(/^          /gm, "").replace(/\r/g, ""));
}

test("package release waits for the Windows x64 build before publishing", () => {
  const prepare = jobBody("prepare-release", "publish-first");
  const first = jobBody("publish-first", "prepare-macos");
  const finalize = jobBody("finalize-legacy-latest", "publish-release");
  const publish = jobBody("publish-release", "update-homebrew-cask");
  assert.match(prepare, /gh release create "\$\{TAG\}" --draft/);
  assert.match(prepare, /staged_release\.cjs prepare/);
  assert.match(prepare, /previous-updaters\//);
  assert.match(first, /if: \$\{\{ false \}\}/);
  assert.match(first, /staged_release\.cjs publish/);
  assert.match(finalize, /      - prepare-release/);
  assert.match(finalize, /      - build-windows/);
  assert.doesNotMatch(finalize, /      - publish-first/);
  assert.match(finalize, /SHA256SUMS\.txt/);
  assert.match(publish, /gh release edit "\$\{TAG\}" --draft=false/);
  for (const name of ["build-windows"]) {
    assert.ok(finalize.includes("      - " + name));
  }
  for (const name of ["build-macos-aarch64", "build-macos-x86_64", "build-macos-universal", "build-linux", "build-linux-cli"]) {
    assert.doesNotMatch(finalize, new RegExp(`      - ${name}`));
  }
});

test("the formal release workflow publishes Windows x64 only", () => {
  const windows = jobBody("build-windows", "build-macos-aarch64");
  const finalize = jobBody("finalize-legacy-latest", "publish-release");
  const publish = jobBody("publish-release", "update-homebrew-cask");

  assert.match(windows, /arch: x64[\s\S]*bundles: msi,nsis/);
  assert.match(windows, /tauri\.ci\.conf\.json/);
  assert.doesNotMatch(windows, /TAURI_SIGNING_PRIVATE_KEY/);
  assert.match(windows, /Build and upload Windows updater manifests[\s\S]*if: \$\{\{ false \}\}/);
  assert.doesNotMatch(windows, /arch: arm64|windows-11-arm/);
  const nextJobs = {
    "prepare-macos": "prepare-frontend",
    "build-macos-aarch64": "build-macos-x86_64",
    "build-macos-x86_64": "build-macos-universal",
    "build-macos-universal": "build-linux",
    "build-linux": "build-linux-cli",
    "build-linux-cli": "finalize-legacy-latest",
    "cleanup-macos": "update-homebrew-cask",
    "update-homebrew-cask": null,
  };
  for (const job of Object.keys(nextJobs)) {
    const body = jobBody(job, nextJobs[job]);
    assert.match(body, /if: \$\{\{ false \}\}/);
  }
  assert.match(finalize, /SHA256SUMS\.txt/);
  assert.match(publish, /_x64_en-US\.msi/);
  assert.match(publish, /_x64-setup\.exe/);
  assert.doesNotMatch(publish, /darwin|linux|windows-aarch64/);
});

test("Windows package publication and Homebrew remain ordered", () => {
  const publish = jobBody("publish-release", "update-homebrew-cask");
  const homebrew = jobBody("update-homebrew-cask");

  assert.match(publish, /Publish Windows package release/);
  assert.match(publish, /gh release edit/);
  assert.match(homebrew, /needs:[\s\S]*publish-release/);
});

test("every release upload uses the staged release ID and retry helper", () => {
  assert.doesNotMatch(workflow, /gh release upload/);
  for (const [job, next] of [
    ["build-windows", "build-macos-aarch64"],
    ["build-macos-aarch64", "build-macos-x86_64"],
    ["build-macos-x86_64", "build-macos-universal"],
    ["build-macos-universal", "build-linux"],
    ["build-linux", "build-linux-cli"],
    ["build-linux-cli", "finalize-legacy-latest"],
    ["finalize-legacy-latest", "publish-release"],
  ]) {
    const body = jobBody(job, next);
    assert.match(body, /actions\/checkout@v4/);
    assert.match(body, /actions\/setup-node@v4/);
    assert.match(body, /STAGED_RELEASE_ID: .*needs.prepare-release.outputs.release_id/);
    assert.match(body, /node scripts\/release\/upload_release_assets\.cjs/);
  }
});

test("macOS release builds use the wrapper that cleans temporary DMG mounts", () => {
  for (const [job, next, target] of [
    ["build-macos-aarch64", "build-macos-x86_64", "aarch64-apple-darwin"],
    ["build-macos-x86_64", "build-macos-universal", "x86_64-apple-darwin"],
  ]) {
    assert.ok(jobBody(job, next).includes(`node scripts/tauri.cjs build --ci --target ${target}`));
  }
  assert.match(jobBody("build-macos-universal", "build-linux"), /node scripts\/tauri.cjs bundle --ci --target universal-apple-darwin/);
});

test("all macOS release assets pass signing and notarization before staging and upload", () => {
  for (const [job, next] of [
    ["build-macos-aarch64", "build-macos-x86_64"],
    ["build-macos-x86_64", "build-macos-universal"],
    ["build-macos-universal", "build-linux"],
  ]) {
    const body = jobBody(job, next);
    const prepare = body.indexOf('macos-signing.cjs prepare');
    const build = body.search(/node scripts\/tauri.cjs (build|bundle)/);
    const dmg = body.indexOf('inject-dmg-readme.cjs');
    const verify = body.indexOf('macos-signing.cjs finalize');
    const stage = body.indexOf('stage_release_assets.cjs');
    const upload = body.indexOf('upload_release_assets.cjs');
    assert.ok(prepare >= 0 && prepare < build && build < dmg && dmg < verify && verify < stage && stage < upload, job);
    assert.match(body, /if: always\(\)\s+run: node scripts\/release\/macos-signing.cjs cleanup/);
    for (const name of ['APPLE_CERTIFICATE', 'APPLE_CERTIFICATE_PASSWORD', 'APPLE_SIGNING_IDENTITY', 'APPLE_ID', 'APPLE_PASSWORD', 'APPLE_TEAM_ID']) {
      assert.ok(body.includes(`secrets.${name}`), `${job}: missing ${name}`);
    }
  }
  assert.doesNotMatch(jobBody('build-windows', 'build-macos-aarch64'), /APPLE_PASSWORD/);
  assert.doesNotMatch(jobBody('build-linux', 'finalize-legacy-latest'), /APPLE_PASSWORD/);
});

test("Universal consumes this run's verified thin inputs and does not recompile", () => {
  const universal = jobBody("build-macos-universal", "build-linux");
  assert.match(universal, /needs:\s+- prepare-release\s+- build-macos-aarch64\s+- build-macos-x86_64/);
  assert.match(universal, /macos-universal.cjs --mode merge/);
  assert.doesNotMatch(universal, /tauri\.cjs build|npx tauri build|setup-go|host-build-cache/);
  for (const [job, next, name, target] of [
    ["build-macos-aarch64", "build-macos-x86_64", "aarch64", "aarch64-apple-darwin"],
    ["build-macos-x86_64", "build-macos-universal", "x86_64", "x86_64-apple-darwin"],
  ]) {
    const producer = jobBody(job, next);
    assert.match(producer, /macos-universal.cjs --mode stage/);
    assert.ok(producer.includes(`name: universal-inputs-${name}`));
    assert.ok(universal.includes(`name: universal-inputs-${name}`));
    assert.ok(universal.includes(`path: universal-inputs/${target}`));
    assert.match(producer, /if-no-files-found: error/);
  }
});

test("trusted main CI uses the Windows x64 cache target", () => {
  const ci = fs.readFileSync(path.join(__dirname, "../../.github/workflows/build-matrix.yml"), "utf8");
  const cache = fs.readFileSync(path.join(__dirname, "../../.github/actions/host-build-cache/action.yml"), "utf8");
  assert.match(ci, /push:\s+branches:[\s\S]*?- "main"/);
  assert.ok(ci.includes("cancel-in-progress: ${{ github.ref != 'refs/heads/main' }}"),
    "main builds need their post-job cache save, PR builds may be superseded");
  assert.match(ci, /uses: \.\/.github\/actions\/host-build-cache\s+with:\s+target: \$\{\{ matrix.cache_target \}\}/);
  assert.match(ci, /cache_target: "windows"/);
  assert.doesNotMatch(ci, /cache_target: "(?:windows-aarch64|macos-aarch64|macos-x86_64|linux-x86_64|linux-aarch64)"/);
  assert.match(cache, /shared-key: host-release-v2-\$\{\{ inputs.target \}\}/);
  assert.match(cache, /workspaces: "\. -> target"/);
  assert.match(cache, /cache-workspace-crates: "false"/);
  assert.match(cache, /save-if: .*github.event_name != 'pull_request'.*refs\/heads\/main/);
  assert.match(cache, /if: runner.os != 'macOS'/);
  assert.doesNotMatch(workflow, /Library\/Caches\/tauri|uses: swatinem\/rust-cache/);
});

test("finalizes Windows x64 packages and checksums from one download", {
  skip: process.platform === "win32",
}, (context) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "cockpit-release-finalize-"));
  context.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  const fixtures = path.join(directory, "draft");
  fs.mkdirSync(fixtures);
  const installers = [
    "Cockpit.Tools_1.2.3_x64_en-US.msi", "Cockpit.Tools_1.2.3_x64-setup.exe",
  ];
  for (const installer of installers) {
    fs.writeFileSync(path.join(fixtures, installer), "installer");
  }
  fs.writeFileSync(path.join(fixtures, "SHA256SUMS.txt"), "stale checksum");

  const scripts = shellScripts(jobBody("finalize-legacy-latest", "publish-release"));
  const fakeCommands = [
    'gh() { test "$1 $2" = "release download" || return 99; echo "DOWNLOAD"; cp draft/* release-assets/; }',
    'node() { if [[ "$1" == scripts/release/upload_release_assets.cjs ]]; then echo "UPLOAD $*"; else "$NODE_BIN" "$REPO_ROOT/$1" "${@:2}"; fi; }',
  ];
  const run = () => spawnSync(bash, ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", [...fakeCommands, ...scripts].join("\n")], {
    cwd: directory,
    encoding: "utf8",
    env: { ...process.env, NODE_BIN: process.execPath, REPO_ROOT: repoRoot, VERSION: "1.2.3", GITHUB_REPOSITORY: "example/cockpit-tools" },
  });
  const good = run();
  assert.ifError(good.error);
  assert.equal(good.status, 0, good.stderr);
  assert.equal(good.stdout.match(/^DOWNLOAD$/gm)?.length, 1);
  assert.match(good.stdout, /UPLOAD .* v1\.2\.3 SHA256SUMS\.txt/);
  const lines = fs.readFileSync(path.join(directory, "SHA256SUMS.txt"), "utf8").trim().split("\n");
  for (const installer of installers) {
    assert.ok(lines.includes(
      crypto.createHash("sha256").update("installer").digest("hex") + "  " + installer,
    ));
  }
  assert.equal(lines.length, installers.length);
});

test("validates packaged Windows artifacts from the flat merged download layout", {
  skip: process.platform === "win32",
}, (context) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "cockpit-release-validate-"));
  context.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  const body = jobBody("validate-release-artifacts", null);
  assert.match(body, /pattern: release-windows-\*/);
  assert.doesNotMatch(body, /pattern: release-\*/);

  // Simulate actions/download-artifact with merge-multiple: true: artifact zip root
  // contents (the contents of release-assets) land directly under validation-workspace.
  const downloaded = path.join(directory, "validation-workspace");
  fs.mkdirSync(downloaded);
  const installers = [
    "Cockpit.Tools_1.2.3_x64_en-US.msi",
    "Cockpit.Tools_1.2.3_x64-setup.exe",
    "Cockpit.Tools_1.2.3_x64-portable.zip",
  ];
  for (const installer of installers) {
    fs.writeFileSync(path.join(downloaded, installer), "installer");
  }

  const scripts = shellScripts(body);
  assert.equal(scripts.length, 3);
  const run = (env = {}) => scripts.map((script) => spawnSync(bash, ["--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script], {
    cwd: directory,
    encoding: "utf8",
    env: { ...process.env, VERSION: "1.2.3", JOB_STATUS: "success", GITHUB_STEP_SUMMARY: path.join(directory, "summary.md"), ...env },
  }));

  const good = run();
  for (const result of good) {
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
  }
  const lines = fs.readFileSync(path.join(directory, "SHA256SUMS.txt"), "utf8").trim().split("\n");
  assert.equal(lines.length, installers.length);
  assert.ok(fs.readFileSync(path.join(directory, "summary.md"), "utf8").includes("| Validation bundle | ✅ Uploaded |"));

  // Missing installers must fail validation but still produce a summary with exit code 0.
  fs.rmSync(directory, { recursive: true, force: true });
  fs.mkdirSync(downloaded, { recursive: true });
  fs.writeFileSync(path.join(downloaded, "Cockpit.Tools_1.2.3_x64-setup.exe"), "installer");
  const bad = run({ JOB_STATUS: "failure" });
  assert.notEqual(bad[0].status, 0);
  assert.equal(bad[2].status, 0, bad[2].stderr);
  assert.ok(fs.readFileSync(path.join(directory, "summary.md"), "utf8").includes("| Validation bundle | ❌ Incomplete |"));
});

test("retrying the final package publication republishes only Windows assets", () => {
  const scripts = shellScripts(jobBody("publish-release", "update-homebrew-cask"));
  assert.equal(scripts.length, 1);
  assert.match(scripts[0], /gh release edit/);
  for (const asset of ["_x64_en-US\\.msi", "_x64-setup\\.exe", "_x64-portable\\.zip", "SHA256SUMS\\.txt"]) {
    assert.match(scripts[0], new RegExp(asset));
  }
  assert.doesNotMatch(scripts[0], /darwin|linux|windows-aarch64/);
});

test("Linux AppImage builds exclude host-graphics libwayland libraries", () => {
  const linux = jobBody("build-linux", "build-linux-cli");
  assert.match(linux, /LINUXDEPLOY_EXCLUDED_LIBRARIES: libwayland-\*/);
  assert.match(linux, /npx tauri build --ci --config src-tauri\/tauri\.prebuilt-frontend\.conf\.json/);

  const packageJson = JSON.parse(
    fs.readFileSync(path.join(repoRoot, "package.json"), "utf8"),
  );
  const cliVersion = packageJson.devDependencies["@tauri-apps/cli"];
  const [major, minor] = String(cliVersion).replace(/^\^/, "").split(".").map(Number);
  assert.ok(
    major > 2 || (major === 2 && minor >= 12),
    `@tauri-apps/cli ${cliVersion} is too old to honor LINUXDEPLOY_EXCLUDED_LIBRARIES`,
  );
});

test('local macOS inputs are checked before Apple credentials; normal builds retain the remote path', () => {
  const prepare = jobBody('prepare-macos', 'prepare-frontend');
  assert.match(prepare, /mac_draft: .*steps.mac_transfer.outputs.mac_draft/);
  assert.match(prepare, /id: mac_transfer\s+if: github.event_name == 'push'/);
  for (const [job, next, arch] of [
    ['build-macos-aarch64', 'build-macos-x86_64', 'aarch64'],
    ['build-macos-x86_64', 'build-macos-universal', 'x86_64'],
  ]) {
    const body = jobBody(job, next);
    assert.match(body, /MAC_DRAFT: .*needs.prepare-macos.outputs.mac_draft/);
    assert.match(body, /if: env.MAC_DRAFT == ''\s+uses: .*macos-release-cache/);
    const verify = body.indexOf('macos-transfer.cjs receive ' + arch + '-apple-darwin');
    assert.ok(verify > 0 && verify < body.indexOf('APPLE_CERTIFICATE:'));
    assert.match(body, /if \[\[ -n "\$MAC_DRAFT" \]\]; then\s+COCKPIT_PREBUILT_MAC_CLI=1 node scripts\/tauri.cjs bundle .*\s+else\s+node scripts\/tauri.cjs build /);
  }
  assert.doesNotMatch(jobBody('build-windows', 'build-macos-aarch64'), /MAC_DRAFT/);
  assert.doesNotMatch(jobBody('build-linux', 'finalize-legacy-latest'), /MAC_DRAFT/);
  assert.match(jobBody('cleanup-macos', 'update-homebrew-cask'), /needs: \[prepare-macos, publish-release\][\s\S]+macos-transfer\.cjs cleanup/);
  assert.doesNotMatch(jobBody('update-homebrew-cask'), /needs:.*cleanup-macos/);
});

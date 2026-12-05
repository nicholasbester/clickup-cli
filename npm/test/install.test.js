"use strict";

// Unit tests for npm/install.js helpers and npm/write-checksums.js.
// Run with: node --test npm/test/install.test.js
// No network: only the pure checksum and platform helpers are exercised.

const test = require("node:test");
const assert = require("node:assert");
const crypto = require("crypto");
const fs = require("fs");
const os = require("os");
const path = require("path");
const { execFileSync } = require("child_process");

const {
  ASSETS,
  PLATFORM_MAP,
  getPlatformKey,
  isMusl,
  loadChecksums,
  parseSha256Sums,
  verifySha256,
} = require("../install.js");

const archive = Buffer.from("pretend tarball bytes");
const digest = crypto.createHash("sha256").update(archive).digest("hex");
const checksums = { "clickup-linux-x86_64.tar.gz": digest };

function tmpdir() {
  return fs.mkdtempSync(path.join(os.tmpdir(), "clickup-npm-test-"));
}

// ── SHA256SUMS parsing ──────────────────────────────────────────────────────

test("parseSha256Sums reads text and binary mode lines, CRLF too", () => {
  const sums = [
    `${"A".repeat(64)}  clickup-macos-arm64.tar.gz`,
    `${digest} *clickup-linux-x86_64.tar.gz`,
    "garbage line",
    "",
  ].join("\r\n");
  assert.deepStrictEqual(parseSha256Sums(sums), {
    "clickup-macos-arm64.tar.gz": "a".repeat(64),
    "clickup-linux-x86_64.tar.gz": digest,
  });
});

test("ASSETS lists every platform archive", () => {
  assert.strictEqual(ASSETS.length, Object.keys(PLATFORM_MAP).length);
  assert.ok(ASSETS.includes("clickup-windows-x86_64.zip"));
  assert.ok(ASSETS.includes("clickup-linux-x86_64-musl.tar.gz"));
});

// ── verification against checksums.json ─────────────────────────────────────

test("verifySha256 accepts a matching archive", () => {
  verifySha256(archive, checksums, "clickup-linux-x86_64.tar.gz");
});

test("verifySha256 rejects a tampered archive", () => {
  assert.throws(
    () => verifySha256(Buffer.from("tampered"), checksums, "clickup-linux-x86_64.tar.gz"),
    /checksum mismatch/
  );
});

test("verifySha256 fails closed on a missing or malformed entry", () => {
  assert.throws(() => verifySha256(archive, checksums, "clickup-linux-arm64.tar.gz"), /no valid entry/);
  assert.throws(() => verifySha256(archive, {}, "clickup-linux-x86_64.tar.gz"), /no valid entry/);
  assert.throws(
    () => verifySha256(archive, { "clickup-linux-x86_64.tar.gz": "abc" }, "clickup-linux-x86_64.tar.gz"),
    /no valid entry/
  );
  // Inherited properties don't count as entries.
  assert.throws(() => verifySha256(archive, checksums, "constructor"), /no valid entry/);
});

test("loadChecksums fails closed when the file is missing or not an object", () => {
  const dir = tmpdir();
  assert.throws(() => loadChecksums(path.join(dir, "nope.json")), /checksums\.json/);
  fs.writeFileSync(path.join(dir, "bad.json"), "[1,2]");
  assert.throws(() => loadChecksums(path.join(dir, "bad.json")), /not an object/);
  fs.writeFileSync(path.join(dir, "ok.json"), JSON.stringify(checksums));
  assert.deepStrictEqual(loadChecksums(path.join(dir, "ok.json")), checksums);
});

// ── write-checksums.js ──────────────────────────────────────────────────────

const writer = path.join(__dirname, "..", "write-checksums.js");

test("write-checksums writes every asset from SHA256SUMS", () => {
  const dir = tmpdir();
  const sums = ASSETS.map((a, i) => `${String(i).repeat(64).slice(0, 64)}  ${a}`).join("\n") + "\n";
  fs.writeFileSync(path.join(dir, "SHA256SUMS"), sums);
  execFileSync(process.execPath, [writer, path.join(dir, "SHA256SUMS"), path.join(dir, "c.json")]);
  const out = JSON.parse(fs.readFileSync(path.join(dir, "c.json"), "utf8"));
  assert.deepStrictEqual(Object.keys(out).sort(), [...ASSETS].sort());
});

test("write-checksums refuses a SHA256SUMS missing an asset", () => {
  const dir = tmpdir();
  fs.writeFileSync(path.join(dir, "SHA256SUMS"), `${digest}  clickup-linux-x86_64.tar.gz\n`);
  assert.throws(() =>
    execFileSync(process.execPath, [writer, path.join(dir, "SHA256SUMS"), path.join(dir, "c.json")], {
      stdio: "pipe",
    })
  );
  assert.ok(!fs.existsSync(path.join(dir, "c.json")));
});

// ── musl detection and platform selection ───────────────────────────────────

const glibcReport = () => ({ header: { glibcVersionRuntime: "2.36" } });
const muslReport = () => ({ header: {} });
const throwing = () => {
  throw new Error("no report");
};
const muslLib = () => ["ld-musl-x86_64.so.1", "libc.musl-x86_64.so.1"];
const glibcLib = () => ["x86_64-linux-gnu"];

test("isMusl uses the report when it is available", () => {
  assert.strictEqual(isMusl({ platform: "linux", getReport: muslReport, readdir: glibcLib }), true);
  assert.strictEqual(isMusl({ platform: "linux", getReport: glibcReport, readdir: muslLib }), false);
});

test("isMusl falls back to the musl loader when the report fails", () => {
  assert.strictEqual(isMusl({ platform: "linux", getReport: throwing, readdir: muslLib }), true);
  assert.strictEqual(isMusl({ platform: "linux", getReport: throwing, readdir: glibcLib }), false);
  assert.strictEqual(isMusl({ platform: "linux", getReport: () => null, readdir: muslLib }), true);
  assert.strictEqual(
    isMusl({ platform: "linux", getReport: throwing, readdir: () => { throw new Error("x"); } }),
    false
  );
});

test("isMusl is false off Linux", () => {
  assert.strictEqual(isMusl({ platform: "darwin", getReport: muslReport, readdir: muslLib }), false);
});

test("getPlatformKey picks the musl build on x86_64 musl", () => {
  const env = { platform: "linux", arch: "x64", getReport: muslReport };
  assert.strictEqual(getPlatformKey(env, () => assert.fail("no warning expected")), "linux-x64-musl");
  assert.strictEqual(PLATFORM_MAP["linux-x64-musl"], "clickup-linux-x86_64-musl");
});

test("getPlatformKey keeps the glibc build on arm64 musl, with a warning", () => {
  const warnings = [];
  const env = { platform: "linux", arch: "arm64", getReport: muslReport };
  assert.strictEqual(getPlatformKey(env, (m) => warnings.push(m)), "linux-arm64");
  assert.strictEqual(warnings.length, 1);
  assert.match(warnings[0], /gcompat/);
});

test("getPlatformKey on glibc and other platforms", () => {
  assert.strictEqual(getPlatformKey({ platform: "linux", arch: "x64", getReport: glibcReport }), "linux-x64");
  assert.strictEqual(getPlatformKey({ platform: "darwin", arch: "arm64" }), "darwin-arm64");
  assert.strictEqual(getPlatformKey({ platform: "win32", arch: "x64" }), "win32-x64");
});

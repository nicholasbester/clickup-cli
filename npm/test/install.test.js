"use strict";

// Unit tests for npm/install.js helpers. Run with: node --test npm/test/
// No network: only the pure checksum and platform helpers are exercised.

const test = require("node:test");
const assert = require("node:assert");
const crypto = require("crypto");

const {
  expectedSha256,
  verifySha256,
  getPlatformKey,
  PLATFORM_MAP,
} = require("../install.js");

const archive = Buffer.from("pretend tarball bytes");
const digest = crypto.createHash("sha256").update(archive).digest("hex");
const sums = [
  `${"a".repeat(64)}  clickup-macos-arm64.tar.gz`,
  `${digest}  clickup-linux-x86_64.tar.gz`,
  `${"b".repeat(64)} *clickup-windows-x86_64.zip`,
  "",
].join("\n");

test("expectedSha256 finds the exact asset name", () => {
  assert.strictEqual(expectedSha256(sums, "clickup-linux-x86_64.tar.gz"), digest);
  assert.strictEqual(expectedSha256(sums, "clickup-windows-x86_64.zip"), "b".repeat(64));
});

test("expectedSha256 does not match a prefix or suffix of another name", () => {
  assert.strictEqual(expectedSha256(sums, "clickup-linux-x86_64"), null);
  assert.strictEqual(expectedSha256(sums, "linux-x86_64.tar.gz"), null);
  assert.strictEqual(expectedSha256(sums, "clickup-linux-x86_64-musl.tar.gz"), null);
});

test("expectedSha256 handles CRLF line endings", () => {
  assert.strictEqual(
    expectedSha256(sums.replace(/\n/g, "\r\n"), "clickup-linux-x86_64.tar.gz"),
    digest
  );
});

test("verifySha256 accepts a matching archive", () => {
  verifySha256(archive, sums, "clickup-linux-x86_64.tar.gz");
});

test("verifySha256 rejects a tampered archive", () => {
  assert.throws(
    () => verifySha256(Buffer.from("tampered"), sums, "clickup-linux-x86_64.tar.gz"),
    /checksum mismatch/
  );
});

test("verifySha256 fails closed when the asset is not listed", () => {
  assert.throws(
    () => verifySha256(archive, sums, "clickup-linux-arm64.tar.gz"),
    /no entry/
  );
  assert.throws(() => verifySha256(archive, "", "clickup-linux-x86_64.tar.gz"), /no entry/);
  assert.throws(
    () => verifySha256(archive, "<html>Not Found</html>", "clickup-linux-x86_64.tar.gz"),
    /no entry/
  );
});

test("the musl build is mapped, and the current platform resolves", () => {
  assert.strictEqual(PLATFORM_MAP["linux-x64-musl"], "clickup-linux-x86_64-musl");
  const key = getPlatformKey();
  assert.ok(key.startsWith(`${process.platform}-${process.arch}`));
  if (process.platform !== "linux") {
    assert.ok(!key.endsWith("-musl"));
  }
});

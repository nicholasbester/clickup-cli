#!/usr/bin/env node
"use strict";

// Release-time helper (not shipped): turn a release's SHA256SUMS into the
// checksums.json that npm/install.js verifies against.
//
//   node npm/write-checksums.js <SHA256SUMS> <out checksums.json>
//
// Fails unless SHA256SUMS lists every archive the installer can download,
// so a package is never published that can't verify one of its platforms.

const fs = require("fs");
const { ASSETS, parseSha256Sums } = require("./install.js");

function main(argv) {
  const [sumsFile, outFile] = argv;
  if (!sumsFile || !outFile) {
    console.error("usage: write-checksums.js <SHA256SUMS> <checksums.json>");
    process.exit(2);
  }
  const all = parseSha256Sums(fs.readFileSync(sumsFile, "utf8"));
  const missing = ASSETS.filter((a) => !all[a]);
  if (missing.length) {
    console.error(`SHA256SUMS is missing: ${missing.join(", ")}`);
    process.exit(1);
  }
  const out = {};
  for (const a of ASSETS) out[a] = all[a];
  fs.writeFileSync(outFile, JSON.stringify(out, null, 2) + "\n");
}

main(process.argv.slice(2));

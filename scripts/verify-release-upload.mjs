#!/usr/bin/env node
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { lstat, readFile, readdir } from 'node:fs/promises';
import path from 'node:path';

async function verify(staging, metadata) {
  const uploaded = JSON.parse(await readFile(metadata, 'utf8'));
  if (!Array.isArray(uploaded)) throw new Error('Uploaded assets must be an array');
  const entries = await readdir(staging, { withFileTypes: true });
  const staged = new Map();
  for (const entry of entries) {
    if (!entry.isFile()) throw new Error(`Staging must contain only regular files: ${entry.name}`);
    const file = path.join(staging, entry.name);
    const stat = await lstat(file);
    if (!stat.isFile() || !stat.size) throw new Error(`Staged file must be nonempty: ${entry.name}`);
    const hash = createHash('sha256');
    for await (const chunk of createReadStream(file)) hash.update(chunk);
    staged.set(entry.name, { size: stat.size, digest: `sha256:${hash.digest('hex')}` });
  }
  for (const name of ['latest.json', 'SHA256SUMS']) {
    if (!staged.has(name)) throw new Error(`Missing staged file: ${name}`);
  }
  const seen = new Set();
  for (const asset of uploaded) {
    if (!asset || typeof asset !== 'object' || Array.isArray(asset) || typeof asset.name !== 'string' || !asset.name.trim()) throw new Error('Invalid uploaded asset name');
    if (seen.has(asset.name)) throw new Error(`Duplicate uploaded asset: ${asset.name}`);
    seen.add(asset.name);
    const expected = staged.get(asset.name);
    if (!expected) throw new Error(`Unexpected uploaded asset: ${asset.name}`);
    if (asset.state !== 'uploaded') throw new Error(`Upload incomplete: ${asset.name}`);
    if (!Number.isSafeInteger(asset.size) || asset.size <= 0 || asset.size !== expected.size) throw new Error(`Size mismatch: ${asset.name}`);
    if (typeof asset.digest !== 'string' || !/^sha256:[0-9a-f]{64}$/.test(asset.digest) || asset.digest !== expected.digest) throw new Error(`Digest mismatch: ${asset.name}`);
  }
  for (const name of staged.keys()) if (!seen.has(name)) throw new Error(`Missing uploaded asset: ${name}`);
  console.log(`Verified ${seen.size} uploaded release assets`);
}

if (process.argv.length !== 4) {
  console.error('Usage: node scripts/verify-release-upload.mjs <staging-dir> <uploaded-assets.json>');
  process.exitCode = 1;
} else {
  verify(...process.argv.slice(2)).catch(error => { console.error(error.message); process.exitCode = 1; });
}

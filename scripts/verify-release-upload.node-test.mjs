import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFile } from 'node:child_process';
import { mkdtemp, mkdir, rm, symlink, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { fileURLToPath } from 'node:url';

const exec = promisify(execFile);
const script = fileURLToPath(new URL('./verify-release-upload.mjs', import.meta.url));
async function fixture(t) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'release-upload-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const staging = path.join(root, 'staging');
  const metadata = path.join(root, 'uploaded.json');
  await mkdir(staging);
  const assets = [];
  for (const [name, content] of Object.entries({ 'latest.json': '{}', SHA256SUMS: 'sums', 'app.exe': 'payload' })) {
    await writeFile(path.join(staging, name), content);
    assets.push({ name, state: 'uploaded', size: Buffer.byteLength(content), digest: `sha256:${createHash('sha256').update(content).digest('hex')}` });
  }
  return { staging, metadata, assets };
}
async function run(f, data = f.assets) {
  await writeFile(f.metadata, JSON.stringify(data));
  return exec(process.execPath, [script, f.staging, f.metadata]);
}

test('accepts exactly matching complete uploads', async t => {
  const f = await fixture(t);
  assert.match((await run(f)).stdout, /Verified 3/);
});

test('rejects missing, extra, duplicate, renamed and invalid names', async t => {
  const f = await fixture(t);
  for (const data of [f.assets.slice(1), [...f.assets, { ...f.assets[0], name: 'extra' }], [...f.assets, f.assets[0]], [{ ...f.assets[0], name: 'renamed' }, ...f.assets.slice(1)], [{ ...f.assets[0], name: ' ' }, ...f.assets.slice(1)]]) {
    await assert.rejects(run(f, data));
  }
});

test('rejects incomplete uploads and wrong or malformed sizes and digests', async t => {
  const f = await fixture(t);
  for (const change of [{ state: 'new' }, { size: 0 }, { size: 999 }, { size: '2' }, { digest: null }, { digest: 'sha256:' + '0'.repeat(64) }, { digest: 'sha1:' + '0'.repeat(64) }]) {
    await assert.rejects(run(f, [{ ...f.assets[0], ...change }, ...f.assets.slice(1)]));
  }
});

test('rejects malformed metadata and non-flat or empty staging', async t => {
  const f = await fixture(t);
  await assert.rejects(run(f, {}));
  await writeFile(f.metadata, '{');
  await assert.rejects(exec(process.execPath, [script, f.staging, f.metadata]));
  await mkdir(path.join(f.staging, 'nested'));
  await assert.rejects(run(f));
  await rm(path.join(f.staging, 'nested'), { recursive: true });
  await symlink('app.exe', path.join(f.staging, 'link'));
  await assert.rejects(run(f));
  await rm(path.join(f.staging, 'link'));
  await writeFile(path.join(f.staging, 'app.exe'), '');
  await assert.rejects(run(f));
  await rm(path.join(f.staging, 'latest.json'));
  await assert.rejects(run(f));
});

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFile } from 'node:child_process';
import { mkdtemp, mkdir, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { fileURLToPath } from 'node:url';

const exec = promisify(execFile);
const script = fileURLToPath(new URL('./prepare-release-assets.mjs', import.meta.url));
const assets = {
  '900notes-macos/macos/bundle/macos/900 Notes.app.tar.gz': 'mac updater',
  '900notes-macos/macos/bundle/dmg/900 Notes.dmg': 'dmg',
  '900notes-windows/windows/bundle/nsis/900 Notes_1.2.3_x64-setup.exe': 'exe',
  '900notes-windows/windows/bundle/msi/900 Notes_1.2.3_x64_en-US.msi': 'msi',
  '900notes-linux/linux/bundle/appimage/900 Notes_1.2.3_amd64.AppImage': 'appimage',
  '900notes-linux/linux/bundle/deb/900notes_1.2.3_amd64.deb': 'deb',
  '900notes-linux/linux/bundle/rpm/900notes-1.2.3.x86_64.rpm': 'rpm',
};
const payloads = Object.keys(assets).filter(name => /(?:\.app\.tar\.gz|-setup\.exe|\.AppImage)$/.test(name));
async function fixture(t) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'release-assets-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  for (const [name, content] of Object.entries(assets)) {
    const file = path.join(root, 'artifacts', name);
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, content);
  }
  for (const name of payloads) await writeFile(path.join(root, 'artifacts', `${name}.sig`), 'c2lnbmF0dXJl\n');
  return { root, artifacts: path.join(root, 'artifacts'), output: path.join(root, 'out') };
}
async function run(f) { return exec(process.execPath, [script, f.artifacts, 'owner/repo', 'v1.2.3', f.output]); }
async function failsWithoutOutput(f, pattern) {
  await assert.rejects(run(f), pattern);
  await assert.rejects(readdir(f.output), { code: 'ENOENT' });
}

test('stages updater payloads, installers, signatures, manifest and checksums', async t => {
  const f = await fixture(t);
  await run(f);
  const names = await readdir(f.output);
  assert.equal(names.length, 12);
  const latest = JSON.parse(await readFile(path.join(f.output, 'latest.json'), 'utf8'));
  assert.equal(latest.version, '1.2.3');
  assert.equal(latest.notes, '900Notes 1.2.3');
  assert.deepEqual(Object.keys(latest.platforms), ['darwin-aarch64', 'windows-x86_64', 'linux-x86_64']);
  for (const [i, platform] of Object.values(latest.platforms).entries()) {
    assert.equal(platform.signature, 'c2lnbmF0dXJl');
    const stagedName = path.basename(payloads[i]).replace(/[^A-Za-z0-9._-]/g, '-');
    assert.equal(platform.url, `https://github.com/owner/repo/releases/download/v1.2.3/${stagedName}`);
    assert.equal((await readFile(path.join(f.output, `${stagedName}.sig`), 'utf8')).trim(), platform.signature);
  }
  const sums = (await readFile(path.join(f.output, 'SHA256SUMS'), 'utf8')).trimEnd().split('\n');
  assert.equal(sums.length, names.length - 1);
  for (const line of sums) {
    const [, hash, name] = line.match(/^([a-f0-9]{64})  (.+)$/);
    assert.equal(hash, createHash('sha256').update(await readFile(path.join(f.output, name))).digest('hex'));
  }
});

test('rejects missing and empty required installers', async t => {
  for (const empty of [false, true]) {
    const f = await fixture(t);
    const file = path.join(f.artifacts, Object.keys(assets).find(name => name.endsWith('.rpm')));
    if (empty) await writeFile(file, ''); else await rm(file);
    await failsWithoutOutput(f, /(?:exactly one|nonempty)/);
  }
});

test('rejects missing, empty, multiline, and invalid signatures', async t => {
  for (const content of [null, '', 'abc\ndef', 'not-base64!']) {
    const f = await fixture(t);
    const file = path.join(f.artifacts, `${payloads[0]}.sig`);
    if (content === null) await rm(file); else await writeFile(file, content);
    await failsWithoutOutput(f, /(?:ENOENT|nonempty|base64)/);
  }
});

test('rejects ambiguous matches and collisions before staging', async t => {
  const a = await fixture(t);
  await writeFile(path.join(a.artifacts, '900notes-linux', 'duplicate.AppImage'), 'other');
  await failsWithoutOutput(a, /exactly one/);
  const b = await fixture(t);
  await writeFile(path.join(b.artifacts, '900notes-linux', 'SHA256SUMS.rpm'), 'other');
  await failsWithoutOutput(b, /exactly one/);
});

test('refuses to overwrite an existing destination', async t => {
  const f = await fixture(t);
  await mkdir(f.output);
  await writeFile(path.join(f.output, 'keep'), 'safe');
  await assert.rejects(run(f), /Output already exists/);
  assert.equal(await readFile(path.join(f.output, 'keep'), 'utf8'), 'safe');
});

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFile } from 'node:child_process';
import { mkdtemp, mkdir, readFile, readdir, rename, rm, symlink, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import { fileURLToPath } from 'node:url';

const exec = promisify(execFile);
const script = fileURLToPath(new URL('./prepare-release-assets.mjs', import.meta.url));
const assets = {
  '900notes-macos/macos/900Notes.app.tar.gz': 'mac updater',
  '900notes-macos/dmg/900Notes_1.2.3_aarch64.dmg': 'dmg',
  '900notes-windows/nsis/900Notes_1.2.3_x64-setup.exe': 'exe',
  '900notes-windows/msi/900Notes_1.2.3_x64_en-US.msi': 'msi',
  '900notes-linux/appimage/900Notes_1.2.3_amd64.AppImage': 'appimage',
  '900notes-linux/deb/900Notes_1.2.3_amd64.deb': 'deb',
  '900notes-linux/rpm/900Notes-1.2.3-1.x86_64.rpm': 'rpm',
};
const payloads = Object.keys(assets).filter(name => /(?:\.app\.tar\.gz|-setup\.exe|\.AppImage|\.deb|\.rpm)$/.test(name));
async function fixture(t) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'release-assets-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  for (const [name, content] of Object.entries(assets)) {
    const file = path.join(root, 'artifacts', name);
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, content);
  }
  for (const name of payloads) await writeFile(path.join(root, 'artifacts', `${name}.sig`), `${Buffer.from(name).toString('base64')}\n`);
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
  assert.equal(names.length, 14);
  const latest = JSON.parse(await readFile(path.join(f.output, 'latest.json'), 'utf8'));
  assert.equal(latest.version, '1.2.3');
  assert.equal(latest.notes, '900Notes 1.2.3');
  assert.deepEqual(Object.keys(latest.platforms), ['darwin-aarch64', 'windows-x86_64', 'linux-x86_64', 'linux-x86_64-deb', 'linux-x86_64-rpm']);
  for (const [i, platform] of Object.values(latest.platforms).entries()) {
    assert.equal(platform.signature, Buffer.from(payloads[i]).toString('base64'));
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
    await failsWithoutOutput(f, /(?:ENOENT|nonempty)/);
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

test('requires a separate signature for each Linux package', async t => {
  for (const name of payloads.filter(name => /\.(?:AppImage|deb|rpm)$/.test(name))) {
    const f = await fixture(t);
    await rm(path.join(f.artifacts, `${name}.sig`));
    await failsWithoutOutput(f, /ENOENT/);
  }
});

test('rejects wrong version, architecture, and bundle folder', async t => {
  const cases = [
    ['900notes-linux/deb/900Notes_1.2.3_amd64.deb', '900notes-linux/deb/900Notes_1.2.2_amd64.deb'],
    ['900notes-windows/nsis/900Notes_1.2.3_x64-setup.exe', '900notes-windows/nsis/900Notes_1.2.3_arm64-setup.exe'],
    ['900notes-macos/dmg/900Notes_1.2.3_aarch64.dmg', '900notes-macos/macos/900Notes_1.2.3_aarch64.dmg'],
  ];
  for (const [original, replacement] of cases) {
    const f = await fixture(t);
    await mkdir(path.dirname(path.join(f.artifacts, replacement)), { recursive: true });
    await rename(path.join(f.artifacts, original), path.join(f.artifacts, replacement));
    await failsWithoutOutput(f, /ENOENT/);
  }
});

test('rejects a linked platform bundle directory', async t => {
  const f = await fixture(t);
  const appimage = path.join(f.artifacts, '900notes-linux', 'appimage');
  const relocated = path.join(f.root, 'outside-artifact-tree');
  await rename(appimage, relocated);
  await symlink(relocated, appimage, 'junction');
  await failsWithoutOutput(f, /Not an artifact directory/);
});

test('accepts prerelease names including unchanged RPM filename', async t => {
  const f = await fixture(t);
  const version = '1.2.3-beta.1+build.2';
  for (const name of Object.keys(assets)) {
    if (!name.includes('1.2.3')) continue;
    const from = path.join(f.artifacts, name);
    const to = path.join(f.artifacts, name.replace('1.2.3', version));
    await rename(from, to);
    if (payloads.includes(name)) await rename(`${from}.sig`, `${to}.sig`);
  }
  await exec(process.execPath, [script, f.artifacts, 'owner/repo', `v${version}`, f.output]);
  const latest = JSON.parse(await readFile(path.join(f.output, 'latest.json'), 'utf8'));
  assert.equal(latest.version, version);
  assert.ok((await readdir(f.output)).includes('900Notes-1.2.3-beta.1-build.2-1.x86_64.rpm'));
});

test('refuses to overwrite an existing destination', async t => {
  const f = await fixture(t);
  await mkdir(f.output);
  await writeFile(path.join(f.output, 'keep'), 'safe');
  await assert.rejects(run(f), /Output already exists/);
  assert.equal(await readFile(path.join(f.output, 'keep'), 'utf8'), 'safe');
});

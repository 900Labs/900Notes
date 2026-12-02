#!/usr/bin/env node
import { createHash, randomUUID } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { copyFile, lstat, mkdir, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';

const specs = [
  { dir: '900notes-macos', key: 'darwin-aarch64', payload: /\.app\.tar\.gz$/i, installers: [/\.dmg$/i] },
  { dir: '900notes-windows', key: 'windows-x86_64', payload: /-setup\.exe$/i, installers: [/\.msi$/i] },
  { dir: '900notes-linux', key: 'linux-x86_64', payload: /\.AppImage$/i, installers: [/\.deb$/i, /\.rpm$/i] },
];

async function walk(dir) {
  const files = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) files.push(...await walk(full));
    else if (entry.isFile()) files.push(full);
  }
  return files;
}

function safeName(name) {
  // Newlines and backslashes make SHA256SUMS ambiguous; control characters and
  // URL metacharacters used as path separators are never legitimate bundle names.
  return name !== '.' && name !== '..' && !/[\x00-\x1f\x7f\\/]/.test(name);
}

async function nonempty(file) {
  const stat = await lstat(file);
  if (!stat.isFile() || stat.size === 0) throw new Error(`Not a nonempty regular file: ${file}`);
}

async function sha256(file) {
  const hash = createHash('sha256');
  for await (const chunk of createReadStream(file)) hash.update(chunk);
  return hash.digest('hex');
}

async function prepare(root, repo, tag, output) {
  if (!/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(repo)) throw new Error('Expected owner/repo');
  if (!/^v[0-9A-Za-z][0-9A-Za-z.+_-]*$/.test(tag)) throw new Error('Expected a safe v-prefixed release tag');
  const staged = new Map();
  const platforms = {};
  function select(file) {
    const original = path.basename(file);
    if (!safeName(original)) throw new Error(`Unsafe filename: ${JSON.stringify(original)}`);
    const name = original.replace(/[^A-Za-z0-9._-]/g, '-').replace(/^\.+/, '');
    if (!name) throw new Error(`Unsafe filename: ${JSON.stringify(original)}`);
    if (staged.has(name) || name === 'latest.json' || name === 'SHA256SUMS') throw new Error(`Output filename collision: ${name}`);
    staged.set(name, file);
    return name;
  }
  for (const spec of specs) {
    const files = await walk(path.join(root, spec.dir));
    const pick = async pattern => {
      const matches = files.filter(file => pattern.test(path.basename(file)));
      if (matches.length !== 1) throw new Error(`Expected exactly one ${pattern} in ${spec.dir}; found ${matches.length}`);
      await nonempty(matches[0]);
      return matches[0];
    };
    const payload = await pick(spec.payload);
    const sig = `${payload}.sig`;
    await nonempty(sig);
    const signature = (await readFile(sig, 'utf8')).trim();
    if (!/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(signature) || !signature) {
      throw new Error(`Invalid single-line base64 signature: ${sig}`);
    }
    const payloadName = select(payload);
    const signatureName = select(sig);
    if (signatureName !== `${payloadName}.sig`) throw new Error('Signature filename does not match payload');
    for (const pattern of spec.installers) select(await pick(pattern));
    platforms[spec.key] = {
      signature,
      url: `https://github.com/${repo}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(payloadName)}`,
    };
  }
  const latest = { version: tag.slice(1), notes: `900Notes ${tag.slice(1)}`, pub_date: new Date().toISOString(), platforms };
  // Validate everything before creating the destination, and publish the completed
  // directory by rename so failures do not leave a partial release staging area.
  const dest = path.resolve(output);
  try { await lstat(dest); throw new Error(`Output already exists: ${dest}`); }
  catch (error) { if (error.code !== 'ENOENT') throw error; }
  const temp = path.join(path.dirname(dest), `.${path.basename(dest)}.${randomUUID()}.tmp`);
  try {
    await mkdir(temp);
    for (const [name, source] of staged) await copyFile(source, path.join(temp, name));
    await writeFile(path.join(temp, 'latest.json'), `${JSON.stringify(latest, null, 2)}\n`);
    const names = [...staged.keys(), 'latest.json'].sort();
    const sums = [];
    for (const name of names) sums.push(`${await sha256(path.join(temp, name))}  ${name}`);
    await writeFile(path.join(temp, 'SHA256SUMS'), `${sums.join('\n')}\n`);
    await rename(temp, dest);
  } catch (error) {
    await rm(temp, { recursive: true, force: true });
    throw error;
  }
}

if (process.argv.length !== 6) {
  console.error('Usage: node scripts/prepare-release-assets.mjs <artifact-root> <owner/repo> <vTAG> <output-dir>');
  process.exitCode = 1;
} else {
  prepare(...process.argv.slice(2)).catch(error => { console.error(error.message); process.exitCode = 1; });
}

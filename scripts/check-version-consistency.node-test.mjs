import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { spawnSync } from 'node:child_process'

const script = resolve('scripts/check-version-consistency.mjs')
function fixture(version = '1.2.3') {
  const dir = mkdtempSync(join(tmpdir(), 'version-check-'))
  mkdirSync(join(dir, 'src-tauri'))
  const json = (path, value) => writeFileSync(join(dir, path), JSON.stringify(value))
  json('package.json', { version })
  json('package-lock.json', { version, packages: { '': { version } } })
  json('src-tauri/tauri.conf.json', { version })
  json('src-tauri/tauri.mobile.conf.json', { version })
  writeFileSync(join(dir, 'src-tauri/Cargo.toml'), `[package]\nversion = "${version}"\n`)
  return { dir, json, run: (...args) => spawnSync(process.execPath, [script, ...args], { cwd: dir, encoding: 'utf8' }), cleanup: () => rmSync(dir, { recursive: true, force: true }) }
}

test('no argument succeeds and detects manifest drift', () => {
  const f = fixture()
  try {
    assert.equal(f.run().status, 0)
    f.json('src-tauri/tauri.mobile.conf.json', { version: '1.2.4' })
    const result = f.run()
    assert.notEqual(result.status, 0)
    assert.match(result.stderr, /tauri.mobile.conf.json: expected 1.2.3, found 1.2.4/)
  } finally { f.cleanup() }
})

test('release tag must match the complete version, including metadata', () => {
  const f = fixture('1.2.3-rc.1+build.01')
  try {
    assert.equal(f.run('--tag', 'v1.2.3-rc.1+build.01').status, 0)
    const result = f.run('--tag', 'v1.2.3-rc.1+build.02')
    assert.notEqual(result.status, 0)
    assert.match(result.stderr, /release tag/)
  } finally { f.cleanup() }
})

test('invalid and missing tag arguments fail', () => {
  const f = fixture()
  try {
    for (const args of [['--tag'], ['--tag', '1.2.3'], ['--tag', 'v1.2'], ['--tag', 'v1.2.3-01'], ['--tag', 'v1.2.3', 'extra'], ['--unknown']]) {
      assert.notEqual(f.run(...args).status, 0, args.join(' '))
    }
  } finally { f.cleanup() }
})

test('missing and malformed version inputs fail', () => {
  const f = fixture()
  try {
    f.json('package.json', {})
    assert.match(f.run().stderr, /invalid or missing version/)
    f.json('package.json', { version: '1.02.3' })
    assert.notEqual(f.run().status, 0)
    f.json('package.json', { version: '1.2.3' })
    f.json('package-lock.json', { version: '1.2.3', packages: {} })
    assert.match(f.run().stderr, /package-lock root: expected 1.2.3, found missing/)
    writeFileSync(join(f.dir, 'src-tauri/tauri.conf.json'), '{')
    assert.notEqual(f.run().status, 0)
  } finally { f.cleanup() }
})

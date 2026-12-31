// Copy to src/main.ts only in a disposable hosted test checkout. Never use real data.
import * as api from './lib/api'
import { exit } from '@tauri-apps/plugin-process'

const passphrase = '__STAGE_KEY__'
const wrongPassphrase = passphrase + '-wrong'
const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))
class CheckFailure extends Error {}
function assert(condition: unknown, message: string): asserts condition {
  if (!condition) throw new CheckFailure(message)
}

type Backup = { tables: Record<string, Array<Record<string, { value?: unknown }>>> }
const parse = (data: string): Backup => JSON.parse(data) as Backup
const content = (backup: Backup) => {
  const tables = { ...backup.tables }
  // The harness and this driver intentionally change settings during the test.
  tables.settings = tables.settings.filter(row => !String(row.key.value).startsWith('test.'))
  return JSON.stringify(tables)
}
const snapshot = async () => content(parse(await api.exportWorkspace()))
const phase = async (value: string) => {
  while (await api.getSetting('test.phase') !== value) await wait(250)
}
const stage = (value: string) => api.setSetting('test.stage', value)
const rejectUnchanged = async (label: string, operation: () => Promise<unknown>) => {
  const before = await snapshot()
  let rejected = false
  try { await operation() } catch { rejected = true }
  assert(rejected, `${label} was accepted`)
  assert(await snapshot() === before, `${label} changed the workspace`)
}
const verifyFixture = async () => {
  const backup = parse(await api.exportWorkspace())
  assert(backup.tables.pages.length === 2, 'expected two pages')
  assert(backup.tables.attachments.length === 2, 'expected two attachments')
  const titles = backup.tables.pages.map(row => row.title.value)
  assert(titles.includes('Upgrade parent åäö 日本語') && titles.includes('Upgrade child 中文'), 'fixture pages missing')
  assert(!titles.includes('Interrupted edit'), 'interrupted edit survived recovery')
}

async function run() {
  if (!await api.isEncryptionEnabled()) {
    await stage('ready')
    await phase('seeded')
    await verifyFixture()
    const plain = await api.exportWorkspace()
    const encrypted = await api.exportEncryptedWorkspace(passphrase)
    await api.setSetting('test.plain', plain)
    await api.setSetting('test.encrypted', encrypted)
    await stage('exported')
    await phase('saved')
    const plainFile = await api.getSetting('test.plainFile')
    const encryptedFile = await api.getSetting('test.encryptedFile')
    assert(plainFile === plain && encryptedFile === encrypted, 'external file roundtrip differs')
    const original = content(parse(plain))
    const empty = parse(plain)
    for (const key of Object.keys(empty.tables)) empty.tables[key] = []
    assert(await api.importWorkspace(JSON.stringify(empty)) === 0, 'empty restore count')
    const cleared = parse(await api.exportWorkspace())
    assert(cleared.tables.pages.length === 0 && cleared.tables.attachments.length === 0, 'workspace was not cleared')
    await api.createPage({ parentId: null, title: 'Keep until restore succeeds' })
    await rejectUnchanged('invalid backup', () => api.importWorkspace('{invalid'))
    const partial = parse(plain)
    delete partial.tables.attachments
    await rejectUnchanged('partial backup', () => api.importWorkspace(JSON.stringify(partial)))
    await rejectUnchanged('wrong backup passphrase', () => api.importEncryptedWorkspace(encryptedFile, wrongPassphrase))
    const position = Math.floor(encryptedFile.length / 2)
    const modified = encryptedFile.slice(0, position) + (encryptedFile[position] === 'A' ? 'B' : 'A') + encryptedFile.slice(position + 1)
    await rejectUnchanged('modified encrypted backup', () => api.importEncryptedWorkspace(modified, passphrase))
    assert(await api.importWorkspace(plainFile) === 2, 'JSON restore count')
    assert(await snapshot() === original, 'JSON restore differs')
    await verifyFixture()
    assert(await api.importWorkspace(JSON.stringify(empty)) === 0, 'second empty restore count')
    assert(await api.importEncryptedWorkspace(encryptedFile, passphrase) === 2, 'encrypted restore count')
    assert(await snapshot() === original, 'encrypted restore differs')
    await verifyFixture()
    await api.enableEncryption(passphrase)
    await api.setSetting('test.phase', '')
    await stage('backed-up')
    await phase('close-backup')
    await exit(0)
    return
  }

  const wrong = await api.unlockDatabase(wrongPassphrase)
  assert(!wrong.unlocked, 'wrong workspace passphrase unlocked')
  let result: Awaited<ReturnType<typeof api.unlockDatabase>>
  let recovered = false
  try {
    result = await api.unlockDatabase(passphrase)
  } catch (error) {
    if (String(error) !== 'RECOVERY_REQUIRED') throw error
    result = await api.unlockDatabase(passphrase, true)
    recovered = true
  }
  assert(result.unlocked, 'workspace unlock failed')
  if (recovered) {
    assert(result.recoveryPath, 'recovery path missing')
    await api.setSetting('test.recoveryPath', result.recoveryPath)
    await verifyFixture()
    await stage('recovered')
    await phase('close-recovery')
    await exit(0)
  } else if (await api.getSetting('test.stage') === 'backed-up') {
    await verifyFixture()
    await api.createPage({ parentId: null, title: 'Interrupted edit' })
    await stage('interrupted')
    await new Promise(() => {})
  } else {
    assert(await api.getSetting('test.stage') === 'recovered', 'unexpected launch stage')
    await verifyFixture()
    await stage('reopened')
    await phase('finish')
    await exit(0)
  }
}

run().catch(async error => {
  // Only fixed assertion messages are exposed; native errors can contain paths or data.
  const message = error instanceof CheckFailure ? error.message : 'native operation failed'
  try { await stage(`failed: ${message}`) } catch { await exit(1) }
  await exit(1)
})

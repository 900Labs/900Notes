// Appended to src/main.ts only in the disposable, lower-version test client.
// The target installer is built from the unmodified candidate first.
import { getVersion } from '@tauri-apps/api/app'
import { getSetting, setSetting } from './lib/api'
import { checkForUpdate, downloadAndInstallUpdate } from './lib/updater'

const report = (value: string) => setSetting('test.update', value)

async function install() {
  const { status, update } = await checkForUpdate()
  if (!update) throw new Error(JSON.stringify(status))
  const result = await downloadAndInstallUpdate(update, () => {})
  if (result.state !== 'error') throw new Error(JSON.stringify(result))
  return result.message
}

async function run() {
  await report(await getVersion())
  for (const phase of ['corrupt', 'valid']) {
    while (await getSetting('test.phase') !== phase) {
      await new Promise(resolve => setTimeout(resolve, 250))
    }
    const error = await install()
    if (phase === 'valid' || !/signature verification failed/i.test(error)) {
      throw new Error(error)
    }
    await report('signature rejected')
  }
}

void run().catch(error => report('failed: ' + String(error)))

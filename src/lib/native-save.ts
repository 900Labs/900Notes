import { save } from '@tauri-apps/plugin-dialog'
import { writeFile } from '@tauri-apps/plugin-fs'

export async function saveBytes(fileName: string, bytes: number[]): Promise<boolean> {
  const path = await save({ defaultPath: fileName })
  if (!path) return false

  await writeFile(path, new Uint8Array(bytes))
  return true
}

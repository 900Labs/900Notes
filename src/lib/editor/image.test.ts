import { afterEach, describe, expect, it, vi } from 'vitest'
import { schema } from './schema'
import { ImageView } from './nodeviews'
import * as api from '../api'

vi.mock('../api', () => ({ getAttachment: vi.fn() }))

function image(attrs: Record<string, unknown>) {
  return schema.nodes.image.create(attrs)
}

function setup() {
  const attrs = new Map<string, string>()
  const element = {
    className: '', alt: '', title: '', src: '',
    setAttribute: (key: string, value: string) => attrs.set(key, value),
    removeAttribute: (key: string) => { attrs.delete(key); if (key === 'src') element.src = '' },
  }
  vi.stubGlobal('document', { createElement: () => element })
  vi.stubGlobal('URL', { createObjectURL: vi.fn(() => 'blob:rendered'), revokeObjectURL: vi.fn() })
  return element
}

afterEach(() => { vi.unstubAllGlobals(); vi.clearAllMocks() })

describe('attachment image view', () => {
  it('restores a saved blob reference and revokes its display URL', async () => {
    const el = setup()
    vi.mocked(api.getAttachment).mockResolvedValue({ data: [1, 2], attachment: { mimeType: 'image/png' } } as Awaited<ReturnType<typeof api.getAttachment>>)
    const view = new ImageView(image({ src: 'blob:old', attachmentId: 'a', alt: 'photo' }))
    await vi.waitFor(() => expect(el.src).toBe('blob:rendered'))
    expect(api.getAttachment).toHaveBeenCalledWith('a')
    expect(el.alt).toBe('photo')
    view.destroy()
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:rendered')
  })

  it('does not create a URL after disposal or use a stale response', async () => {
    const el = setup()
    let resolve!: (value: Awaited<ReturnType<typeof api.getAttachment>>) => void
    vi.mocked(api.getAttachment).mockReturnValue(new Promise(r => { resolve = r }))
    const view = new ImageView(image({ src: '', attachmentId: 'a' }))
    view.update(image({ src: 'https://example.com/image.png', attachmentId: null }))
    resolve({ data: [1], attachment: { mimeType: 'image/png' } } as Awaited<ReturnType<typeof api.getAttachment>>)
    await Promise.resolve()
    expect(el.src).toBe('https://example.com/image.png')
    expect(URL.createObjectURL).not.toHaveBeenCalled()
    view.destroy()
  })

  it('keeps inline sources and handles missing attachments', async () => {
    const el = setup()
    const view = new ImageView(image({ src: 'data:image/png;base64,AA==', attachmentId: 'a' }))
    expect(el.src).toBe('data:image/png;base64,AA==')
    expect(api.getAttachment).not.toHaveBeenCalled()
    const error = vi.spyOn(console, 'error').mockImplementation(() => {})
    vi.mocked(api.getAttachment).mockRejectedValue(new Error('missing'))
    view.update(image({ src: '', attachmentId: 'missing' }))
    await vi.waitFor(() => expect(error).toHaveBeenCalled())
    expect(el.src).toBe('')
    view.destroy()
    error.mockRestore()
  })
})

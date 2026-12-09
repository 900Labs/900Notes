import { afterEach, describe, expect, it, vi } from 'vitest'
import { EditorState } from 'prosemirror-state'
import type { EditorView } from 'prosemirror-view'
import { insertImageFromFile } from './index'
import { schema } from './schema'
import * as api from '../api'

vi.mock('../api', () => ({ createAttachment: vi.fn() }))

afterEach(() => vi.clearAllMocks())

describe('image insertion', () => {
  it('stores the attachment identifier without a temporary URL', async () => {
    vi.mocked(api.createAttachment).mockResolvedValue({ id: 'stored' } as Awaited<ReturnType<typeof api.createAttachment>>)
    const view = { isDestroyed: false, state: EditorState.create({ schema }), dispatch: vi.fn(), focus: vi.fn() } as unknown as EditorView
    const file = { name: 'photo.png', type: 'image/png', size: 2, arrayBuffer: async () => new Uint8Array([1, 2]).buffer } as File
    await insertImageFromFile(view, file, { getPageId: () => 'page', onChange: vi.fn(), onWikiLinkClick: vi.fn(), getPageTitles: () => [] })
    const transaction = vi.mocked(view.dispatch).mock.calls[0][0]
    const image = transaction.doc.child(0)
    expect(image.attrs).toMatchObject({ src: '', attachmentId: 'stored', alt: 'photo.png' })
    expect(api.createAttachment).toHaveBeenCalledWith({ pageId: 'page', fileName: 'photo.png', mimeType: 'image/png', data: [1, 2] })
  })

  it('does not insert after navigation or disposal while uploading', async () => {
    let resolve!: (value: Awaited<ReturnType<typeof api.createAttachment>>) => void
    vi.mocked(api.createAttachment).mockReturnValue(new Promise(r => { resolve = r }))
    let page = 'page'
    const view = { isDestroyed: false, state: EditorState.create({ schema }), dispatch: vi.fn(), focus: vi.fn() } as unknown as EditorView
    const file = { name: 'photo.png', type: 'image/png', size: 1, arrayBuffer: async () => new Uint8Array([1]).buffer } as File
    const result = insertImageFromFile(view, file, { getPageId: () => page, onChange: vi.fn(), onWikiLinkClick: vi.fn(), getPageTitles: () => [] })
    await vi.waitFor(() => expect(api.createAttachment).toHaveBeenCalled())
    page = 'other'
    resolve({ id: 'stored' } as Awaited<ReturnType<typeof api.createAttachment>>)
    await result
    expect(view.dispatch).not.toHaveBeenCalled()
  })
})

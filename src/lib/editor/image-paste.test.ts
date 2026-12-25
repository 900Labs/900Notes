import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Fragment, Slice } from 'prosemirror-model'
import { EditorState, TextSelection, type Transaction } from 'prosemirror-state'
import type { EditorView } from 'prosemirror-view'
import { buildImagePastePlugin } from './index'
import { schema } from './schema'
import * as api from '../api'

vi.mock('../api', () => ({ createAttachment: vi.fn() }))

const objectUrl = 'blob:tauri://localhost/9c6eb89f-d1ec-4829-b469-6ea5193c6a9c'
const storedAttachment = { id: 'stored' } as Awaited<ReturnType<typeof api.createAttachment>>
const paragraph = (text: string) => schema.nodes.paragraph.create(null, schema.text(text))
const image = (src: string | null, attachmentId: string | null = null) =>
  schema.nodes.image.create({ src, alt: 'Photo', title: 'Caption', attachmentId })

function clipboardEvent(files: File[] = [], items: Partial<DataTransferItem>[] = []) {
  return {
    clipboardData: { files, items },
    preventDefault: vi.fn(),
  } as unknown as ClipboardEvent
}

function editor(getPageId: () => string | null = () => 'page') {
  const onImagePasteError = vi.fn()
  const plugin = buildImagePastePlugin({
    getPageId,
    onChange: vi.fn(),
    onWikiLinkClick: vi.fn(),
    onImagePasteError,
    getPageTitles: () => [],
  })
  const mockView = {
    state: EditorState.create({ schema, plugins: [plugin] }),
    editable: true,
    isDestroyed: false,
    dispatch: vi.fn((transaction: Transaction) => {
      mockView.state = mockView.state.apply(transaction)
    }),
  }
  const view = mockView as unknown as EditorView
  const rememberFiles = (event: ClipboardEvent) => plugin.props.handleDOMEvents!.paste!.call(plugin, view, event)
  const paste = (event: ClipboardEvent, slice = Slice.empty) => plugin.props.handlePaste!.call(plugin, view, event, slice)
  return { view, mockView, rememberFiles, paste, onImagePasteError }
}

function mockNativeImage(width = 2, height = 3) {
  const decode = vi.fn(async () => {})
  const drawImage = vi.fn()
  const canvas = {
    width: 0,
    height: 0,
    getContext: vi.fn(() => ({ drawImage })),
    toBlob: vi.fn((callback: BlobCallback) => callback(new Blob([new Uint8Array([5, 6])], { type: 'image/png' }))),
  }
  const createElement = vi.fn(() => canvas)
  vi.stubGlobal('location', { protocol: 'tauri:', host: 'localhost' })
  vi.stubGlobal('Image', class {
    src = ''
    naturalWidth = width
    naturalHeight = height
    decode = decode
  })
  vi.stubGlobal('document', { createElement })
  return { canvas, decode, drawImage, createElement }
}

beforeEach(() => {
  vi.mocked(api.createAttachment).mockResolvedValue(storedAttachment)
})

afterEach(() => {
  vi.resetAllMocks()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('clipboard image persistence', () => {
  it('stores a native WebKit image exposed only in the parsed paste, between its text blocks', async () => {
    const native = mockNativeImage()
    const { view, rememberFiles, paste } = editor()
    const event = clipboardEvent()
    rememberFiles(event)
    expect(paste(event)).toBe(false)

    const slice = new Slice(Fragment.fromArray([paragraph('Before'), image(objectUrl), paragraph('After')]), 1, 1)
    expect(paste(event, slice)).toBe(true)
    expect(event.preventDefault).toHaveBeenCalledOnce()
    expect(JSON.stringify(view.state.doc.toJSON())).not.toContain('blob:')
    await vi.waitFor(() => expect(view.state.doc.childCount).toBe(3))

    expect(native.drawImage).toHaveBeenCalledWith(expect.objectContaining({ src: objectUrl }), 0, 0)
    expect(native.canvas.toBlob).toHaveBeenCalledWith(expect.any(Function), 'image/png')
    expect(api.createAttachment).toHaveBeenCalledExactlyOnceWith({
      pageId: 'page', data: [5, 6], fileName: 'pasted-image.png', mimeType: 'image/png',
    })
    expect(view.state.doc.child(0).textContent).toBe('Before')
    expect(view.state.doc.child(1).attrs).toMatchObject({
      attachmentId: 'stored', src: '', alt: 'Photo', title: 'Caption',
    })
    expect(view.state.doc.child(2).textContent).toBe('After')
  })

  it('uses the File bytes once when a clipboard item and HTML describe the same picture', async () => {
    const native = mockNativeImage()
    const { view, rememberFiles, paste } = editor()
    const file = new File([new Uint8Array([3, 7])], 'original.png', { type: 'image/png' })
    const getAsFile = vi.fn().mockReturnValueOnce(file).mockReturnValue(null)
    const event = clipboardEvent([], [{ kind: 'file', type: 'image/png', getAsFile }])
    rememberFiles(event)
    expect(paste(event, new Slice(Fragment.from(image(objectUrl)), 0, 0))).toBe(true)
    await vi.waitFor(() => expect(view.state.doc.child(0).attrs.attachmentId).toBe('stored'))

    expect(getAsFile).toHaveBeenCalledOnce()
    expect(native.decode).not.toHaveBeenCalled()
    expect(api.createAttachment).toHaveBeenCalledExactlyOnceWith({
      pageId: 'page', data: [3, 7], fileName: 'original.png', mimeType: 'image/png',
    })
  })

  it('stores multiple files in clipboard order and ignores alternate item representations', async () => {
    const { view, rememberFiles, paste } = editor()
    vi.mocked(api.createAttachment).mockResolvedValueOnce({ ...storedAttachment, id: 'first' })
    const first = new File([new Uint8Array([1])], 'first.png', { type: 'image/png' })
    const second = new File([new Uint8Array([2])], 'second.png', { type: 'image/png' })
    const getAsFile = vi.fn(() => first)
    const event = clipboardEvent([first, second], [{ kind: 'file', type: 'image/png', getAsFile }])
    rememberFiles(event)
    expect(paste(event)).toBe(true)
    await vi.waitFor(() => expect(view.state.doc.childCount).toBe(2))

    expect(getAsFile).not.toHaveBeenCalled()
    expect(api.createAttachment).toHaveBeenCalledTimes(2)
    expect(view.state.doc.child(0).attrs).toMatchObject({ attachmentId: 'first', alt: 'first.png' })
    expect(view.state.doc.child(1).attrs).toMatchObject({ attachmentId: 'stored', alt: 'second.png' })
  })

  it('rejects a foreign blob and preserves neighboring text without trying to decode the image', async () => {
    const native = mockNativeImage()
    const { view, paste, onImagePasteError } = editor()
    const error = vi.spyOn(console, 'error').mockImplementation(() => {})
    const url = objectUrl.replace('tauri://localhost', 'https://other.example')
    const slice = new Slice(Fragment.fromArray([paragraph('Before'), image(url), paragraph('After')]), 1, 1)
    expect(paste(clipboardEvent(), slice)).toBe(true)
    await vi.waitFor(() => expect(view.state.doc.textContent).toBe('BeforeAfter'))

    expect(error).toHaveBeenCalledOnce()
    expect(onImagePasteError).toHaveBeenCalledOnce()
    expect(native.decode).not.toHaveBeenCalled()
    expect(api.createAttachment).not.toHaveBeenCalled()
    expect(JSON.stringify(view.state.doc.toJSON())).not.toContain(url)
  })

  it('rejects an oversized native image before allocating a canvas', async () => {
    const native = mockNativeImage(8192, 8192)
    const { view, mockView, paste } = editor()
    const error = vi.spyOn(console, 'error').mockImplementation(() => {})
    const original = view.state.doc
    const slice = new Slice(Fragment.from(image(objectUrl)), 0, 0)
    expect(paste(clipboardEvent(), slice)).toBe(true)
    await vi.waitFor(() => expect(mockView.dispatch).toHaveBeenCalledTimes(2))

    expect(error).toHaveBeenCalledOnce()
    expect(native.createElement).not.toHaveBeenCalled()
    expect(api.createAttachment).not.toHaveBeenCalled()
    expect(view.state.doc).toBe(original)
  })

  it('leaves text, ordinary image URLs and saved attachment references to the editor', () => {
    const { paste } = editor()
    const content = Fragment.fromArray([
      paragraph('Text'),
      image('https://example.com/image.png'),
      image(null),
      image('blob:stale', 'existing-attachment'),
    ])
    const event = clipboardEvent()
    expect(paste(event, new Slice(content, 1, 0))).toBe(false)
    expect(event.preventDefault).not.toHaveBeenCalled()
    expect(api.createAttachment).not.toHaveBeenCalled()
  })

  it('uses the mapped paste position without moving a cursor that changed during storage', async () => {
    let finish!: (value: typeof storedAttachment) => void
    vi.mocked(api.createAttachment).mockReturnValue(new Promise(resolve => { finish = resolve }))
    const { view, paste } = editor()
    view.dispatch(view.state.tr.replaceWith(0, view.state.doc.content.size, [paragraph('First'), paragraph('Second')]))
    view.dispatch(view.state.tr.setSelection(TextSelection.create(view.state.doc, 4)))
    const file = new File([new Uint8Array([1])], 'original.png', { type: 'image/png' })
    expect(paste(clipboardEvent([file]))).toBe(true)

    view.dispatch(view.state.tr.insertText('New ', 1, 1))
    view.dispatch(view.state.tr.setSelection(TextSelection.create(view.state.doc, view.state.doc.content.size - 1)))
    await vi.waitFor(() => expect(api.createAttachment).toHaveBeenCalledOnce())
    finish(storedAttachment)
    await vi.waitFor(() => expect(JSON.stringify(view.state.doc.toJSON())).toContain('stored'))

    expect(view.state.doc.child(0).textContent).toBe('New Fir')
    expect(view.state.doc.child(1).attrs.attachmentId).toBe('stored')
    expect(view.state.selection.$from.parent.textContent).toBe('Second')
    expect(view.state.selection.$from.parentOffset).toBe(6)
  })

  it('does not store a native image after the editor changes pages during decoding', async () => {
    let finish!: () => void
    const { decode } = mockNativeImage()
    decode.mockReturnValue(new Promise(resolve => { finish = resolve }))
    let pageId = 'page'
    const { view, mockView, paste } = editor(() => pageId)
    const original = view.state.doc
    const slice = new Slice(Fragment.from(image(objectUrl)), 0, 0)
    expect(paste(clipboardEvent(), slice)).toBe(true)

    pageId = 'second'
    finish()
    await vi.waitFor(() => expect(mockView.dispatch).toHaveBeenCalledTimes(2))
    expect(api.createAttachment).not.toHaveBeenCalled()
    expect(view.state.doc).toBe(original)
  })
})

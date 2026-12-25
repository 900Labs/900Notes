import { describe, expect, it } from 'vitest'
import { EditorState } from 'prosemirror-state'
import { wrapIn } from 'prosemirror-commands'
import { schema } from './schema'
import { buildInputRules } from './index'

function stateWithText(text: string) {
  return EditorState.create({
    doc: schema.nodes.doc.create(null, schema.nodes.paragraph.create(null, text ? schema.text(text) : undefined)),
  })
}

describe('list creation', () => {
  for (const [prefix, list] of [['-', 'bullet_list'], ['*', 'bullet_list'], ['1.', 'ordered_list']] as const) {
    it(`turns ${prefix} followed by space into a valid ${list}`, () => {
      let state = stateWithText(prefix)
      const view = {
        get state() { return state },
        dispatch(tr: Parameters<EditorState['apply']>[0]) { state = state.apply(tr) },
      }
      const plugin = buildInputRules()
      const input = plugin.props.handleTextInput!
      expect(input.call(plugin, view as never, prefix.length + 1, prefix.length + 1, ' ', () => state.tr)).toBe(true)
      state.doc.check()
      expect(state.doc.firstChild?.type.name).toBe(list)
      expect(state.doc.firstChild?.firstChild?.type.name).toBe('list_item')
      expect(state.doc.firstChild?.firstChild?.firstChild?.type.name).toBe('paragraph')
    })
  }

  it.each(['bullet_list', 'ordered_list'] as const)('wraps a paragraph with the %s toolbar command', (list) => {
    let state = stateWithText('hello')
    expect(wrapIn(schema.nodes[list])(state, tr => { state = state.apply(tr) })).toBe(true)
    state.doc.check()
    expect(state.doc.firstChild?.firstChild?.type.name).toBe('list_item')
    expect(state.doc.textContent).toBe('hello')
  })
})

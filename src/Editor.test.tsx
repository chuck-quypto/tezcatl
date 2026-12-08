import { fireEvent, render, screen } from '@testing-library/react'
import { EditorView } from 'codemirror'
import { expect, test, vi } from 'vitest'
import { Editor } from './Editor'

test('Undo leaves loaded and refreshed disk text alone', () => {
  const onChange = vi.fn()
  const { rerender } = render(<Editor value="Existing text from disk" onChange={onChange} />)
  const editor = screen.getByRole('textbox', { name: 'Markdown editor' })
  const mac = /Mac/.test(navigator.platform)
  const undo = () => fireEvent.keyDown(editor, { key: 'z', code: 'KeyZ', ctrlKey: !mac, metaKey: mac })

  undo()
  expect(editor).toHaveTextContent('Existing text from disk')
  expect(onChange).not.toHaveBeenCalled()

  rerender(<Editor value="New text from disk" onChange={onChange} />)
  undo()
  expect(editor).toHaveTextContent('New text from disk')
  expect(onChange).not.toHaveBeenCalled()

  const view = EditorView.findFromDOM(editor)!
  view.dispatch({ changes: { from: view.state.doc.length, insert: '!' }, userEvent: 'input.type' })
  undo()
  expect(onChange.mock.calls).toEqual([['New text from disk!'], ['New text from disk']])
})

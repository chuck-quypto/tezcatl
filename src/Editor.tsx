import { useEffect, useLayoutEffect, useRef } from 'react'
import { Compartment, EditorState, Transaction } from '@codemirror/state'
import { EditorView, basicSetup } from 'codemirror'
import { markdown } from '@codemirror/lang-markdown'
import { oneDark } from '@codemirror/theme-one-dark'

export type Jump = { line: number; request: number }

export function Editor({ value, readOnly = false, onChange, jump }: { value: string; readOnly?: boolean; onChange: (text: string) => void; jump?: Jump | null }) {
  const host = useRef<HTMLDivElement>(null)
  const editor = useRef<EditorView | null>(null)
  const initialValue = useRef(value)
  const change = useRef(onChange)
  const updating = useRef(false)
  const editable = useRef(new Compartment())
  useEffect(() => { change.current = onChange }, [onChange])
  useLayoutEffect(() => {
    const view = new EditorView({
      parent: host.current!,
      doc: initialValue.current,
      extensions: [basicSetup, markdown(), oneDark, EditorView.lineWrapping, editable.current.of(EditorView.editable.of(true)),
        EditorView.contentAttributes.of({ 'aria-label': 'Markdown editor', role: 'textbox', 'aria-multiline': 'true', spellcheck: 'false' }),
        EditorView.updateListener.of(update => { if (update.docChanged && !updating.current) change.current(update.state.doc.toString()) }),
      ],
    })
    editor.current = view
    return () => { editor.current = null; view.destroy() }
  }, [])
  useEffect(() => {
    const view = editor.current
    if (view && view.state.doc.toString() !== value) {
      updating.current = true
      view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: value }, annotations: Transaction.addToHistory.of(false) })
      updating.current = false
    }
  }, [value])
  useEffect(() => {
    const view = editor.current
    if (view && jump) {
      const line = view.state.doc.line(Math.max(1, Math.min(jump.line, view.state.doc.lines)))
      view.dispatch({ selection: { anchor: line.from }, scrollIntoView: true })
      view.focus()
    }
  }, [jump])
  useLayoutEffect(() => {
    editor.current?.dispatch({ effects: editable.current.reconfigure([
      EditorView.editable.of(!readOnly),
      EditorState.readOnly.of(readOnly),
      EditorView.contentAttributes.of({ 'aria-readonly': String(readOnly) }),
    ]) })
  }, [readOnly])
  return <div className="editor" ref={host} />
}

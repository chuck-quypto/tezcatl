import { useEffect, useRef, useState } from 'react'
import type { RemovedNote } from './vault'

export type Operation = 'New note' | 'New folder' | 'Rename or move' | 'Remove note' | 'Removed notes' | 'Restore note'

export function OrganizePanel({ operation, initialPath, hint, removed, busy, onSubmit, onRestore, onClose }: {
  operation: Operation; initialPath: string; removed: RemovedNote[]; busy: boolean
  hint?: string
  onSubmit: (path: string) => void; onRestore: (note: RemovedNote) => void; onClose: () => void
}) {
  const [path, setPath] = useState(initialPath)
  const panel = useRef<HTMLElement>(null)
  useEffect(() => {
    if (!busy && !panel.current?.contains(document.activeElement)) panel.current?.querySelector<HTMLElement>('input, button')?.focus()
  }, [busy])
  return <section ref={panel} className="organize-panel" aria-label={operation} onKeyDown={event => {
    if (event.key === 'Escape' && !busy) { event.preventDefault(); onClose() }
  }}>
    <h2>{operation}</h2>
    {hint && <p>{hint}</p>}
    {operation === 'Removed notes' ? <>
      <p>Notes removed by Tezcatl remain in this vault’s .tezcatl-trash folder. Restore to the original path or choose another destination.</p>
      {removed.length ? <ul className="removed-list">{removed.map(note => <li key={note.id}><button disabled={busy} onClick={() => onRestore(note)}>Restore {note.path} · {new Date(note.removedAt).toLocaleString()}</button></li>)}</ul> : <p>{busy ? 'Loading removed notes…' : 'No removed notes.'}</p>}
      <button autoFocus disabled={busy} onClick={onClose}>Close</button>
    </> : operation === 'Remove note' ? <>
      <p>Move {initialPath} to recoverable vault trash? Your current edits will be saved first. Restore it later from Removed notes.</p>
      <button autoFocus disabled={busy} onClick={() => onSubmit(initialPath)}>Move to trash</button> <button disabled={busy} onClick={onClose}>Cancel</button>
    </> : <>
    <p>Enter a path within this vault{operation !== 'New folder' ? ', ending in .md' : ''}. The parent folder must already exist. Existing files and folders will not be overwritten.{operation === 'Rename or move' && ' Your current edits will be saved first; resolve any conflict before moving.'}</p>
    <form onSubmit={event => { event.preventDefault(); onSubmit(path) }}>
      <label>Vault-relative path<input autoFocus required value={path} disabled={busy} onChange={event => setPath(event.target.value)} /></label>
      <button disabled={busy} type="submit">{operation === 'Rename or move' ? 'Preview move' : operation === 'Restore note' ? 'Restore note' : 'Create'}</button><button disabled={busy} type="button" onClick={onClose}>Cancel</button>
    </form>
    </>}
  </section>
}

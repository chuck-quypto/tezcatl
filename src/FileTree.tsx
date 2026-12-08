import { useState } from 'react'
import type { Entry } from './vault'

export function FileTree({ entries, selected, busy = false, onOpen }: { entries: Entry[]; selected?: string; busy?: boolean; onOpen: (path: string) => void }) {
  return <ul className="file-tree">{entries.map(entry => <TreeEntry key={entry.path} entry={entry} selected={selected} busy={busy} onOpen={onOpen} />)}</ul>
}

function TreeEntry({ entry, selected, busy, onOpen }: { entry: Entry; selected?: string; busy: boolean; onOpen: (path: string) => void }) {
  const [expanded, setExpanded] = useState(false)
  return <li>
    <button disabled={busy} className="tree-entry" aria-expanded={entry.directory ? expanded : undefined} aria-current={entry.path === selected ? 'page' : undefined}
      onClick={() => entry.directory ? setExpanded(!expanded) : onOpen(entry.path)}
      onKeyDown={event => {
        if (entry.directory && (event.key === 'ArrowRight' || event.key === 'ArrowLeft')) { event.preventDefault(); setExpanded(event.key === 'ArrowRight') }
        if (['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) {
          event.preventDefault()
          const buttons = [...event.currentTarget.closest('nav')!.querySelectorAll<HTMLButtonElement>('button')]
          const index = buttons.indexOf(event.currentTarget)
          buttons[event.key === 'Home' ? 0 : event.key === 'End' ? buttons.length - 1 : Math.max(0, Math.min(buttons.length - 1, index + (event.key === 'ArrowDown' ? 1 : -1)))]?.focus()
        }
      }}>
      <span aria-hidden="true" className="tree-icon">{entry.directory ? expanded ? '▾' : '▸' : '·'}</span><span>{entry.name}</span>
    </button>
    {entry.directory && expanded && <FileTree entries={entry.children} selected={selected} busy={busy} onOpen={onOpen} />}
  </li>
}

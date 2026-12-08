import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { errorMessage } from './vault'

type Hit = { path: string; title: string; context: string; tags: string[]; created: string | null; diagnostics: string[] }
type Report = { root: string; count: number; bytes: number; folders: string[]; tags: string[]; diagnostics: string[]; elapsedMs?: number }
type Buffer = { path: string; text: string }

export function Highlight({ text, query }: { text: string; query: string }) {
  const terms = query.trim().split(/\s+/).filter(Boolean).map(term => term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
  if (!terms.length) return text
  const pattern = new RegExp(`(${terms.join('|')})`, 'giu')
  return text.split(pattern).map((part, i) => i % 2 ? <mark key={i}>{part}</mark> : part)
}

export function SearchPanel({ root, visible, busy, buffer, onClose, onOpen }: {
  root: string; visible: boolean; busy: boolean; buffer: Buffer | null; onClose: () => void; onOpen: (path: string) => void
}) {
  const [query, setQuery] = useState('')
  const [folder, setFolder] = useState('')
  const [tag, setTag] = useState('')
  const [report, setReport] = useState<Report | null>(null)
  const [status, setStatus] = useState('Scanning notes…')
  const [scanning, setScanning] = useState(true)
  const [progress, setProgress] = useState('')
  const [error, setError] = useState('')
  const [queryError, setQueryError] = useState('')
  const [resultSet, setResults] = useState<{ key: string; hits: Hit[] }>({ key: '', hits: [] })
  const [timing, setElapsed] = useState<{ key: string; ms: number } | null>(null)
  const input = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLUListElement>(null)
  const scanRequest = useRef(0)
  const queryRequest = useRef(0)
  const scan = useCallback((changed: string[] = []) => {
    const request = ++scanRequest.current
    return invoke<Report>('index_notes', { changed }).then(next => {
      if (request !== scanRequest.current || next.root !== root) return
      setReport(next); setError(''); setStatus(`${next.count.toLocaleString()} notes indexed · ${(next.bytes / 1048576).toFixed(1)} MiB · scan ${((next.elapsedMs ?? 0) / 1000).toFixed(1)} s`)
    }).catch(e => { if (request === scanRequest.current) { setError(errorMessage(e)); setStatus('Scan stopped') } })
      .finally(() => { if (request === scanRequest.current) setScanning(false) })
  }, [root])
  const startScan = useCallback((changed: string[] = []) => { setScanning(true); setProgress(''); setStatus('Scanning notes…'); setError(''); void scan(changed) }, [scan])
  useEffect(() => {
    const requests = scanRequest
    void scan()
    return () => { ++requests.current }
  }, [scan])
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>
    const changed = new Set<string>()
    const subscriptions = [
      listen<string[]>('vault-changed', event => {
        if (Array.isArray(event.payload)) event.payload.forEach(path => changed.add(path))
        clearTimeout(timer)
        timer = setTimeout(() => { const paths = [...changed]; changed.clear(); startScan(paths) }, 300)
      }),
      listen<{ root: string; count: number; total: number }>('note-scan-progress', event => { if (event.payload.root === root) setProgress(event.payload.total ? `Scanning ${event.payload.count.toLocaleString()} / ${event.payload.total.toLocaleString()} notes…` : `Discovering notes · ${event.payload.count.toLocaleString()} paths checked…`) }),
    ]
    return () => { clearTimeout(timer); subscriptions.forEach(subscription => void subscription.then(unlisten => unlisten())) }
  }, [startScan, root])
  useEffect(() => { if (visible) input.current?.focus() }, [visible])
  const path = buffer?.path
  const text = buffer?.text
  const signature = JSON.stringify([query, folder, tag, path, text])
  const results = resultSet.key === signature ? resultSet.hits : []
  const elapsed = timing?.key === signature ? timing.ms : null
  useEffect(() => {
    const request = ++queryRequest.current
    const requests = queryRequest
    if (!visible) return
    const started = performance.now()
    const timer = setTimeout(() => {
      void invoke<Hit[]>('search_notes', { root, query, folder, tag, buffer: path === undefined ? null : { path, text } }).then(next => {
        if (request !== queryRequest.current) return
        setQueryError('')
        setResults({ key: signature, hits: next })
        // Two frames include the result DOM update and its paint, not just native query time.
        requestAnimationFrame(() => requestAnimationFrame(() => { if (request === queryRequest.current) setElapsed({ key: signature, ms: performance.now() - started }) }))
      }).catch(e => { if (request === queryRequest.current) setQueryError(errorMessage(e)) })
    }, 50)
    return () => { clearTimeout(timer); ++requests.current }
  }, [visible, root, query, folder, tag, report, path, text, signature])
  function keyboard(event: KeyboardEvent) {
    if (event.nativeEvent.isComposing) return
    if (event.key === 'Escape') { event.preventDefault(); onClose(); return }
    if (busy) return
    if (event.target === input.current && event.key === 'Enter' && results[0]) {
      event.preventDefault()
      onOpen(results[0].path)
      return
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key) || event.target instanceof HTMLSelectElement) return
    if (event.target === input.current && ['Home', 'End'].includes(event.key)) return
    const buttons = [...list.current?.querySelectorAll<HTMLButtonElement>('button') ?? []]
    const index = buttons.indexOf(document.activeElement as HTMLButtonElement)
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? buttons.length - 1 : index + (event.key === 'ArrowDown' ? 1 : -1)
    if (next < 0) input.current?.focus()
    else buttons[Math.min(next, buttons.length - 1)]?.focus()
    event.preventDefault()
  }
  function cancelScan() {
    const request = ++scanRequest.current
    void invoke('cancel_note_scan').then(() => { if (request === scanRequest.current) { setScanning(false); setStatus('Scan cancelled; current results retained') } })
      .catch(e => { if (request === scanRequest.current) setError(`Could not cancel scan: ${errorMessage(e)}`) })
  }
  if (!visible) return null
  return <section className="search-panel" aria-label="Note search" onKeyDown={keyboard}>
    <div className="search-controls"><input ref={input} type="search" aria-label="Search notes" placeholder="Search titles and note text…" value={query} onChange={event => setQuery(event.target.value)} /><button onClick={onClose} aria-label="Close search">×</button></div>
    <div className="search-filters"><label>Folder<select aria-label="Folder filter" value={folder} onChange={event => setFolder(event.target.value)}><option value="">All folders</option>{report?.folders.map(value => <option key={value}>{value}</option>)}</select></label><label>Tag<select aria-label="Tag filter" value={tag} onChange={event => setTag(event.target.value)}><option value="">All tags</option>{report?.tags.map(value => <option key={value}>{value}</option>)}</select></label><button onClick={() => startScan()}>Rescan notes</button>{scanning && <button onClick={cancelScan}>Cancel scan</button>}</div>
    <p className="search-status" aria-live="polite">{scanning && progress ? progress : status} · {results.length === 100 ? 'First 100 matches' : `${results.length} matches`}{elapsed !== null && ` · ${Math.round(elapsed)} ms`} · ↓/↑ navigate · Enter open · Esc close</p>
    {(error || queryError) && <p role="alert" className="error-banner">{[error, queryError].filter(Boolean).join(' · ')}</p>}
    {!!report?.diagnostics.length && <details className="scan-diagnostics"><summary>{report.diagnostics.length} notes could not be indexed</summary>{report.diagnostics.map((diagnostic, i) => <p key={i}>{diagnostic}</p>)}</details>}
    <ul ref={list} className="search-results">{results.map(hit => <li key={hit.path}><button disabled={busy} onClick={() => onOpen(hit.path)}><strong><Highlight text={hit.title} query={query} /></strong><small>{hit.path}</small><span><Highlight text={hit.context} query={query} /></span><small>{hit.tags.map(tag => `#${tag}`).join(' ')} {hit.created && <time>{hit.created}</time>}</small>{hit.diagnostics.map((message, i) => <span className="metadata-warning" key={i}>{message}</span>)}</button></li>)}</ul>
    {resultSet.key !== signature ? <p className="muted">Searching…</p> : !results.length && !scanning && <p className="muted">No matching notes. Try fewer terms or clear a filter.</p>}
  </section>
}

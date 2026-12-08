import { createPortal } from 'react-dom'
import { useEffect, useEffectEvent, useRef, useState, type KeyboardEvent } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { errorMessage } from './vault'
import { Highlight } from './SearchPanel'
import { ExtractionPanel } from './ExtractionPanel'
import { HandoffPanel } from './HandoffPanel'
import { SessionWorkPanel } from './SessionWorkPanel'
import { LessonPatterns } from './LessonPatterns'
import { SummaryPanel } from './SummaryPanel'
import { type SourceRequest } from './InsightReview'
import { SessionBrowser } from './SessionBrowser'
import { Details } from './Details'
import { dayClock } from './plain'
import { TodayView } from './TodayView'
import { ProjectsView } from './ProjectsView'
import { MissionsView } from './MissionsView'
import type { TeleportSource } from './TeleportModal'
import { harnessName, localTime, rememberConversation, sourceGroups, type Catalog, type FoundSource, type CatalogSession, type SessionView, type SessionHit as Hit } from './sessionCatalog'

type Source = { id: string; root: string }
type NoteHit = { path: string; title: string; context: string }
type Context = { stale: boolean; warning: string; messages: Hit[]; selectedId: string }
type Report = { indexed: number; skipped: number; unsupported: number; malformed: number; partial: number; bytes: number; cancelled: boolean; diagnostics: string[]; total?: number; elapsedMs?: number; lastScan?: string; lastSuccess?: string; failed?: number; refreshed?: number; indexDamaged?: boolean }
type Result = { kind: 'session'; hit: Hit } | { kind: 'note'; hit: NoteHit }

export function SessionPanel({ visible, view, onView, root, buffer, busy, onNote, onChooseVault, onTeleport, handoffRevision, sourceRequest, statusSlot }: { statusSlot?: HTMLElement | null; visible: boolean; view: SessionView; onView: (view: SessionView) => void; root: string | null; buffer: { path: string; text: string } | null; busy: boolean; onNote: (path: string, expectedRoot?: string) => void; onChooseVault?: () => void; onTeleport?: (row: TeleportSource) => void; handoffRevision?: number; onClose: () => void; sourceRequest?: SourceRequest | null }) {
  const [sources, setSources] = useState<Source[]>([])
  const [sourcesKnown, setSourcesKnown] = useState(false)
  const [found, setFound] = useState<FoundSource[]>([])
  const [report, setReport] = useState<Report | null>(null)
  const [scanning, setScanning] = useState(false)
  const [autoRefresh, setAutoRefresh] = useState(() => localStorage.getItem('tezcatl.autoRefresh') !== 'paused')
  const [progress, setProgress] = useState<Report | null>(null)
  const [query, setQuery] = useState('')
  const [scope, setScope] = useState('all')
  const [results, setResults] = useState<{ key: string; rows: Result[] }>({ key: '', rows: [] })
  const [context, setContext] = useState<Context | null>(null)
  const [error, setError] = useState('')
  const [queryError, setQueryError] = useState('')
  const [elapsed, setElapsed] = useState<{ key: string; ms: number } | null>(null)
  const [sourceBusy, setSourceBusy] = useState(false)
  const [noteRevision, setNoteRevision] = useState(0)
  const [selected, setSelected] = useState<string[]>([])
  const [handoffSessions, setHandoffSessions] = useState<string[]>([])
  const [catalogResult, setCatalogResult] = useState<{key: string; value: Catalog; error: string}>({ key: '', value: { sessions: [], warnings: [] }, error: '' })
  const [catalogRevision, setCatalogRevision] = useState(0)
  // Remounting the browser selects the remembered conversation with its filters reset.
  const [browserVersion, setBrowserVersion] = useState(0)
  const input = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLUListElement>(null)
  const contextElement = useRef<HTMLElement>(null)
  const request = useRef(0)
  const mounted = useRef(true)
  const cancelRequested = useRef(false)
  const scanRunning = useRef(false)
  const key = JSON.stringify([query, scope, root, buffer, sources.map(source=>source.id),report?.lastScan,noteRevision])
  const catalogKey = JSON.stringify([visible, sources, report, catalogRevision])
  const catalog = catalogResult.value
  const catalogLoading = visible && catalogResult.key !== catalogKey
  const catalogError = catalogResult.key === catalogKey ? catalogResult.error : ''
  const rows = results.key === key ? results.rows : []
  const poll = useEffectEvent(() => { if (sources.length && !sourceBusy) void scan(false, true) })
  useEffect(() => {
    if (!autoRefresh) return
    const timer = setInterval(poll, 30_000)
    return () => clearInterval(timer)
  }, [autoRefresh])
  // Opening Today is an explicit look: check sources at once, even while the timer is paused.
  useEffect(() => { if (visible && view === 'today') poll() }, [visible, view, sources.length])
  useEffect(() => {
    mounted.current = true
    void invoke<Source[]>('session_sources').then(value => { setSources(value); setSourcesKnown(true) }).catch(e => setError(errorMessage(e)))
    void invoke<FoundSource[]>('found_session_sources').then(value => { if (mounted.current) setFound(value ?? []) }).catch(() => {})
    void invoke<Report | null>('last_session_scan').then(setReport).catch(e => setError(errorMessage(e)))
    const subscription = listen<Report>('session-scan-progress', event => setProgress(event.payload))
    return () => { mounted.current = false; void subscription.then(stop => stop()) }
  }, [])
  useEffect(() => {
    const subscription = listen<{ root: string }>('notes-indexed', event => {
      if (event.payload.root === root) setNoteRevision(revision => revision + 1)
    })
    return () => { void subscription.then(stop => stop()) }
  }, [root])
  useEffect(() => {
    if (!visible) return
    let active = true
    void invoke<Catalog>('session_catalog').then(value => { if (active) setCatalogResult({ key: catalogKey, value, error: '' }) }).catch(e => { if (active) setCatalogResult(previous => ({ key: catalogKey, value: previous.value, error: errorMessage(e) })) })
    return () => { active = false }
  }, [visible, catalogKey])
  useEffect(() => { if (visible && view === 'evidence') input.current?.focus() }, [visible, view])
  useEffect(() => { if(context && visible) {contextElement.current?.focus();contextElement.current?.scrollIntoView?.({block:'start'})} }, [context, visible])
  useEffect(() => {
    const serial = ++request.current
    const requests = request
    if (!visible || view !== 'evidence') return
    const started = performance.now()
    const timer = setTimeout(() => {
      const notes = root && scope !== 'sessions' ? invoke<NoteHit[]>('search_notes', { root, query, folder: '', tag: '', buffer }).then(hits => hits.map(hit => ({ kind: 'note' as const, hit }))) : Promise.resolve([])
      const sessions = scope !== 'notes' ? invoke<Hit[]>('search_sessions', { query }).then(hits => hits.map(hit => ({ kind: 'session' as const, hit }))) : Promise.resolve([])
      void Promise.all([notes, sessions]).then(([notes, sessions]) => {
        if (serial !== request.current) return
        setQueryError(''); setResults({ key, rows: [...notes, ...sessions] })
        requestAnimationFrame(() => requestAnimationFrame(() => { if (serial === request.current) setElapsed({ key, ms: performance.now() - started }) }))
      }).catch(e => { if (serial === request.current) setQueryError(errorMessage(e)) })
    }, 50)
    return () => { clearTimeout(timer); ++requests.current }
  }, [visible, view, query, scope, root, key, report, sources, buffer])
  async function enable(harness: string) {
    setSourceBusy(true); setError('')
    try { await invoke('choose_session_source', {harness}); setSources(await invoke<Source[]>('session_sources')); setFound(await invoke<FoundSource[]>('found_session_sources')) }
    catch (e) { setError(errorMessage(e)) }
    finally { setSourceBusy(false) }
  }
  // One click for the harnesses' own session folders found on this computer, then a first scan.
  async function enableFound(harnesses: string[]) {
    setSourceBusy(true); setError('')
    let enabled = false
    try {
      for (const harness of harnesses) { await invoke('enable_found_source', { harness }); enabled = true }
    } catch (e) { setError(errorMessage(e)) }
    try { setSources(await invoke<Source[]>('session_sources')); setFound(await invoke<FoundSource[]>('found_session_sources')) }
    catch (e) { setError(errorMessage(e)) }
    finally { setSourceBusy(false) }
    if (enabled) void scan()
  }
  async function scan(rebuild = false, incremental = false) {
    if (scanRunning.current || sourceBusy) return
    scanRunning.current = true
    cancelRequested.current = false
    setScanning(true); setProgress(null); setError('')
    try {
      if (rebuild) { await invoke('rebuild_sessions'); setReport(null) }
      if (cancelRequested.current) return
      const next = await invoke<Report>(incremental ? 'refresh_sessions' : 'scan_sessions'); if (mounted.current) setReport(next)
      // A scan can follow a new Codex day folder, so the source list may have grown.
      const latest = await invoke<Source[]>('session_sources'); if (mounted.current) setSources(latest)
    }
    catch (e) { if (mounted.current) setError(errorMessage(e)) }
    finally { scanRunning.current = false; if (mounted.current) setScanning(false) }
  }
  async function cancel() {
    cancelRequested.current = true
    const started=performance.now()
    try { await invoke('cancel_session_scan'); setProgress(null); setError(`Cancellation acknowledged in ${Math.round(performance.now()-started)} ms; checkpoints are being retained.`) }
    catch (e) { setError(errorMessage(e)) }
  }
  async function remove(ids: string[]) {
    setSourceBusy(true)
    try { for (const id of ids) await invoke('remove_session_source', { id }); setSources(await invoke<Source[]>('session_sources')); setReport(null) }
    catch (e) { setError(errorMessage(e)) }
    finally { setSourceBusy(false) }
  }
  function draftHandoff(row: CatalogSession) { setHandoffSessions([row.id]); onView('handoffs') }
  // Continue in a new session: the same chat, written and prepared in one step on arrival.
  const [quickHandoff, setQuickHandoff] = useState(0)
  function continueHandoff(row: CatalogSession) { setHandoffSessions(ids => quickBusy.current ? ids : [row.id]); setQuickHandoff(value => value + 1); onView('handoffs') }
  // While a one-step handoff is being written, a new request keeps its chat so the run is not dropped.
  const quickBusy = useRef(false)
  // Each Summarize opens a fresh screen, even for the same chat.
  const [summaryChat, setSummaryChat] = useState<{ row: CatalogSession; opened: number } | null>(null)
  function summarize(row: CatalogSession) { setSummaryChat(previous => ({ row, opened: (previous?.opened ?? 0) + 1 })); onView('summary') }
  function open(row: Result) {
    if (busy) return
    if (row.kind === 'note') onNote(row.hit.path)
    else { setError(''); void invoke<Omit<Context, 'selectedId'>>('open_session_context', { hit: row.hit }).then(next => setContext({...next, selectedId: row.hit.id})).catch(e => setError(errorMessage(e))) }
  }
  function keyboard(event: KeyboardEvent) {
    if (view !== 'evidence' || event.nativeEvent.isComposing) return
    if (event.key === 'Escape') { event.preventDefault(); if (context) {setContext(null);input.current?.focus()} else onView('browse'); return }
    if (busy) return
    if (event.target === input.current && event.key === 'Enter') { if (rows[0]) { event.preventDefault(); open(rows[0]) } return }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return
    if (event.target === input.current && ['Home', 'End'].includes(event.key)) return
    const buttons = [...list.current?.querySelectorAll<HTMLButtonElement>('button') ?? []]
    const at = buttons.findIndex(button => button === event.target)
    if (at < 0 && event.target !== input.current) return
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? buttons.length - 1 : at + (event.key === 'ArrowDown' ? 1 : -1)
    if (next < 0) input.current?.focus(); else buttons[Math.min(next, buttons.length - 1)]?.focus()
    event.preventDefault()
  }
  const shown = scanning ? progress : report
  return <section hidden={!visible} className="session-panel" aria-label="Session workspace" onKeyDown={keyboard}>
    {visible && statusSlot && createPortal(<span className="header-freshness" aria-live="polite">{scanning ? 'Checking session files…' : report?.cancelled ? 'Last check cancelled' : report?.indexDamaged ? 'Session index damaged' : report?.failed ? `Couldn't read ${report.failed === 1 ? '1 file or folder' : `${report.failed} files or folders`}` : report?.lastScan ? `Up to date · ${dayClock(report.lastScan).replace(/^today /i, '')}` : 'Not checked yet'}{scanning && <button className="quiet-button" aria-label="Cancel session scan" onClick={() => void cancel()}>Cancel</button>}<button className="quiet-button" aria-label="Check session files now" title={report?.lastScan ? `Checked ${localTime(report.lastScan)}${report.failed && report.lastSuccess ? `. Last good check ${localTime(report.lastSuccess)}` : ''}` : undefined} disabled={!sources.length || scanning || sourceBusy} onClick={() => void scan(false, true)}>⟳</button></span>, statusSlot)}
    {error && <p role="alert" className="error-banner">{error}</p>}
    {!!report?.failed && view !== 'sources' && <button className="quiet-button" onClick={() => onView('sources')}>{report.indexDamaged ? 'See how to fix it' : "See what couldn't be read"}</button>}
    <div hidden={view !== 'today'} className="session-tool-view">{visible && view === 'today' && <TodayView onTeleport={onTeleport} catalog={catalog} loading={catalogLoading} error={catalogError} hasSources={!sourcesKnown || !!sources.length} found={found} onEnableFound={harnesses => void enableFound(harnesses)} onSources={() => onView('sources')} onProjects={() => onView('projects')} onDraft={draftHandoff} onContinue={continueHandoff} onSummarize={summarize} onRead={row => { rememberConversation(row); setBrowserVersion(value => value + 1); onView('browse') }} />}</div>
    <div hidden={view !== 'browse'} className="catalog-view"><SessionBrowser onTeleport={onTeleport} key={browserVersion} readOnOpen={browserVersion > 0} catalog={catalog} loading={catalogLoading} error={catalogError} onRefresh={() => setCatalogRevision(value => value + 1)} onSources={() => onView('sources')} onDraft={draftHandoff} onContinue={continueHandoff} onSummarize={summarize} onEvidence={hit => { onView('evidence'); open({kind:'session',hit}) }} onTool={onView} /></div>
    <div hidden={view !== 'sources'} className="session-tool-view">
    <div className="settings-view">
    <h2>Settings</h2>
    <h3 className="section-label">Session folders</h3>
    <p className="muted">Choose the folders to index. Logs stay read-only, and browsing stays on this computer. Local Codex chat titles are used when available.</p>
    <div className="source-actions"><button disabled={sourceBusy || scanning} onClick={() => void enable('codex')}>Enable Codex source…</button><button disabled={sourceBusy || scanning} onClick={() => void enable('claude')}>Enable Claude source…</button><button disabled={sourceBusy || scanning} onClick={() => void enable('antigravity')}>Enable Antigravity source…</button><button disabled={sourceBusy || scanning} onClick={() => void enable('pi')}>Enable Pi source…</button><button disabled={!sources.length || scanning || sourceBusy} onClick={() => void scan()}>Scan sessions</button></div>
    {!!found.length && <div className="found-sources"><p>Found on this computer:</p><ul className="source-list">{found.map(item => <li key={item.harness}><span title={item.root}>{harnessName(item.harness)} · {item.root}</span><button disabled={scanning || sourceBusy} onClick={() => void enableFound([item.harness])}>Enable</button></li>)}</ul></div>}
    <ul className="source-list">{sourceGroups(sources).map(group => <li key={group.ids.join()}><span title={group.days ? `${group.days} day folders` : undefined}>{group.label}</span><button disabled={scanning || sourceBusy} onClick={() => void remove(group.ids)}>Remove source</button></li>)}</ul>
    {shown && <p className="search-status" aria-live="polite">{scanning ? `Reading session files${shown.total ? ` · ${shown.indexed.toLocaleString()} passages so far` : '…'}` : shown.cancelled ? 'The last check was cancelled.' : `Up to date.${shown.lastScan ? ` Checked ${localTime(shown.lastScan)}.` : ''}`}</p>}
    {shown && !scanning && <Details summary="Index details"><p>{shown.indexed.toLocaleString()} passages indexed · {shown.skipped.toLocaleString()} non-text records skipped · {(shown.bytes / 1048576).toFixed(1)} MiB read{shown.elapsedMs !== undefined && ` in ${(shown.elapsedMs / 1000).toFixed(1)} s`}</p>{!!shown.unsupported && <p>{shown.unsupported.toLocaleString()} records were of kinds Tezcatl doesn't read (images, tool output and harness events, for example). That is expected and nothing is lost.</p>}{!!shown.malformed && <p>{shown.malformed.toLocaleString()} lines could not be read as session records.</p>}{!!shown.partial && <p>{shown.partial.toLocaleString()} unfinished lines were left for the next check.</p>}</Details>}
    {!scanning && report?.indexDamaged && <p role="alert" className="error-banner">The session index is damaged, so changed sessions can't be saved to it. Your session files are fine. Close Tezcatl, delete session-index.sqlite in its data folder and reopen it: Tezcatl rebuilds the index from your session files.</p>}
    {!!shown?.diagnostics.length && <details><summary>Problems reading files ({shown.diagnostics.length})</summary>{shown.diagnostics.map((d, i) => <p key={i}>{d}</p>)}</details>}
    <p className="muted">{catalog.sessions.filter(row => row.kind === 'main').length} chats · {catalog.sessions.filter(row => row.kind === 'worker').length} background runs · {catalog.sessions.filter(row => row.kind === 'approval').length} approval checks</p>
        <h3 className="section-label">Refresh</h3>
    <label className="settings-check"><input type="checkbox" checked={autoRefresh} onChange={e => { localStorage.setItem('tezcatl.autoRefresh', e.target.checked ? 'enabled' : 'paused'); setAutoRefresh(e.target.checked) }} /> Check session files every 30 seconds while Tezcatl is open</label>
    <h3 className="section-label">Projects</h3>
    <p className="muted">Tracked projects, plans and where they are kept are under Projects › Manage projects. Harness routing lives in a file you can edit.</p>
    <span className="today-actions"><button onClick={() => onView('projects')}>Go to Projects</button><button className="quiet-button" onClick={() => void invoke('open_routing_file').catch(e => setError(errorMessage(e)))}>Open routing file</button></span>
    <details className="index-maintenance"><summary className="section-label">Index maintenance</summary><p>Rebuild replaces the derived index. Saved handoffs and insight reviews are retained.</p><button disabled={!sources.length || scanning || sourceBusy} onClick={() => void scan(true)}>Rebuild session index</button></details>
    </div>
    </div>
    <div hidden={view !== 'evidence'} className="session-tool-view">
    <div className="page-heading"><h2>Search passages</h2><span className="heading-actions"><button className="quiet-button" onClick={() => onView('insights')}>Insights</button><button className="quiet-button" onClick={() => onView('browse')}>Back to Sessions</button></span></div><p className="muted">Advanced search across indexed evidence and notes. Up to 100 matches per group, with session passages in newest-indexed order. Browse Sessions to compare whole chats.</p>
    <div className="search-controls"><input ref={input} type="search" aria-label="Search notes and sessions" value={query} onChange={e => setQuery(e.target.value)} placeholder="Find source evidence or notes…" /><select aria-label="Search scope" value={scope} onChange={e => setScope(e.target.value)}><option value="all">All</option><option value="notes">Notes</option><option value="sessions">Sessions</option></select></div>
    <p className="search-status" aria-live="polite">{rows.length} visible matches{elapsed?.key === key && ` · ${Math.round(elapsed.ms)} ms`} · ↓/↑ navigate · Enter open · Esc back to Sessions</p>
    {queryError && <p role="alert" className="error-banner">{queryError}</p>}
    <ul ref={list} className="search-results">{rows.map(row => <li key={row.kind === 'note' ? `note:${row.hit.path}` : row.hit.id}><button disabled={busy} onClick={() => open(row)}>{row.kind === 'note' ? <><strong>Note · {row.hit.title}</strong><small>{row.hit.path}</small><span><Highlight text={row.hit.context} query={query} /></span></> : <><strong>Session · {row.hit.identity?.harness ?? 'Codex'} · {row.hit.role}</strong><small>{row.hit.project} · {row.hit.timestamp}</small><span><Highlight text={row.hit.text} query={query} /></span><small>{row.hit.path}:{row.hit.line} · {row.hit.session}</small></>}</button></li>)}</ul>
    {context && <section className="source-context" aria-label="Session source context">
      <header><h3>Source context</h3><button onClick={() => { setContext(null); input.current?.focus() }}>Close context</button></header>
      {context.messages.map(hit => <article key={hit.id} ref={hit.id === context.selectedId ? contextElement : undefined} tabIndex={hit.id === context.selectedId ? -1 : undefined} role={hit.id === context.selectedId ? 'region' : undefined} aria-label={hit.id === context.selectedId ? 'Selected source passage' : undefined}>
        <small className="block">{hit.id === context.selectedId && 'Selected · '}{hit.identity?.harness ?? 'Codex'} · {hit.role} · {hit.timestamp} · {hit.path}:{hit.line} · byte {hit.offset}</small>
        {hit.id === context.selectedId && context.warning && <p role="status">{context.warning}</p>}
        {hit.identity && <small className="block">{hit.identity.harness === 'Pi' ? 'Pi branch entry' : 'Record'} {hit.identity.record} · parent {hit.identity.parent || 'none'}{hit.identity.harness !== 'Pi' && <> · branch {hit.identity.branch || 'unknown'} · {hit.identity.sidechain ? 'sidechain' : 'main chain'}</>}</small>}
        {hit.identity?.parentSession && <small className="block">Parent session: {hit.identity.parentSession} (not opened)</small>}
        <pre>{hit.text}</pre>
        {!context.stale && <label><input type="checkbox" aria-label={`Select passage ${hit.path}:${hit.line} for extraction or handoff`} checked={selected.includes(hit.id)} disabled={!selected.includes(hit.id) && selected.length >= 8} onChange={e => setSelected(ids => e.target.checked ? [...ids, hit.id] : ids.filter(id => id !== hit.id))} /> Select for extraction or handoff</label>}
      </article>)}
      <p className="muted">Bounded indexed excerpts; Claude shows the selected record only with parent/sidechain metadata. Pi shows bounded original messages along the selected parent chain; other branches and model context replay are excluded. Adjacent records and long messages may be omitted. Images, encrypted reasoning, duplicate event summaries and non-text metadata are not searched.</p>
    </section>}
    {!!selected.length && <div className="passage-actions"><span>{selected.length} passages selected</span><button className="handoff-primary" onClick={() => onView('handoffs')}>Continue to handoff</button><button onClick={() => setSelected([])}>Clear selected passages ({selected.length})</button><button onClick={() => onView('insights')}>Review insight extraction</button></div>}
    </div>
    <div hidden={view !== 'handoffs'} className="session-tool-view"><HandoffPanel ids={selected} sessionIds={handoffSessions} candidates={catalog.sessions} onSessionIds={setHandoffSessions} root={root} onNote={onNote} onChooseVault={onChooseVault} visible={visible && view === 'handoffs'} quick={quickHandoff} onBusy={busy => { quickBusy.current = busy }} onToday={() => onView('today')} onSources={() => onView(selected.length ? 'evidence' : 'browse')} /></div>
    <div hidden={view !== 'insights'} className="session-tool-view"><ExtractionPanel ids={selected} root={root} onNote={onNote} sourceRequest={sourceRequest} onSourceClose={()=>{onView('evidence');requestAnimationFrame(()=>input.current?.focus())}} /></div>
    <div hidden={view !== 'development'} className="session-tool-view"><SessionWorkPanel purpose="development" visible={visible && view === 'development'} candidates={catalog.sessions} /></div>
    <div hidden={view !== 'lessons'} className="session-tool-view"><div className="page-heading"><h2>Lessons</h2><span className="heading-actions"><button className="quiet-button" onClick={() => onView('browse')}>Back to Sessions</button></span></div><LessonPatterns visible={visible && view === 'lessons'} onEvidence={hit => { onView('evidence'); open({kind:'session',hit}) }} /><details className="lesson-closer"><summary className="section-label">Look closer at chosen chats</summary><SessionWorkPanel purpose="lessons" visible={visible && view === 'lessons'} candidates={catalog.sessions} /></details></div>
    <div hidden={view !== 'projects'} className="session-tool-view"><ProjectsView visible={visible && view === 'projects'} /></div>
    {visible && view === 'missions' && <div className="session-tool-view"><MissionsView onTeleport={onTeleport} handoffRevision={handoffRevision} onProjects={() => onView('projects')} /></div>}
    <div hidden={view !== 'summary'} className="session-tool-view"><SummaryPanel key={summaryChat?.opened ?? 0} chat={summaryChat?.row ?? null} visible={visible && view === 'summary'} onDone={() => onView('today')} /></div>
  </section>
}


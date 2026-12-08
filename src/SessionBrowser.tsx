import { useEffect, useEffectEvent, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { SessionActivity } from './SessionActivity'
import { Details, Info, TeleportButton } from './Details'
import { fullTime, label, when } from './plain'
import { canGenerate, hasActivity, localDay, projectName, type SessionTool, rememberConversation, rememberedConversation, type Catalog, type CatalogSession, type ConversationPage, type SessionHit } from './sessionCatalog'

export function SessionBrowser({ catalog, loading, error, readOnOpen = false, onRefresh, onSources, onEvidence, onDraft, onTeleport, onContinue, onSummarize, onTool }: { catalog: Catalog; readOnOpen?: boolean; loading: boolean; error: string; onRefresh: () => void; onSources: () => void; onEvidence: (hit: SessionHit) => void; onDraft?: (row: CatalogSession) => void; onTeleport?: (row: CatalogSession) => void; onContinue?: (row: CatalogSession) => void; onSummarize?: (row: CatalogSession) => void; onTool?: (tool: SessionTool) => void }) {
  const [query, setQuery] = useState('')
  const [date, setDate] = useState('')
  const [field, setField] = useState<'started' | 'lastActive'>('started')
  const [order, setOrder] = useState('newest')
  const [harness, setHarness] = useState('all')
  const [filtersOpen, setFiltersOpen] = useState(false)
  const [kind, setKind] = useState(() => ['worker', 'approval'].includes(rememberedConversation().kind ?? '') ? 'all' : 'main')
  const [selected, setSelected] = useState<string | null>(() => rememberedConversation().id)
  const [activityId, setActivityId] = useState<string | null>(null)
  const [conversation, setConversation] = useState<{ id: string; snapshot: string; page: ConversationPage } | null>(null)
  const [readOnArrival, setReadOnArrival] = useState(readOnOpen)
  const [readState, setReadState] = useState<{id: string; pending: boolean; error: string} | null>(null)
  const serial = useRef(0)
  const detail = useRef<HTMLElement>(null)
  const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean)
  const shown = catalog.sessions.filter(row => (harness === 'all' || row.harness === harness) && (kind === 'all' || (kind === 'main' ? ['main', 'unknown'].includes(row.kind) : row.kind === kind)) && (!date || localDay(row[field]) === date) && terms.every(term => `${row.title} ${row.description} ${row.project} ${row.path} ${row.session}`.toLowerCase().includes(term)))
    .sort((a, b) => ((Date.parse(a[field]) || 0) - (Date.parse(b[field]) || 0)) * (order === 'newest' ? -1 : 1) || a.id.localeCompare(b.id))
  const active = shown.find(row => row.id === selected) ?? (selected ? null : shown[0] ?? null)
  // Pin the initial/fallback choice so a newly discovered chat cannot displace it.
  if (active && !selected) setSelected(active.id)
  const missing = !!selected && !loading && !error && !catalog.sessions.some(row => row.id === selected)
  const snapshot = JSON.stringify([active?.fingerprint, active?.lastActive, active?.passages, active?.openingEvidence, active?.latestEvidence])
  const mainCount = catalog.sessions.filter(row => row.kind === 'main').length
  const workers = catalog.sessions.filter(row => row.kind === 'worker').length
  const approvals = catalog.sessions.filter(row => row.kind === 'approval').length
  const unknown = catalog.sessions.filter(row => row.kind === 'unknown').length
  const page = conversation?.id === active?.id ? conversation?.page : null
  const newer = !!page && conversation?.snapshot !== snapshot
  const reading = readOnArrival || (readState?.id === active?.id && !!readState?.pending)
  const readError = readState?.id === active?.id ? readState?.error : ''
  const archiveEntries = active?.harness === 'Pi' || active?.harness === 'Claude Code'
  const showingActivity = !!active && activityId === active.id && hasActivity(active)
  useEffect(() => () => { ++serial.current }, [])
  useEffect(() => { if (detail.current) detail.current.scrollTop = 0 }, [active?.id])
  function choose(row: CatalogSession) { ++serial.current; setSelected(row.id); rememberConversation(row); setConversation(null); setReadOnArrival(false); setReadState(null) }
  async function read(after = 0) {
    if (!active) return
    setReadState({id: active.id, pending: true, error: ''})
    await load(active.id, after)
  }
  async function load(id: string, after: number) {
    const version = ++serial.current
    try {
      const next = await invoke<ConversationPage>('session_conversation', { id, after })
      if (version !== serial.current) return
      setConversation(previous => ({ id, snapshot, page: { ...next, messages: after && previous?.id === id ? [...previous.page.messages, ...next.messages] : next.messages } }))
    } catch (e) { if (version === serial.current) setReadState({id, pending: false, error: errorMessage(e)}) }
    finally {
      if (version === serial.current) {
        setReadOnArrival(false)
        setReadState(previous => previous ? {...previous, pending: false} : null)
      }
    }
  }
  // Today's conversation may arrive after the catalog finishes loading.
  const arrive = useEffectEvent(() => { if (active) { detail.current?.focus(); void load(active.id, 0) } })
  useEffect(() => { if (readOnArrival && active?.id) arrive() }, [readOnArrival, active?.id])
  const yesterday = (() => { const value = new Date(); value.setDate(value.getDate() - 1); return localDay(value) })()
  const kinds: Record<string, string> = { worker: 'Background runs', approval: 'Approval checks', all: 'Everything' }
  // Filters set in the drawer that are not the defaults, each with a way to clear it.
  const chips: [string, () => void][] = [
    ...(date && date !== localDay(new Date()) && date !== yesterday ? [[date, () => setDate('')] as [string, () => void]] : []),
    ...(kind !== 'main' ? [[kinds[kind] ?? kind, () => setKind('main')] as [string, () => void]] : []),
    ...(harness !== 'all' ? [[harness, () => setHarness('all')] as [string, () => void]] : []),
    ...(field !== 'started' ? [['By last active', () => setField('started')] as [string, () => void]] : []),
    ...(order !== 'newest' ? [['Oldest first', () => setOrder('newest')] as [string, () => void]] : []),
  ]
  function day(offset: number) { const value = new Date(); value.setDate(value.getDate() + offset); setDate(localDay(value)) }
  return <div className="session-browser">
    <div className="catalog-toolbar">
      <div><h2>Sessions</h2><p className="muted" title={`${workers} background runs · ${approvals} approval checks${unknown ? ` · ${unknown} unclassified` : ''}`}>{mainCount} chats{kind !== 'main' && ` · ${workers} background runs · ${approvals} approval checks`}</p></div>
      <span className="heading-actions">{onTool && <><button className="quiet-button" onClick={() => onTool('evidence')}>Search passages</button><button className="quiet-button" onClick={() => onTool('handoffs')}>Recent handoffs</button><button className="quiet-button" onClick={() => onTool('development')}>Prepare a work package</button><button className="quiet-button" onClick={() => onTool('lessons')}>Lessons</button></>}<button className="quiet-button" disabled={loading} onClick={onRefresh}>Refresh list</button></span>
    </div>
    <div className="catalog-filters">
      <label className="catalog-query">Find a session<input type="search" value={query} onChange={event => setQuery(event.target.value)} placeholder="Title, description, project or filename" /></label>
    </div>
    <div className="catalog-presets"><button aria-pressed={date === localDay(new Date())} onClick={() => day(0)}>Today</button><button aria-pressed={date === yesterday} onClick={() => day(-1)}>Yesterday</button><button aria-pressed={!date} onClick={() => setDate('')}>All dates</button><button className="quiet-button" aria-expanded={filtersOpen} onClick={() => setFiltersOpen(open => !open)}>Filters{chips.length ? ` (${chips.length})` : ''}</button>{chips.map(([name, clear]) => <button key={name} className="chip-button" aria-pressed="true" aria-label={`Clear filter: ${name}`} onClick={clear}>{name} ✕</button>)}<span role="status">{loading ? 'Reading indexed sessions…' : `${shown.length} sessions shown`}</span></div>
    {filtersOpen && <div className="catalog-filters filter-drawer" role="group" aria-label="Filters">
      <label>Session date<input type="date" value={date} onChange={event => setDate(event.target.value)} /></label>
      <label>Date and sort field<select value={field} onChange={event => setField(event.target.value as typeof field)}><option value="started">Started</option><option value="lastActive">Last active</option></select></label>
      <label>Order<select value={order} onChange={event => setOrder(event.target.value)}><option value="newest">Newest first</option><option value="oldest">Oldest first</option></select></label>
      <label>Session kind<select value={kind} onChange={event => setKind(event.target.value)}><option value="main">Chats</option><option value="worker">Background runs</option><option value="approval">Approval checks</option><option value="all">Everything</option></select></label>
      <label>Harness<select value={harness} onChange={event => setHarness(event.target.value)}><option value="all">All harnesses</option><option value="Codex">Codex</option><option value="Claude Code">Claude Code</option><option value="Antigravity">Antigravity</option><option value="Pi">Pi</option></select></label>
    </div>}
    {error && <p role="alert" className="error-banner">{error}</p>}
    {!!catalog.warnings.length && <details className="catalog-warnings"><summary>Catalog notices ({catalog.warnings.length})</summary>{catalog.warnings.map((warning, index) => <p key={index}>{warning}</p>)}</details>}
    <div className="catalog-body">
      <ul className="catalog-list" aria-label="Session catalog">{shown.map(row => <li key={row.id}><button aria-pressed={active?.id === row.id} onClick={() => choose(row)}><strong>{row.title}</strong><small>{projectName(row.project)} · {row.harness}{row.kind !== 'main' && ` · ${label(row.kind)}`}</small><span className="catalog-description">{row.description || 'No opening request found.'}</span><small title={fullTime(row[field])}>{field === 'started' ? 'Started' : 'Last active'} {when(row[field])}</small></button></li>)}</ul>
      <section ref={detail} tabIndex={-1} className="catalog-detail" aria-label="Session overview">
        {!active ? missing || !shown.length ? <div className="catalog-empty"><h3>{missing ? 'Last conversation unavailable' : catalog.sessions.length ? 'No sessions match these filters.' : 'Your indexed sessions will appear here.'}</h3><p>{missing ? 'The saved conversation is no longer in the indexed catalog. Choose another conversation from the list or manage its source.' : 'Browse main chats without a search term. Source folders and indexing are managed separately.'}</p><button onClick={onSources}>Manage sources</button></div>
          // The open session is filtered out while others match.
          : <div className="catalog-empty"><h3>Choose a session from the list.</h3><p>The session you had open is not in these results.</p></div> : <>
          <p className="catalog-kicker">{active.harness} · {label(active.kind)}</p><h2>{active.title}</h2>
          <p className="muted"><span title={fullTime(active.started)}>Started {when(active.started)}</span> · <span title={fullTime(active.lastActive)}>Last active {when(active.lastActive)}</span></p>
          {hasActivity(active) && <div className="activity-tabs"><button aria-pressed={!showingActivity} onClick={() => setActivityId(null)}>Overview</button><button aria-pressed={showingActivity} onClick={() => setActivityId(active.id)}>Activity</button></div>}
          {showingActivity && <SessionActivity key={active.id} row={active} onEvidence={onEvidence} />}
          <div hidden={showingActivity}>
          <h3>Opening request</h3><p className="catalog-excerpt">{active.description || 'No opening request found.'}</p>
          <h3>Latest reply <Info text={`Quoted from the session, not a generated summary.${archiveEntries ? ' This archive may contain alternate branches, so the last entry may not be the current state; a handoff from a Claude Code chat reads only its current branch.' : ''}`} /></h3><p className="catalog-excerpt">{active.latestMessage || 'No reply yet.'}</p>
          <div className="catalog-actions"><button className="catalog-primary" disabled={reading} onClick={() => void read()}>{archiveEntries ? 'Read archive entries' : 'Read conversation'}</button>
          <TeleportButton session={active} onTeleport={onTeleport} />
          {onContinue && canGenerate(active) && <button title="Writes a handoff with your last generation runner and model, which receive this chat's text" onClick={() => onContinue(active)}>Continue in a new session</button>}{onDraft && canGenerate(active) && <button onClick={() => onDraft(active)}>Draft handoff</button>}{onSummarize && canGenerate(active) && <button onClick={() => onSummarize(active)}>Summarize</button>}</div>
          <Details><dl><dt>Title from</dt><dd>{active.titleOrigin}</dd><dt>Project</dt><dd>{active.project || 'Unavailable'}</dd><dt>File</dt><dd>{active.path}</dd><dt>Session</dt><dd>{active.session || 'Unavailable'}</dd><dt>Indexed passages</dt><dd>{active.passages}</dd></dl>
            {active.parentSession && <p>Parent: {active.parentSession}</p>}
            {catalog.sessions.filter(row => row.parentSession === active.session && row.id !== active.id).map(row => <button className="related-session" key={row.id} onClick={() => { setHarness('all'); setKind('all'); setDate(''); setQuery(''); choose(row) }}>{label(row.kind)} · {row.title}</button>)}
          </Details>
          {readError && <p role="alert">{readError}</p>}
          {newer && <p role="status">The index has changed. Your loaded conversation is retained. <button disabled={reading} onClick={() => void read()}>Load updated conversation</button></p>}
          {page && <section className="catalog-conversation" aria-label="Indexed conversation">
            <h3>{archiveEntries ? 'Archive entries' : 'Conversation'}</h3>
            <p className="catalog-caption">{page.warning}</p>
            {!page.messages.length && <p>No indexed messages in this conversation.</p>}
            {page.messages.map(hit => <article key={hit.id}><header><strong>{hit.role === 'user' ? 'You' : 'Assistant'}</strong><small title={fullTime(hit.timestamp)}>{when(hit.timestamp)}</small></header>{archiveEntries && hit.identity && <Details><p className="catalog-caption">Record {hit.identity.record || 'unavailable'} · Parent {hit.identity.parent || 'none'}{hit.identity.sidechain && ' · Sidechain'}</p></Details>}<pre>{hit.text}</pre><button className="link-button" title={`Line ${hit.line}`} onClick={() => onEvidence(hit)}>Open source passage</button></article>)}
            {page.next !== null && <button disabled={reading || newer} onClick={() => void read(page.next!)}>Load more messages</button>}
          </section>}
          </div>
        </>}
      </section>
    </div>
  </div>
}

import { useEffect, useState } from 'react'
import welcomeMirror from './assets/welcome-mirror.webp'
import { invoke } from '@tauri-apps/api/core'
import { continuedSince, summaryLabels, type SessionSummary } from './summary'
import { canGenerate, harnessName, hasActivity, localDay, type Catalog, type FoundSource, type CatalogSession } from './sessionCatalog'
import { Info, TeleportButton } from './Details'
import { MorningCard } from './MorningCard'
import { MoreMenu } from './MoreMenu'
import { groupHealth, useProjectHealth } from './projectHealth'
import { fullTime, when } from './plain'
import { compactCount, countsText, listedProjects, otherLogs, plural, quietLogs, timeRange, type ActivityTotal, type ActivityTotals, type TodayDigest } from './today'

const lastLookKey = 'tezcatl.todayLastLook'
const choices = [['today', 'Today'], ['last24', 'Last 24 hours'], ['yesterday', 'Yesterday'], ['last7days', 'Last 7 days'], ['day', 'A chosen day']] as const
type Choice = (typeof choices)[number][0]
type WorkFilters = { repoFilter?: string; harnessFilter?: string }
type Timeline = TodayDigest & { repositories: { key: string; name: string; path: string }[]; harnesses: string[] }
type TimelineRequest = { period: string; filters: WorkFilters }

// Mounted per visit. "New" compares against the newest activity shown on earlier visits,
// so work that has not appeared yet stays new until Today displays it.

export function TodayView({ catalog, loading, error, hasSources, found = [], onEnableFound, onRead, onDraft, onTeleport, onContinue, onSummarize, onSources, onProjects }: {
  catalog: Catalog; loading: boolean; error: string; hasSources: boolean; found?: FoundSource[]; onEnableFound?: (harnesses: string[]) => void
  onRead: (row: CatalogSession) => void; onDraft: (row: CatalogSession) => void; onTeleport?: (row: CatalogSession) => void; onContinue?: (row: CatalogSession) => void; onSummarize?: (row: CatalogSession) => void; onSources: () => void; onProjects?: () => void
}) {
  const [lastLook] = useState(() => Number(localStorage.getItem(lastLookKey)) || null)
  const [choice, setChoice] = useState<Choice>('today')
  const projects = useProjectHealth()
  const [day, setDay] = useState(() => localDay(new Date()))
  const [filters, setFilters] = useState<WorkFilters>({})
  const [copying, setCopying] = useState(false)
  const [copyResult, setCopyResult] = useState<(TimelineRequest & { message: string }) | null>(null)
  useEffect(() => {
    if (loading) return
    const newest = Math.max(0, ...catalog.sessions.map(row => Date.parse(row.lastActive) || 0))
    if (newest > (Number(localStorage.getItem(lastLookKey)) || 0)) localStorage.setItem(lastLookKey, String(newest))
  }, [catalog, loading])
  // The period's projects come from Rust, the same grouping the command line and MCP print. They
  // are asked for again when the catalog reloads, and each minute so "active now" and a moving
  // "last 24 hours" stay current.
  const period = choice === 'day' ? day : choice
  const [minute, setMinute] = useState(0)
  useEffect(() => {
    const timer = setInterval(() => setMinute(value => value + 1), 60_000)
    return () => clearInterval(timer)
  }, [])
  const [digest, setDigest] = useState<(TimelineRequest & { value: Timeline }) | null>(null)
  const [failure, setFailure] = useState<(TimelineRequest & { message: string }) | null>(null)
  useEffect(() => {
    if (!period) return
    let live = true
    void invoke<Timeline>('today_view', { period, lastLook, ...filters })
      .then(value => { if (live) { setDigest({ period, filters, value }); setFailure(null) } })
      .catch((reason: { message?: string }) => { if (live) setFailure({ period, filters, message: reason?.message ?? String(reason) }) })
    return () => { live = false }
  }, [period, lastLook, catalog, minute, filters])
  const current = period && digest?.period === period ? digest : null
  const shownDigest = current?.filters === filters ? current.value : null
  const digestError = failure?.period === period && failure.filters === filters ? failure.message : ''
  const repositories = current?.value.repositories ?? []
  const harnesses = current?.value.harnesses ?? []
  const filtered = !!(filters.repoFilter || filters.harnessFilter)
  const quickContinue = choice === 'last7days' || filtered ? undefined : onContinue
  const range = shownDigest && { start: shownDigest.start, end: shownDigest.end }
  const groups = shownDigest?.groups ?? []
  const heading = !period ? 'Choose a day' : current?.value.heading ?? choices.find(([value]) => value === choice)![1]
  const listed = listedProjects(groups)
  const quiet = quietLogs(groups)
  const shown = groups.flatMap(group => group.sessions)
  const active = shown.filter(row => row.active).length
  const archives = shown.some(row => row.harness === 'Claude Code' || row.harness === 'Pi')
  // Counts are for turns and calls that started in the period.
  const counting = shown.filter(hasActivity)
  // The window is rounded to whole minutes so a moving "last 24 hours" asks again at most once a minute;
  // counts belong to the period they were asked for, so another period never shows them.
  const countWindow = range ? `${Math.floor(range.start / 60_000) * 60_000}:${Math.ceil(range.end / 60_000) * 60_000}` : ''
  const countsKey = countWindow && JSON.stringify([countWindow, counting.slice(0, 200).map(row => [row.id, row.fingerprint ?? row.lastActive])])
  const [counts, setCounts] = useState<{ window: string; values: ActivityTotals }>({ window: '', values: {} })
  useEffect(() => {
    if (!countsKey) return
    const [asked, rows] = JSON.parse(countsKey) as [string, [string, string][]]
    if (!rows.length) return
    const [from, to] = asked.split(':').map(Number)
    let live = true
    void invoke<(ActivityTotal & { id: string })[]>('activity_totals', { ids: rows.map(([id]) => id), from, to })
      .then(values => { if (live) setCounts({ window: asked, values: Object.fromEntries(values.map(({ id, ...total }) => [id, total])) }) })
      .catch(() => { /* Counts are optional; the view stays useful without them. */ })
    return () => { live = false }
  }, [countsKey])
  const totals = counts.window === countWindow ? counts.values : {}
  // Saved summaries of the listed chats; a chat active after its summary's last message has moved on.
  const summaryKey = JSON.stringify(shown.filter(canGenerate).map(row => [row.id, row.lastActive]))
  const [summaries, setSummaries] = useState<Record<string, SessionSummary>>({})
  useEffect(() => {
    const ids = (JSON.parse(summaryKey) as [string, string][]).map(([id]) => id)
    if (!ids.length) return
    let live = true
    void invoke<SessionSummary[]>('session_summaries', { ids })
      .then(values => { if (live) setSummaries(Object.fromEntries(values.map(value => [value.catalogId, value]))) })
      .catch(() => { /* Summaries are optional; Today stays useful without them. */ })
    return () => { live = false }
  }, [summaryKey])
  const counted = counting.map(row => totals[row.id]).filter(total => !!total)
  const partial = counted.length < counting.length || counted.some(total => total.tokens === null)
  const periodTokens = counted.reduce((sum, total) => sum + (total.tokens ?? 0), 0)
  const periodCalls = counted.reduce((sum, total) => sum + total.toolCalls, 0)
  const notice = copyResult?.period === period && copyResult.filters === filters ? copyResult.message : ''
  async function copy() {
    const report = (message: string) => setCopyResult({ period, filters, message })
    setCopying(true)
    report('Copying work digest…')
    try {
      let text: string
      try { text = await invoke<string>('today_markdown', { period, ...filters }) }
      catch (reason) { report(`The work log could not be built: ${(reason as { message?: string })?.message ?? String(reason)}`); return }
      try { await navigator.clipboard.writeText(text); report('Copied the work digest.') }
      catch { report('Clipboard access was unavailable.') }
    } finally { setCopying(false) }
  }
  return <section className="today" aria-label="Today">
    {choice === 'today' && <MorningCard onProjects={onProjects} />}
    <div className="today-toolbar">
      <h2>{heading}</h2>{!!listed.length && <><Info text={`Each chat shows its last assistant message, quoted from the session, not a generated summary.${archives ? ' Claude Code and Pi archives can contain alternate branches, so their last entry may not be the current state.' : ''} Sessions appear on the days they started and were last active.${counted.length ? ' Token and tool counts cover Codex, Claude Code and Antigravity chats, for turns that started in this period; background runs are not counted.' : ''}`} /></>}
      {hasSources && <div className="today-controls">
        <label>Period<select value={choice} onChange={event => { setChoice(event.target.value as Choice); setFilters({}) }}>{choices.map(([value, name]) => <option key={value} value={value}>{name}</option>)}</select></label>
        {choice === 'day' && <label>Day<input type="date" value={day} onChange={event => { setDay(event.target.value); setFilters({}) }} /></label>}
        <label>Repository<select disabled={!repositories.length && !filters.repoFilter} value={filters.repoFilter ?? ''} onChange={event => setFilters({ ...filters, repoFilter: event.target.value || undefined })}>
          <option value="">All repositories</option>
          {filters.repoFilter && !repositories.some(repo => repo.key === filters.repoFilter) && <option value={filters.repoFilter}>Unavailable repository</option>}
          {repositories.map(repo => <option key={repo.key} value={repo.key}>{repositories.some(other => other.key !== repo.key && other.name === repo.name) ? repo.path : repo.name}</option>)}
        </select></label>
        <label>Harness<select disabled={!harnesses.length && !filters.harnessFilter} value={filters.harnessFilter ?? ''} onChange={event => setFilters({ ...filters, harnessFilter: event.target.value || undefined })}>
          <option value="">All harnesses</option>
          {filters.harnessFilter && !harnesses.includes(filters.harnessFilter) && <option value={filters.harnessFilter}>{filters.harnessFilter}</option>}
          {harnesses.map(harness => <option key={harness} value={harness}>{harness}</option>)}
        </select></label>
        <button disabled={copying || !groups.length || !!digestError} onClick={() => void copy()}>Copy work digest</button>
      </div>}
      {hasSources && <span role="status">{(loading && !catalog.sessions.length) || (period && !shownDigest && !digestError) ? 'Reading indexed sessions…' : `${plural(shown.length, 'session')} in ${plural(listed.length, 'project')}${active ? ` · ${active} active now` : ''}${counted.length ? ` · ${compactCount(periodTokens)} tokens · ${plural(periodCalls, 'tool call')}${partial ? ' (partial)' : ''}` : ''}`}{notice && ` · ${notice}`}</span>}
    </div>
    {(error || digestError) && <p role="alert" className="error-banner">{error || digestError}</p>}
    {!hasSources ? <div className="catalog-empty welcome"><img className="welcome-art" src={welcomeMirror} alt="" width={180} height={180} /><h3>See your day across coding agents</h3>{found.length && onEnableFound
      ? <><p>Tezcatl found {found.map(item => harnessName(item.harness)).join(', ').replace(/, ([^,]*)$/, ' and $1')} sessions on this computer. It reads them and never changes them.</p><ul className="found-list">{found.map(item => <li key={item.harness}><strong>{harnessName(item.harness)}</strong> <span className="muted">{item.root}</span></li>)}</ul><button className="handoff-primary" onClick={() => onEnableFound(found.map(item => item.harness))}>Use {found.length === 1 ? 'this folder' : 'these folders'}</button> <button onClick={onSources}>Choose folders…</button></>
      : <><p>Enable your Claude Code, Codex, Antigravity or Pi session folders. Tezcatl reads them and never changes them.</p><button onClick={onSources}>Manage sources</button></>}</div>
      : !loading && (!period || shownDigest) && !groups.length ? <p className="muted">{filtered ? 'No session activity matches these filters.' : 'No session activity in this period.'}</p>
      : <>{listed.map(group => <section key={group.key} className="today-project" aria-label={group.name}>
        <header><h3 title={group.path || undefined}>{group.name}</h3>{(() => { const state = groupHealth(projects, group); return state && <button className={`health health-${state.tone} quiet-link`} title="Open Projects" onClick={() => onProjects?.()}><span className="health-dot" aria-hidden="true" />{state.word}</button> })()}</header>
        <ul>{group.sessions.map(row => <li key={row.id}>
          <div className="today-session"><h4>{row.title}</h4>{row.active && <span className="today-badge active">Active now</span>}{row.newSinceLastLook && <span className="today-badge">New since you last looked</span>}</div>
          <small title={`${fullTime(row.started || row.lastActive)} to ${fullTime(row.lastActive)}`}>{row.harness} · {timeRange(row)}</small>
          {totals[row.id] && <small className="today-counts">{countsText(totals[row.id])}</small>}
          {summaries[row.id] ? <SummaryNote summary={summaries[row.id]} lastActive={row.lastActive} /> : row.latestMessage ? <p className="today-last">{row.latestMessage}</p> : <p className="muted">No reply yet.</p>}
          <div className="today-actions">{quickContinue && canGenerate(row) ? <button className="handoff-primary" aria-label={`Continue in a new session: ${row.title}`} title="Writes a handoff with your last generation runner and model, which receive this chat's text" onClick={() => quickContinue(row)}>Continue</button> : <button aria-label={`Read conversation: ${row.title}`} onClick={() => onRead(row)}>Read</button>}
            <TeleportButton session={row} onTeleport={onTeleport} />
            {canGenerate(row) && <MoreMenu label={`More actions: ${row.title}`}>
              {quickContinue && <button aria-label={`Read conversation: ${row.title}`} onClick={() => onRead(row)}>Read conversation</button>}
              <button aria-label={`Draft handoff: ${row.title}`} onClick={() => onDraft(row)}>Hand off</button>
              {onSummarize && <button aria-label={`${summaries[row.id] ? 'Update summary' : 'Summarize'}: ${row.title}`} onClick={() => onSummarize(row)}>{summaries[row.id] ? 'Update summary' : 'Summarize'}</button>}
            </MoreMenu>}</div>
        </li>)}</ul>
        {otherLogs(group) && <p className="muted">Also {otherLogs(group)}</p>}
      </section>)}
        {quiet && <p className="muted">Also {quiet}.</p>}</>}
  </section>
}

function SummaryNote({ summary, lastActive }: { summary: SessionSummary; lastActive: string }) {
  const section = (key: string) => summary.sections.find(item => item.key === key)?.text
  return <div className="today-summary">
    <p>{section('state') ?? summary.summary}</p>
    <details><summary title={`${summary.runner} · ${summary.model} · ${fullTime(summary.created)}`}>Summary from {when(summary.created)}{continuedSince(summary, lastActive) ? ' · the chat has continued since' : ''}</summary>
      {(['did', 'next'] as const).map(key => section(key) && <p key={key}><strong>{summaryLabels[key]}:</strong> {section(key)}</p>)}
    </details>
  </div>
}

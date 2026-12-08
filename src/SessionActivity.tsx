import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { SessionTools, type ToolCall } from './SessionTools'
import type { CatalogSession, SessionHit } from './sessionCatalog'
import { Details, Info } from './Details'
import { fullTime, when } from './plain'

type Usage = { input: number | null; cached: number | null; output: number | null; reasoning: number | null; total: number | null }
type Turn = { id: string; state: string; started: string | null; completed: string | null; elapsedMs: number | null; ttftMs: number | null; models: string[]; usage: Usage | null; usageSource: string; firstLine: number; lastLine: number; toolCalls: number }
type Activity = { id: string; fingerprint: string; throughBytes: number; throughLine: number; lastTimestamp: string; spanMs: number | null; usage: Usage | null; usageTurns: number; models: string[]; turns: Turn[]; notices: string[]; calls: ToolCall[] }
type Context = { stale: boolean; warning: string; messages: SessionHit[] }
function count(value: number | null | undefined) { return value == null ? 'Unavailable' : value.toLocaleString() }
function duration(value: number | null | undefined) {
  if (value == null) return 'Unavailable'
  const seconds = value / 1000
  return seconds < 60 ? `${seconds.toFixed(1)} s` : seconds < 3600 ? `${(seconds / 60).toFixed(1)} min` : `${(seconds / 3600).toFixed(1)} h`
}

export function SessionActivity({ row, onEvidence }: { row: CatalogSession; onEvidence: (hit: SessionHit) => void }) {
  const [data, setData] = useState<Activity | null>(null)
  const [pending, setPending] = useState(true)
  const [error, setError] = useState('')
  const [selected, setSelected] = useState<string | null>(null)
  const [sort, setSort] = useState('chronological')
  const [mode, setMode] = useState('usage')
  const request = useRef(0)
  const contextRequest = useRef(0)
  const [context, setContext] = useState<{ key: string; data?: Context; pending: boolean; error?: string } | null>(null)
  useEffect(() => {
    const requests = request
    const contexts = contextRequest
    const serial = ++request.current
    void invoke<Activity>('session_activity', { id: row.id }).then(value => { if (serial === request.current) setData(value) }).catch(e => { if (serial === request.current) setError(errorMessage(e)) }).finally(() => { if (serial === request.current) setPending(false) })
    return () => { ++requests.current; ++contexts.current }
  }, [row.id])
  async function refresh() {
    const serial = ++request.current
    setPending(true); setError('')
    try { const value = await invoke<Activity>('session_activity', { id: row.id }); if (serial === request.current) setData(value) }
    catch (e) { if (serial === request.current) setError(errorMessage(e)) }
    finally { if (serial === request.current) setPending(false) }
  }
  const turns = data?.turns ?? []
  const active = turns.find(turn => turn.id === selected) ?? turns[0]
  const contextKey = `${data?.fingerprint}:${active?.id}`
  const shownContext = context?.key === contextKey ? context : null
  async function readTurn() {
    if (!data || !active) return
    const serial = ++contextRequest.current
    setContext({ key: contextKey, pending: true })
    try {
      const value = await invoke<Context>('activity_turn_context', { id: row.id, fingerprint: data.fingerprint, turnId: active.id })
      if (serial === contextRequest.current) setContext({ key: contextKey, pending: false, data: value })
    } catch (e) { if (serial === contextRequest.current) setContext({ key: contextKey, pending: false, error: errorMessage(e) }) }
  }
  const ordered = turns.map((turn, index) => ({ turn, number: index + 1 })).sort((a,b) => sort === 'tokens' ? (b.turn.usage?.total ?? -1) - (a.turn.usage?.total ?? -1) : sort === 'elapsed' ? (b.turn.elapsedMs ?? -1) - (a.turn.elapsedMs ?? -1) : a.number - b.number)
  const timed = turns.filter(turn => turn.elapsedMs !== null)
  return <section className="session-activity" aria-label="Session activity">
    <header><h3>Session activity</h3><button disabled={pending} onClick={() => void refresh()}>Refresh activity</button></header>
    {pending && <p role="status">Reading recorded activity…</p>}
    {error && <p role="alert">{error}</p>}
    {data && <>
      {row.fingerprint && data.fingerprint !== row.fingerprint && <p role="status">Newer indexed data is available. Refresh activity to inspect it; this snapshot is retained.</p>}
      <p className="catalog-caption"><span title={fullTime(data.lastTimestamp)}>Up to {when(data.lastTimestamp)}</span> <Info text="This chat only; background runs and approval checks are not included." /></p>
      <Details>Snapshot through line {count(data.throughLine)} · {count(data.throughBytes)} bytes</Details>
      <div className="activity-tabs"><button aria-pressed={mode === 'usage'} onClick={() => setMode('usage')}>Usage and turns</button><button aria-pressed={mode === 'tools'} onClick={() => setMode('tools')}>Tools</button></div>
      <div hidden={mode !== 'tools'}><SessionTools key={data.fingerprint} id={row.id} fingerprint={data.fingerprint} calls={data.calls ?? []} selectedTurn={active?.id} onTurn={id => { setSelected(id); setMode('usage') }} /></div>
      <div hidden={mode !== 'usage'}>
      <p>Usage available for {data.usageTurns} of {turns.length} turns · {turns.filter(turn => turn.state === 'completed').length} completed · {turns.filter(turn => turn.state === 'in progress').length} in progress</p>
      <dl className="activity-totals"><div><dt>Input tokens</dt><dd aria-label="Recorded input tokens">{count(data.usage?.input)}</dd></div><div><dt>Cached input</dt><dd aria-label="Cached input tokens">{count(data.usage?.cached)}</dd></div><div><dt>Output tokens</dt><dd>{count(data.usage?.output)}</dd></div><div><dt>Reasoning output</dt><dd>{count(data.usage?.reasoning)}</dd></div></dl>
      <p className="catalog-caption">Models: {data.models.join(', ') || 'Unavailable'} <Info text="Cached tokens are part of input; reasoning tokens are part of output. Totals cover the records that have them." /></p>
      <p>Session span: {duration(data.spanMs)} · Sum of recorded turn durations: {timed.length ? duration(timed.reduce((total,turn) => total + turn.elapsedMs!, 0)) : 'Unavailable'} ({timed.length} timed turns)</p>
      {!!data.notices.length && <details open><summary>Coverage notices ({data.notices.length})</summary>{data.notices.map((notice,i) => <p className="catalog-caption" key={i}>{notice}</p>)}</details>}
      <label>Sort turns<select value={sort} onChange={e => setSort(e.target.value)}><option value="chronological">File order</option><option value="tokens">Most tokens</option><option value="elapsed">Longest duration</option></select></label>
      <div className="activity-table"><table><thead><tr><th>Turn</th><th>Total tokens</th><th>Recorded elapsed</th><th>Tools</th><th>Status</th></tr></thead><tbody>{ordered.map(({turn,number}) => <tr key={turn.id}><th><button aria-pressed={active?.id === turn.id} onClick={() => setSelected(turn.id)}>Turn {number}{turn.started ? ` · ${when(turn.started)}` : ''}</button></th><td>{count(turn.usage?.total)}</td><td>{duration(turn.elapsedMs)}</td><td>{count(turn.toolCalls)}</td><td>{turn.state}</td></tr>)}</tbody></table></div>
      {!turns.length && <p>No turn activity records were found in this snapshot.</p>}
      {active && <section aria-label="Selected turn" className="activity-turn"><h4>Turn {turns.indexOf(active) + 1} · {active.state}</h4><p>{active.models.join(', ') || 'Model unavailable'}</p><Details>Source lines {active.firstLine}–{active.lastLine}</Details>
        {active.usage ? <p>Input {count(active.usage.input)} (cached {count(active.usage.cached)}) · Output {count(active.usage.output)} (reasoning {count(active.usage.reasoning)}) · {active.usageSource}</p> : <p>Usage unavailable</p>}
        <p>Recorded elapsed: {duration(active.elapsedMs)} · Time to first token: {duration(active.ttftMs)}</p>
        <p>Turn throughput: {active.elapsedMs && active.usage?.output != null ? `${(active.usage.output / (active.elapsedMs / 1000)).toFixed(1)} output tokens/s` : 'Unavailable'} <Info text="Throughput includes tools and waits, so it is not the model's decoding speed. Overlapping turns do not add up to the session's wall time." /></p>
        <button disabled={shownContext?.pending} onClick={() => void readTurn()}>Read this turn</button>
        {shownContext?.pending && <p role="status">Reading turn passages…</p>}
        {shownContext?.error && <p role="alert">{shownContext.error}</p>}
        {shownContext?.data && <div className="catalog-conversation"><p className="catalog-caption">{shownContext.data.warning}</p>{shownContext.data.messages.map(hit => <article key={hit.id}><strong>{hit.role}</strong><pre>{hit.text}</pre><button onClick={() => onEvidence(hit)}>Open source passage · line {hit.line}</button></article>)}{!shownContext.data.messages.length && <p>No indexed conversation passages are available for this turn.</p>}</div>}
      </section>}
      </div>
    </>}
  </section>
}

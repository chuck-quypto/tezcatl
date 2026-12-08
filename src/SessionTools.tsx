import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'

export type ToolCall = { id: string; name: string; category: string; turnId: string; started: string | null; completed: string | null; elapsedMs: number | null; call: { line: number }; result: { line: number } | null }
type Source = { name: string; callLine: number; resultLine: number | null; call: string; result: string | null; warning: string }
export function SessionTools({ id, fingerprint, calls, selectedTurn, onTurn }: { id: string; fingerprint: string; calls: ToolCall[]; selectedTurn?: string; onTurn: (id: string) => void }) {
  const [scope, setScope] = useState('all')
  const [name, setName] = useState('')
  const [sort, setSort] = useState('source')
  const [limit, setLimit] = useState(200)
  const [source, setSource] = useState<Source | null>(null)
  const [pending, setPending] = useState(false)
  const [error, setError] = useState('')
  const request = useRef(0)
  useEffect(() => { const requests = request; return () => { ++requests.current } }, [])
  const scoped = calls.filter(call => scope === 'all' || call.turnId === selectedTurn)
  const names = [...new Set(scoped.map(call => call.name))].sort()
  const shown = scoped.filter(call => !name || call.name === name).sort((a,b) => sort === 'elapsed' ? (b.elapsedMs ?? -1) - (a.elapsedMs ?? -1) : a.call.line - b.call.line)
  async function open(callId: string) {
    const serial = ++request.current
    setPending(true); setError(''); setSource(null)
    try { const value = await invoke<Source>('activity_call_context', { id, fingerprint, callId }); if (serial === request.current) setSource(value) }
    catch (e) { if (serial === request.current) setError(errorMessage(e)) }
    finally { if (serial === request.current) setPending(false) }
  }
  return <section aria-label="Recorded tools">
    <p>{calls.length.toLocaleString()} recorded calls · {calls.filter(call => call.result).length.toLocaleString()} with a recorded result · {calls.filter(call => !call.result).length.toLocaleString()} pending or result unavailable</p>
    <p className="catalog-caption">Nested operations inside exec are not separately recorded. Call-to-result elapsed time can include waits and overlap other calls; durations are not summed as wall time. A result record does not establish success.</p>
    <div className="activity-tool-filters"><label>Calls from<select value={scope} onChange={e => { setScope(e.target.value); setName(''); setLimit(200) }}><option value="all">All turns</option><option value="selected" disabled={!selectedTurn}>Selected turn</option></select></label><label>Tool name<select value={name} onChange={e => { setName(e.target.value); setLimit(200) }}><option value="">All tools</option>{names.map(value => <option key={value}>{value}</option>)}</select></label><label>Call order<select value={sort} onChange={e => setSort(e.target.value)}><option value="source">File order</option><option value="elapsed">Longest elapsed first</option></select></label></div>
    <div className="activity-table"><table aria-label="Tool breakdown"><thead><tr><th>Tool</th><th>Category</th><th>Calls</th></tr></thead><tbody>{names.map(value => <tr key={value}><th>{value}</th><td>{scoped.find(call => call.name === value)?.category}</td><td>{scoped.filter(call => call.name === value).length}</td></tr>)}</tbody></table></div>
    <p>{Math.min(limit,shown.length)} of {shown.length} matching calls shown</p>
    <div className="activity-table"><table aria-label="Tool calls"><thead><tr><th>Tool / source</th><th>Call to result</th><th>Result</th><th>Turn</th></tr></thead><tbody>{shown.slice(0,limit).map(call => <tr key={call.id}><th>{call.name}<br /><button disabled={pending} onClick={() => void open(call.id)}>Open call at line {call.call.line}</button></th><td>{call.elapsedMs === null ? 'Unavailable' : `${(call.elapsedMs / 1000).toFixed(2)} s`}</td><td>{call.result ? `Recorded · line ${call.result.line}` : 'Pending / unavailable'}</td><td><button onClick={() => onTurn(call.turnId)}>View turn</button></td></tr>)}</tbody></table></div>
    {shown.length > limit && <button onClick={() => setLimit(value => value + 200)}>Show more calls</button>}
    {!shown.length && <p>No recorded calls match this selection.</p>}
    {pending && <p role="status">Reading bounded source records…</p>}{error && <p role="alert">{error}</p>}
    {source && <section className="activity-turn" aria-label="Tool source records"><h4>{source.name}</h4><p>{source.warning}</p><h5>Call · line {source.callLine}</h5><pre>{source.call}</pre><h5>Result{source.resultLine !== null && ` · line ${source.resultLine}`}</h5><pre>{source.result ?? 'No result record is available in this snapshot.'}</pre></section>}
  </section>
}

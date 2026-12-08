import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { Details } from './Details'
import { when } from './plain'
import { type SessionHit } from './sessionCatalog'

type Tried = { fix: string; note: string; since: number; ended: number; verdict: string }
type State = { state: string; since: number; fix: string; note: string; history: Tried[] }
type Signal = { kind: string; quote: string; project: string; hit: SessionHit }
export type Pattern = { topic: string; title: string; about: string; count: number; sessions: number; projects: string[]; days: number; waits: number; cost: number; signals: Signal[]; state: State; verdict: string | null; before: number; after: number; suggestedFix: string; prompt: string }

const fixes: Record<string, string> = { rule: 'A written rule', session: 'A root-cause session', setting: 'A setting or tool change', decision: 'A decision from you' }
const kinds: Record<string, string> = { pushback: 'You pushed back', repeat: 'You repeated yourself', stall: 'You checked on stalled work', revert: 'You asked to undo', handoff: 'The agent handed you a step' }
const verdicts: Record<string, string> = { tooEarly: 'Too early to tell. Tezcatl judges a fix after two weeks.', working: 'Working: it stopped or dropped well below its old rate.', partly: 'Partly working: it happens less, but still costs you time.', notWorking: 'Not working: it is happening at its old rate.' }
const day = (seconds: number) => new Date(seconds * 1000).toLocaleDateString()
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`

export function LessonPatterns({ visible, onEvidence }: { visible: boolean; onEvidence: (hit: SessionHit) => void }) {
  const [patterns, setPatterns] = useState<Pattern[] | null>(null)
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  const [revision, setRevision] = useState(0)
  useEffect(() => {
    if (!visible) return
    let live = true
    invoke<Pattern[]>('lesson_patterns').then(value => { if (live) { setPatterns(value); setError('') } }).catch(e => { if (live) setError(errorMessage(e)) })
    return () => { live = false }
  }, [visible, revision])
  async function decide(topic: string, value: string, fix = '', note = '', until: number | null = null) {
    setStatus('')
    try { await invoke('set_lesson_pattern', { topic, value, fix, note, until }); setRevision(r => r + 1) } catch (e) { setError(errorMessage(e)) }
  }
  async function copy(pattern: Pattern) {
    try { await navigator.clipboard.writeText(pattern.prompt); setStatus(`Copied the root-cause session prompt for "${pattern.title}". Paste it into a new session.`) } catch (e) { setError(errorMessage(e)) }
  }
  return <section className="lesson-patterns" aria-label="Recurring patterns">
    <p>Tezcatl looks through your recent chats for moments where you corrected an agent, checked on stalled work, or were handed a step to do yourself. It groups them by what they are about and ranks them by what they cost you. A pattern appears once it shows up in two chats or on two days. This runs on this computer and sends nothing anywhere.</p>
    {error && <p role="alert" className="error-banner">{error}</p>}
    {status && <p role="status">{status}</p>}
    {patterns === null && !error && <p role="status">Looking for recurring patterns…</p>}
    {patterns?.length === 0 && <p>No recurring patterns in the last 60 days.</p>}
    {patterns?.map(pattern => <PatternCard key={pattern.topic} pattern={pattern} onDecide={decide} onCopy={() => void copy(pattern)} onEvidence={onEvidence} />)}
  </section>
}

function PatternCard({ pattern, onDecide, onCopy, onEvidence }: { pattern: Pattern; onDecide: (topic: string, value: string, fix?: string, note?: string, until?: number | null) => Promise<void>; onCopy: () => void; onEvidence: (hit: SessionHit) => void }) {
  const [fix, setFix] = useState(pattern.suggestedFix)
  // A refreshed pattern can escalate its suggestion; the choice follows it.
  const [suggested, setSuggested] = useState(pattern.suggestedFix)
  if (suggested !== pattern.suggestedFix) { setSuggested(pattern.suggestedFix); setFix(pattern.suggestedFix) }
  const [note, setNote] = useState('')
  const [adopting, setAdopting] = useState(false)
  const { state } = pattern
  const watching = state.state === 'watching'
  const where = pattern.projects.length ? ` across ${pattern.projects.join(', ')}` : ''
  return <article className="lesson-pattern" aria-label={pattern.title}>
    <header><h3>{pattern.title}</h3>{watching && <span className="pattern-badge">Watching</span>}{state.state === 'wontfix' && <span className="pattern-badge">Won't fix</span>}</header>
    <p className="muted">{pattern.about}</p>
    <p>Seen {plural(pattern.count, 'time')} in {plural(pattern.sessions, 'chat')}{where}, on {plural(pattern.days, 'day')}.{pattern.waits > 0 && ` Work waited on you ${plural(pattern.waits, 'time')}.`}</p>
    {watching && <p className="pattern-verdict"><strong>Trying {fixes[state.fix]?.toLowerCase()} since {day(state.since)}{state.note && ` (${state.note})`}.</strong> {verdicts[pattern.verdict ?? 'tooEarly']} {pattern.verdict && pattern.verdict !== 'tooEarly' && `${pattern.before} times in the month before, ${pattern.after} since.`}</p>}
    {state.state === 'wontfix' && state.note && <p className="muted">Reason: {state.note}</p>}
    {!!state.history.length && <Details summary="Fixes already tried"><ul>{state.history.map((tried, i) => <li key={i}>{fixes[tried.fix]} from {day(tried.since)} to {day(tried.ended)}{tried.note && ` (${tried.note})`}: {verdicts[tried.verdict] ?? tried.verdict}</li>)}</ul></Details>}
    {(pattern.verdict === 'notWorking' || pattern.verdict === 'partly') && <p className="pattern-next">This fix has not stopped the pattern. Next, try {fixes[pattern.suggestedFix].toLowerCase()} rather than rewording the same fix.</p>}
    {!watching && state.state !== 'wontfix' && <p className="pattern-next">Suggested fix: {fixes[pattern.suggestedFix].toLowerCase()}.{pattern.suggestedFix === 'session' && ' Start a session with the prompt below to find the root cause before writing any rule.'}</p>}
    <Details summary={`Evidence (${pattern.signals.length} most recent)`}><ul className="pattern-evidence">{pattern.signals.map(signal => <li key={signal.hit.id}><small>{kinds[signal.kind] ?? signal.kind} · {signal.project || 'Unknown project'} · {when(signal.hit.timestamp)}</small><q>{signal.quote}</q><button className="link-button" onClick={() => onEvidence(signal.hit)}>Open source passage</button></li>)}</ul></Details>
    <Details summary="Root-cause session prompt"><pre className="pattern-prompt">{pattern.prompt}</pre></Details>
    <div className="pattern-actions">
      <button className="handoff-primary" onClick={onCopy}>Copy root-cause session prompt</button>
      {!adopting && <button onClick={() => setAdopting(true)}>{watching ? 'Try a different fix' : 'I adopted a fix'}</button>}
      {state.state === 'open' && <><button className="quiet-button" onClick={() => void onDecide(pattern.topic, 'snoozed', '', '', Math.floor(Date.now() / 1000) + 7 * 86400)}>Snooze a week</button><button className="quiet-button" onClick={() => void onDecide(pattern.topic, 'wontfix', '', note)}>Won't fix</button></>}
      {state.state !== 'open' && <button className="quiet-button" onClick={() => void onDecide(pattern.topic, 'open')}>Reopen</button>}
    </div>
    {adopting && <div className="pattern-adopt" role="group" aria-label="Adopted fix">
      <label>Kind of fix<select value={fix} onChange={e => setFix(e.target.value)}>{Object.entries(fixes).map(([value, name]) => <option key={value} value={value}>{name}</option>)}</select></label>
      <label>What you changed and where (optional)<input value={note} maxLength={2000} onChange={e => setNote(e.target.value)} placeholder="Shared permissions rule in AGENTS.md" /></label>
      <button onClick={() => void onDecide(pattern.topic, 'watching', fix, note).then(() => setAdopting(false))}>Start watching</button><button className="quiet-button" onClick={() => setAdopting(false)}>Cancel</button>
      <p className="muted">Tezcatl keeps counting this pattern and tells you after two weeks whether the fix is holding.</p>
    </div>}
  </article>
}

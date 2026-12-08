import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { localTime, type CatalogSession } from './sessionCatalog'
import { InputPreview, type Preview, type Result } from './SessionWorkPanel'
import { RunnerChoice } from './RunnerChoice'
import { runnerInfo, useRunnerChoice } from './runner'
import { summaryLabels, type SessionSummary } from './summary'

// A short generated summary of one chat: review the exact frozen input, generate through the
// chosen runner, then read it here and on Today. Like other generations, it runs only on request.
export function SummaryPanel({ chat, visible, onDone }: { chat: CatalogSession | null; visible: boolean; onDone: () => void }) {
  const [preview, setPreview] = useState<{ chat: string; value: Preview } | null>(null)
  const [result, setResult] = useState<Result | null>(null)
  const [busy, setBusy] = useState(false)
  const [running, setRunning] = useState(false)
  const [status, setStatus] = useState('')
  const [error, setError] = useState('')
  const choice = useRunnerChoice()
  const locked = useRef(false)
  const [saved, setSaved] = useState<Result | null>(null)
  const chatId = chat?.id
  useEffect(() => {
    if (!chatId) return
    let live = true
    void invoke<SessionSummary[]>('session_summaries', { ids: [chatId] })
      .then(async rows => { if (live && rows[0]) { const result = await invoke<Result>('work_result', { id: rows[0].resultId }); if (live) setSaved(result) } })
      .catch(() => { /* Without a saved summary the screen offers a new one. */ })
    return () => { live = false }
  }, [chatId])
  if (!visible) return null
  if (!chat) return <section className="session-work" aria-label="Session summary"><p>Choose <strong>Summarize</strong> on a Codex, Claude Code or Antigravity main chat in Today or Sessions.</p></section>
  const current = preview?.chat === chat.id ? preview.value : null
  const shown = result && preview?.chat === chat.id ? result : !preview ? saved : null
  const item = shown?.items[0]
  async function action(work: () => Promise<void>) {
    if (locked.current) return
    locked.current = true; setBusy(true); setError(''); setStatus('')
    try { await work() } catch (e) { setError(errorMessage(e)) }
    finally { locked.current = false; setBusy(false) }
  }
  async function review() {
    setResult(null); setSaved(null); choice.reset()
    setPreview({ chat: chat!.id, value: await invoke<Preview>('preview_summary', { id: chat!.id }) })
  }
  async function generate() {
    if (!current) return
    setRunning(true); setStatus('Summarizing the reviewed input…')
    try {
      setResult(await invoke<Result>('generate_work', { inputId: current.id, model: choice.model, runner: choice.runner }))
      choice.remember(); setStatus('Saved. It now shows on Today for this chat.')
    } catch (e) { if (choice.untested(e)) setStatus(''); else throw e }
    finally { setRunning(false) }
  }
  async function reject() {
    if (!shown) return
    const next = await invoke<Result>('review_work_item', { id: shown.id, revision: shown.revision, index: 0, stateValue: 'rejected' })
    if (shown === saved) setSaved(next); else setResult(next)
    setStatus('Summary rejected; Today no longer shows it.')
  }
  return <section className="session-work" aria-label="Session summary">
    <h2>Summarize {chat.title}</h2>
    <p className="muted">{chat.harness} · {chat.project} · last active {localTime(chat.lastActive)}</p>
    {!shown && <>
      <button disabled={busy} onClick={() => void action(review)}>Review input</button>
      {current && <>
        <InputPreview input={current} />
        <p>Generation sends this chat's text to the {runnerInfo(choice.runner).service} and consumes subscription allowance.</p>
        <RunnerChoice {...choice.props} modelLabel="Generation model" disabled={busy} />
        <button className="handoff-primary" disabled={busy || !choice.ready || !choice.model.trim() || current.sources.some(source => !!source.coverageGaps)} onClick={() => void action(generate)}>Generate summary</button>
      </>}
    </>}
    {running && <button onClick={() => { void invoke('cancel_extraction').then(() => setStatus('Cancellation requested.')).catch(e => setError(errorMessage(e))) }}>Cancel generation</button>}
    {shown && item && <article className="session-summary">
      <h3>{item.title}</h3>
      <p>{shown.summary}</p>
      <dl>{item.sections.map(section => <div key={section.key}><dt>{summaryLabels[section.key] ?? section.key}</dt><dd>{section.text}</dd></div>)}</dl>
      <small>{shown.runner ?? 'Codex'} · {shown.model} · {localTime(shown.created)} · {item.state === 'rejected' ? 'rejected' : 'generated, quotes checked against the chat'}</small>
      <details><summary>Supporting passages ({item.evidence.length})</summary>{item.evidence.map((evidence, at) => <blockquote key={at}>{evidence.quote}</blockquote>)}</details>
      {item.state !== 'rejected' && <button disabled={busy} onClick={() => void action(reject)}>Reject summary</button>}
      {shown === saved && <button disabled={busy} onClick={() => void action(review)}>Summarize again</button>}
    </article>}
    <button onClick={onDone}>Back to Today</button>
    {status && <p role="status">{status}</p>}{error && <p role="alert">{error}</p>}
  </section>
}

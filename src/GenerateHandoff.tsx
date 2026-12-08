import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { MaskedNotice } from './MaskedNotice'
import type { Draft, Review } from './HandoffPanel'
import type { Passage } from './InsightReview'
import { canGenerate, localTime, type CatalogSession } from './sessionCatalog'
import { RunnerChoice } from './RunnerChoice'
import { preferredModel, preferredRunner, runnerInfo, untestedRunner, useRunnerChoice, type RunnerStatus } from './runner'

type Preview = { id: string; primaryId?: string; version?: string; requestBytes: number; masking?: string | null; sources: { catalogId: string; title: string; project: string; throughLine: number; throughBytes: number; prefixHash: string; lastTimestamp: string; notices: string[]; coverageGaps?: number; messages: { evidence: Passage; phase: string }[] }[] }

export function GenerateHandoff({ ids, candidates = [], onSelection, onDraft, onBusy, onPrepared, autoStart = 0, onAutoStarted }: { ids: string[]; candidates?: CatalogSession[]; onSelection?: (ids: string[]) => void; onDraft: (draft: Draft, activate: boolean) => void; onBusy: (busy: boolean) => void; onPrepared?: (review: Review) => void; autoStart?: number; onAutoStarted?: () => void }) {
  const [preview, setPreview] = useState<{ key: string; value: Preview } | null>(null)
  const choice = useRunnerChoice()
  const [loading, setLoading] = useState(false)
  const [running, setRunning] = useState(false)
  const [status, setStatus] = useState('')
  const [error, setError] = useState('')
  const key = JSON.stringify(ids)
  const selection = useRef(key)
  const serial = useRef(0)
  const mounted = useRef(true)
  // One-step runs are numbered on their own, so a new chat selection does not drop a finished run.
  const quickSerial = useRef(0)
  const current = preview?.key === key ? preview.value : null
  useEffect(() => { selection.current = key; ++serial.current }, [key])
  useEffect(() => { const requests = serial; mounted.current = true; return () => { mounted.current = false; ++requests.current } }, [])
  async function review() {
    const request = ++serial.current
    setLoading(true); setError(''); setPreview(null); setStatus(''); choice.reset()
    try {
      const value = await invoke<Preview>('preview_handoff_generation', { ids })
      if (request !== serial.current) return
      setPreview({ key, value })
    } catch (e) { if (request === serial.current) setError(errorMessage(e)) }
    finally { if (mounted.current) setLoading(false) }
  }
  async function generate() {
    if (!current) return
    setRunning(true); onBusy(true); setError(''); setStatus('Generating from the reviewed snapshot…')
    try {
      const draft = await invoke<Draft>('generate_handoff', { previewId: current.id, model: choice.model, runner: choice.runner })
      choice.remember()
      if (mounted.current) { onDraft(draft, selection.current === key); setStatus('Draft saved. Review its claims and supporting passages before use.') }
    } catch (e) {
      if (mounted.current) { if (!choice.untested(e)) setError(errorMessage(e)); setStatus('') }
    }
    finally { if (mounted.current) setRunning(false); onBusy(false) }
  }
  // The common continuation in one step: the last runner and model write a handoff from the primary
  // chat, which is prepared ready to copy. The full steps below stay for choosing them.
  async function quickContinue() {
    if (!onPrepared) return
    const request = ++quickSerial.current
    const chats = ids
    setRunning(true); onBusy(true); setError(''); setPreview(null); choice.reset()
    try {
      const runner = preferredRunner()
      const info = runnerInfo(runner)
      setStatus(`Checking ${info.label}…`)
      const status = await invoke<RunnerStatus>(info.statusCommand)
      const model = preferredModel(runner, status.model).trim()
      if (!model) throw Error(`No ${info.label} model is remembered or configured. Use Review session input once to choose a model; it is remembered after a run.`)
      setStatus('Reading the chat…')
      const value = await invoke<Preview>('preview_handoff_generation', { ids: chats })
      if (value.sources.some(source => !!source.coverageGaps)) throw Error('Some of this chat could not be read. Use Review session input to see which messages.')
      setStatus(`Writing the handoff with ${info.label} · ${model}…`)
      const draft = await invoke<Draft>('generate_handoff', { previewId: value.id, model, runner })
      setStatus('Preparing the handoff…')
      const review = await invoke<Review>('prepare_handoff', { id: draft.id, revision: draft.revision })
      if (mounted.current && request === quickSerial.current) { setStatus(''); onPrepared(review) }
    } catch (e) {
      if (mounted.current && request === quickSerial.current) { setStatus(''); setError(untestedRunner(e) ? `${errorMessage(e)} Use Review session input to accept this version.` : errorMessage(e)) }
    } finally { if (mounted.current) setRunning(false); onBusy(false) }
  }
  useEffect(() => {
    if (!autoStart) return
    // Runs once per request; the parent clears the request as soon as it starts.
    const timer = setTimeout(() => { onAutoStarted?.(); void quickContinue() })
    return () => clearTimeout(timer)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoStart])
  async function cancel() {
    try { await invoke('cancel_extraction'); setStatus('Cancellation requested; waiting for the process to stop.') }
    catch (e) { setError(errorMessage(e)) }
  }
  return <section aria-label="Generate a handoff" className="handoff-generation">
    {onPrepared && <div className="handoff-quick"><button className="handoff-primary" disabled={loading || running} onClick={() => void quickContinue()}>Continue in a new session</button><p className="muted">One step: {runnerInfo(preferredRunner()).label} writes a handoff from {ids.length === 1 ? 'this chat' : 'the selected chats'} (where it stands and its stated next steps) with your last model, ready to copy. This sends the {ids.length === 1 ? "chat's" : "chats'"} text to the {runnerInfo(preferredRunner()).service}.</p></div>}
    <p>{onPrepared ? 'Or draft step by step' : 'Draft'} from {ids.length} selected session{ids.length === 1 ? '' : 's'}. Review the frozen input before sending it.</p>
    <p>The primary chat sets the objective, current state and next action. Related chats supply relevant background.</p>
    {onSelection && <label>Primary session<select disabled={loading || running} value={ids[0] ?? ''} onChange={event => onSelection([event.target.value, ...ids.filter(id => id !== event.target.value)])}>{ids.map(id => <option key={id} value={id}>{candidates.find(row => row.id === id)?.title ?? id}</option>)}</select></label>}
    {onSelection && <fieldset disabled={loading || running}><legend>Selected main chats (up to five)</legend><ul>{ids.map(id => { const title = candidates.find(row => row.id === id)?.title ?? id; return <li key={id}>{title} <button disabled={ids.length === 1} onClick={() => onSelection(ids.filter(value => value !== id))}>Remove {title}</button></li> })}</ul><label>Add a related session<select value="" disabled={ids.length >= 5} onChange={event => { if (event.target.value) onSelection([...ids, event.target.value]) }}><option value="">Choose a main chat…</option>{candidates.filter(row => canGenerate(row) && !ids.includes(row.id)).map(row => <option key={row.id} value={row.id}>{row.title} · {localTime(row.lastActive)}</option>)}</select></label></fieldset>}
    <button disabled={loading || running} onClick={() => void review()}>Review session input</button>
    {loading && <p role="status">Preparing the full selected messages…</p>}
    {current && <>
      <p>Reviewed primary: {current.sources.find(source => source.catalogId === current.primaryId)?.title ?? candidates.find(row => row.id === current.primaryId)?.title ?? 'Unspecified in this saved input'} · {current.version ?? 'handoff-v1'}</p>
      <p>{current.sources.reduce((sum, source) => sum + source.messages.length, 0)} messages · {current.requestBytes.toLocaleString()} request bytes</p>
      <MaskedNotice notice={current.masking} />
      {current.sources.map(source => <details key={source.catalogId}><summary>{source.title} · {source.messages.length} messages · through {source.lastTimestamp}</summary><p>{source.project} · through line {source.throughLine}</p>{source.notices.map((notice, i) => <p key={i}>{notice}</p>)}<details><summary>Exact selected text</summary>{source.messages.map(({ evidence: passage, phase }) => <article key={passage.id}><small>{passage.role} · {phase} · {passage.path}:{passage.line}</small><pre>{passage.text}</pre></article>)}</details></details>)}
      <p>Generation sends this selected text to the {runnerInfo(choice.runner).service} and consumes subscription allowance. It creates a new private draft for your review.</p>
      <RunnerChoice {...choice.props} modelLabel="Generation model" disabled={running} />
      <button className="handoff-primary" disabled={running || loading || !choice.ready || !choice.model.trim() || current.sources.some(source => !!source.coverageGaps)} onClick={() => void generate()}>Generate draft</button>
    </>}
    {running && <button onClick={() => void cancel()}>Cancel generation</button>}
    {status && <p role="status">{status}</p>}{error && <p role="alert">{error}</p>}
  </section>
}

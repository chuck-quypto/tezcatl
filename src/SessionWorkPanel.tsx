import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { canGenerate, localTime, projectKey, type CatalogSession, type SessionHit } from './sessionCatalog'
import { MaskedNotice } from './MaskedNotice'
import { RunnerChoice } from './RunnerChoice'
import { runnerInfo, useRunnerChoice } from './runner'

type Section = { key: string; text: string }
type Content = { title: string; sections: Section[] }
type Item = Content & { state: string; ownerEdited: boolean; answers?: string; original: Content; evidence: { source: SessionHit; quote: string; sessionTitle: string }[] }
export type Result = { id: string; revision: number; purpose: string; inputId: string; created: string; model: string; runner?: string; version: string; summary: string; items: Item[]; notices: string[] }
export type Preview = { id: string; purpose: string; primaryId: string; brief: string; modelPreferences: string; version: string; prompt: string; requestBytes: number; masking?: string | null; sources: { catalogId: string; title: string; project: string; throughLine: number; lastTimestamp: string; coverageGaps?: number; notices: string[]; messages: { evidence: SessionHit; phase: string }[] }[] }
const labels: Record<string, string> = { outcome: 'Intended outcome', scope: 'Scope and constraints', context: 'Current context', prompt: 'Development prompt', model: 'Model and reasoning advice', acceptance: 'Completion and validation', open: 'Decisions needed', pattern: 'Recurring correction', wording: 'Proposed wording', destination: 'Suggested destination', conflicts: 'Contrary evidence and limitations' }

export function SessionWorkPanel({ purpose, candidates, visible }: { purpose: 'development' | 'lessons'; candidates: CatalogSession[]; visible: boolean }) {
  const lessons = purpose === 'lessons'
  const [ids, setIds] = useState<string[]>([])
  const [brief, setBrief] = useState('')
  const [preferences, setPreferences] = useState('')
  const [preview, setPreview] = useState<{ key: string; value: Preview } | null>(null)
  const choice = useRunnerChoice()
  const [results, setResults] = useState<Result[]>([])
  const [result, setResult] = useState<Result | null>(null)
  const [savedInput, setSavedInput] = useState<Preview | null>(null)
  const [index, setIndex] = useState(0)
  const [content, setContent] = useState<Content | null>(null)
  const [markdown, setMarkdown] = useState('')
  const [answers, setAnswers] = useState('')
  const [context, setContext] = useState<{ warning: string; messages: SessionHit[] } | null>(null)
  const [busy, setBusy] = useState(false)
  const [running, setRunning] = useState(false)
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  const locked = useRef(false)
  const key = JSON.stringify([ids, brief, preferences])
  const current = preview?.key === key ? preview.value : null
  const item = result?.items[index]
  const changed = !!item && !!content && (content.title !== item.title || JSON.stringify(content.sections) !== JSON.stringify(item.sections))
  const answered = !!item && answers !== (item.answers ?? '')
  const dirty = changed || answered
  const selectedProject = candidates.find(row => row.id === ids[0])?.project
  const available = candidates.filter(row => canGenerate(row) && !ids.includes(row.id) && (!lessons || !selectedProject || projectKey(row.project) === projectKey(selectedProject)))
  useEffect(() => {
    if (!visible) return
    let active = true
    void invoke<Result[]>('work_results', { purpose }).then(rows => { if (active) setResults(rows) }).catch(e => { if (active) setError(errorMessage(e)) })
    return () => { active = false }
  }, [visible, purpose])
  async function action(work: () => Promise<void>) {
    if (locked.current) return
    locked.current = true; setBusy(true); setError(''); setStatus('')
    try { await work() } catch (e) { setError(errorMessage(e)) }
    finally { locked.current = false; setBusy(false) }
  }
  function show(next: Result, at = 0) {
    setResult(next); setIndex(at); setContext(null); setMarkdown('')
    const selected = next.items[at]
    setContent(selected ? { title: selected.title, sections: selected.sections.map(section => ({ ...section })) } : null)
    setAnswers(selected?.answers ?? '')
    setResults(rows => [next, ...rows.filter(row => row.id !== next.id)])
  }
  async function approvedText(next: Result, at: number) {
    if (next.items[at]?.state === 'approved') setMarkdown(await invoke<string>('work_markdown', { id: next.id, revision: next.revision, index: at }))
  }
  async function select(id: string, at = 0) {
    if (!id) { setResult(null); setContent(null); setSavedInput(null); setMarkdown(''); setContext(null); return }
    const next = await invoke<Result>('work_result', { id })
    const input = await invoke<Preview>('work_input', { id: next.inputId })
    show(next, at); setSavedInput(input); await approvedText(next, at)
  }
  async function review() {
    setPreview(null); choice.reset()
    const value = lessons ? await invoke<Preview>('preview_lessons', { ids, focus: brief }) : await invoke<Preview>('preview_development', { ids, plan: brief, modelPreferences: preferences })
    setPreview({ key, value })
  }
  async function generate() {
    if (!current) return
    setRunning(true); setStatus('Generating from the reviewed input…')
    try {
      const next = await invoke<Result>('generate_work', { inputId: current.id, model: choice.model, runner: choice.runner })
      choice.remember()
      show(next); setSavedInput(current); setStatus('Saved for review. Check the wording and source evidence before approving.')
    } catch (e) { if (choice.untested(e)) setStatus(''); else throw e }
    finally { setRunning(false) }
  }
  async function save() {
    if (!result || !content) return
    // Each saved step is shown at once, so a failure in the second leaves the screen on the stored revision.
    const pendingAnswers = answers
    let next = result
    if (changed) { next = await invoke<Result>('save_work_item', { id: next.id, revision: next.revision, index, content }); show(next, index); setAnswers(pendingAnswers) }
    if (answered) { next = await invoke<Result>('save_work_answers', { id: next.id, revision: next.revision, index, answers: pendingAnswers }); show(next, index) }
    setStatus('Edits saved. Review and approve this wording before copying.')
  }
  async function approve(state: string) {
    if (!result || dirty) return
    const next = await invoke<Result>('review_work_item', { id: result.id, revision: result.revision, index, stateValue: state })
    show(next, index); await approvedText(next, index)
    setStatus(state === 'approved' ? 'Wording approved. Review the complete Markdown below.' : 'Candidate rejected.')
  }
  async function copy() {
    if (!result || dirty || !markdown) return
    const currentText = await invoke<string>('work_markdown', { id: result.id, revision: result.revision, index })
    if (currentText !== markdown) throw new Error('The approved text changed. Reopen it before copying.')
    await navigator.clipboard.writeText(currentText); setStatus(lessons ? 'Copied the approved lesson with provenance.' : 'Copied the approved package.')
  }
  return <section className="session-work" aria-label={lessons ? 'Recurring lessons' : 'Development packages'}>
    <p>{lessons ? 'Find recurring owner corrections in two to five chats from one project. Review each candidate, then copy approved wording for deliberate adoption.' : 'Prepare a development instruction package from an agreed plan and one to five Codex, Claude Code or Antigravity main chats.'}</p>
    <label>Saved results<select disabled={busy || dirty} value={result?.id ?? ''} onChange={event => void action(() => select(event.target.value))}><option value="">{lessons ? 'Start a new lessons review' : 'Prepare a new package'}</option>{results.map(row => <option key={row.id} value={row.id}>{row.items[0]?.title ?? row.summary} · {localTime(row.created)}</option>)}</select></label>
    {!result && <>
      <fieldset disabled={busy}><legend>Choose the input</legend>
        <ul>{ids.map(id => <li key={id}>{candidates.find(row => row.id === id)?.title ?? id} <button onClick={() => setIds(ids.filter(value => value !== id))}>Remove {candidates.find(row => row.id === id)?.title ?? id}</button></li>)}</ul>
        <label>Add a session<select value="" disabled={ids.length >= 5} onChange={event => { if (event.target.value) setIds([...ids, event.target.value]) }}><option value="">Choose a main chat…</option>{available.map(row => <option key={row.id} value={row.id}>{row.title} · {row.project} · {localTime(row.lastActive)}</option>)}</select></label>
        {!!ids.length && !lessons && <label>Primary session<select value={ids[0]} onChange={event => setIds([event.target.value, ...ids.filter(id => id !== event.target.value)])}>{ids.map(id => <option key={id} value={id}>{candidates.find(row => row.id === id)?.title ?? id}</option>)}</select></label>}
        <label>{lessons ? 'Review focus (optional)' : 'Agreed plan'}<textarea value={brief} onChange={event => setBrief(event.target.value)} rows={lessons ? 2 : 5} /></label>
        {!lessons && <label>Model preferences for the development advice (optional)<textarea value={preferences} onChange={event => setPreferences(event.target.value)} rows={2} /></label>}
        <button disabled={lessons ? ids.length < 2 : !ids.length || !brief.trim()} onClick={() => void action(review)}>Review input</button>
      </fieldset>
      {current && <>
        <InputPreview input={current} />
        <p>Generation sends this selected text and plan to the {runnerInfo(choice.runner).service} and consumes subscription allowance.</p>
        <RunnerChoice {...choice.props} modelLabel="Generation model" disabled={busy} />
        <button className="handoff-primary" disabled={busy || !choice.ready || !choice.model.trim() || current.sources.some(source => !!source.coverageGaps)} onClick={() => void action(generate)}>{lessons ? 'Find recurring lessons' : 'Generate package'}</button>
      </>}
    </>}
    {running && <button onClick={() => { void invoke('cancel_extraction').then(() => setStatus('Cancellation requested.')).catch(e => setError(errorMessage(e))) }}>Cancel generation</button>}
    {result && <>
      <p>{result.summary}</p><small>{result.runner ?? 'Codex'} · {result.model} · {result.version} · {localTime(result.created)}</small>
      {savedInput && <details><summary>{lessons ? 'Frozen input and focus' : 'Frozen input and agreed plan'}</summary><InputPreview input={savedInput} /></details>}
      {result.notices.map((notice, i) => <p key={i}>{notice}</p>)}
      {result.items.length > 1 && <label>Candidate<select disabled={busy || dirty} value={index} onChange={event => void action(() => select(result.id, Number(event.target.value)))}>{result.items.map((candidate, at) => <option key={at} value={at}>{candidate.title} · {candidate.state}</option>)}</select></label>}
      {lessons && result.items.length === 0 && <p>No recurring lessons were established in this selection. This result and its frozen input are saved.</p>}
      {item && content && <>
        <p>Review state: {item.state}{item.ownerEdited ? ' · Owner edited' : ' · Generated wording'}{dirty ? ' · Unsaved edits' : ''}</p>
        <fieldset disabled={busy} className="handoff-editor"><legend>Review wording</legend>
          <label>{lessons ? 'Candidate title' : 'Package title'}<input value={content.title} onChange={event => { setContent({ ...content, title: event.target.value }); setMarkdown('') }} /></label>
          {content.sections.map((section, at) => <div key={section.key}><label>{lessons && section.key === 'scope' ? 'Applicable scope' : labels[section.key] ?? section.key}<textarea rows={section.key === 'prompt' ? 10 : 4} value={section.text} onChange={event => { setContent({ ...content, sections: content.sections.map((old, i) => i === at ? { ...old, text: event.target.value } : old) }); setMarkdown('') }} /></label>
            {!lessons && section.key === 'open' && <><label>Your answers (optional)<textarea rows={3} maxLength={12000} value={answers} placeholder="1. Yes, keep SQLite." onChange={event => { setAnswers(event.target.value); setMarkdown('') }} /></label><p className="muted">Answers you write here go into the package as decided. The agent asks you about the rest before starting the work that depends on them.</p></>}</div>)}
          <button disabled={!dirty} onClick={() => void action(save)}>Save edits</button>
          {dirty && <button onClick={() => { show(result, index); void action(() => approvedText(result, index)) }}>Discard unsaved edits</button>}
          <button disabled={dirty || item.state === 'approved'} onClick={() => void action(() => approve('approved'))}>Approve wording</button>
          <button disabled={dirty || item.state === 'rejected'} onClick={() => void action(() => approve('rejected'))}>Reject candidate</button>
        </fieldset>
        <details><summary>Original generated wording</summary><h3>{item.original.title}</h3>{item.original.sections.map(section => <div key={section.key}><strong>{labels[section.key]}</strong><pre>{section.text}</pre></div>)}</details>
        <details><summary>Supporting source passages ({item.evidence.length})</summary>{item.evidence.map((evidence, at) => <article key={at}><small>{evidence.sessionTitle} · {evidence.source.role} · {evidence.source.path}:{evidence.source.line}</small><blockquote>{evidence.quote}</blockquote><button disabled={busy} onClick={() => void action(async () => setContext(await invoke('open_work_evidence', { id: result.id, index, evidenceIndex: at })))}>Open source {at + 1}</button></article>)}</details>
        {context && <section aria-label="Source context"><p>{context.warning}</p>{context.messages.map(message => <article key={message.id}><small>{message.role} · {message.path}:{message.line}</small><pre>{message.text}</pre></article>)}</section>}
        {markdown && !dirty && <><label>Approved Markdown<textarea className="handoff-markdown" readOnly value={markdown} rows={18} /></label><button disabled={busy} onClick={() => void action(copy)}>{lessons ? 'Copy approved lesson' : 'Copy approved package'}</button></>}
      </>}
    </>}
    {status && <p role="status">{status}</p>}{error && <p role="alert">{error}</p>}
  </section>
}

export function InputPreview({ input }: { input: Preview }) {
  return <div className="handoff-generation">
    <p>{input.sources.length} {input.sources.length === 1 ? 'chat' : 'chats'} · {input.requestBytes.toLocaleString()} request bytes · {input.version}</p>
    <MaskedNotice notice={input.masking} />
    {input.purpose === 'development' && <p>Primary: {input.sources.find(source => source.catalogId === input.primaryId)?.title}</p>}
    {!!input.brief && <><strong>{input.purpose === 'development' ? "Owner's agreed plan" : 'Review focus'}</strong><pre>{input.brief}</pre></>}
    {!!input.modelPreferences && <><strong>Model preferences</strong><pre>{input.modelPreferences}</pre></>}
    {input.sources.map(source => <details key={source.catalogId}><summary>{source.title} · {source.messages.length} messages</summary><p>{source.project} · through line {source.throughLine} · {source.lastTimestamp}</p>{source.notices.map((notice, i) => <p key={i}>{notice}</p>)}{source.messages.map(({ evidence: passage }) => <article key={passage.id}><small>{passage.role} · {passage.path}:{passage.line}</small><pre>{passage.text}</pre></article>)}</details>)}
    <details><summary>Exact request</summary><pre>{input.prompt}</pre></details>
  </div>
}

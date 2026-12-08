import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { MaskedNotice } from './MaskedNotice'
import { type Context, type Passage, type Proposal } from './InsightReview'
import { GenerateHandoff } from './GenerateHandoff'
import type { CatalogSession } from './sessionCatalog'

type Section = { key: string; text: string; included: boolean }
type Input = { title: string; sections: Section[]; included: string[] }
export type Draft = Input & { id: string; revision: number; excerpts: Passage[]; created: string; export_id: string | null; generation?: { input_id: string; model: string; runner?: string; version: string; elapsed_ms: number; source_count: number; message_count: number; notices: string[]; sections: { key: string; assessment: string; explanation: string; evidence: { id: string; quote: string }[] }[] } | null }
export type Review = { draft: Draft; proposal: Proposal | null; markdown: string | null }
type Preview = { id: string; excerpts: Passage[]; characters: number; masking?: string | null }
type Export = { id: number; plan: { path: string; before: string; after: string; sourceWarnings: string[]; resume: boolean } }
const headings: Record<string, string> = { objective: 'Objective', state: 'Current state', decisions: 'Decisions', constraints: 'Constraints', open: 'Unresolved work', next: 'Next action' }
const mainSections = new Set(['objective', 'state', 'next'])
const editInput = (draft: Draft): Input => ({ title: draft.title, sections: draft.sections, included: draft.included })

export function HandoffPanel({ ids, sessionIds = [], candidates = [], onSessionIds, root, onNote, onSources, onChooseVault, visible = true, quick = 0, onToday, onBusy }: { ids: string[]; sessionIds?: string[]; candidates?: CatalogSession[]; onSessionIds?: (ids: string[]) => void; root: string | null; onNote?: (path: string, expectedRoot?: string) => void; onSources?: () => void; onChooseVault?: () => void; visible?: boolean; quick?: number; onToday?: () => void; onBusy?: (busy: boolean) => void }) {
  const [reviews, setReviews] = useState<Review[]>([])
  const [active, setActive] = useState<Review | null>(null)
  const [input, setInput] = useState<Input | null>(null)
  const [preview, setPreview] = useState<{ key: string; value: Preview | null; error: string } | null>(null)
  const [sourceAttempt, setSourceAttempt] = useState(0)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  // The selected sessions the open handoff was generated from, so the hint to start a new one stays quiet.
  const [generatedFor, setGeneratedFor] = useState('')
  const [path, setPath] = useState('')
  const [exportReview, setExportReview] = useState<{ key: string; value: Export } | null>(null)
  const [context, setContext] = useState<Context | null>(null)
  const refreshVersion = useRef(0)
  // A Continue in a new session request from Today or Sessions, started once on arrival.
  const [handledQuick, setHandledQuick] = useState(0)
  const [autoStart, setAutoStart] = useState(0)
  const sourceTrigger = useRef<HTMLElement | null>(null)
  const contextElement = useRef<HTMLElement>(null)
  const stepHeading = useRef<HTMLHeadingElement>(null)
  const markdownField = useRef<HTMLTextAreaElement>(null)
  const key = JSON.stringify(ids)
  const sourceKey = `${key}:${sourceAttempt}`
  const currentPreview = preview?.key === sourceKey ? preview.value : null
  const sourceError = preview?.key === sourceKey ? preview.error : ''
  const exportKey = JSON.stringify([root, path, active?.proposal?.id, active?.proposal?.state])
  const currentExport = exportReview?.key === exportKey ? exportReview.value : null
  const dirty = !!active && !!input && JSON.stringify(input) !== JSON.stringify(editInput(active.draft))
  const frozen = !!active?.proposal
  const step = !active ? 1 : frozen ? 3 : 2
  const sourceLoading = visible && step === 1 && !!ids.length && preview?.key !== sourceKey
  // A section with text is included; an empty one is left out.
  const canReview = !!input?.title.trim() && !!input.sections.some(section => section.text.trim())
  const markdown = currentExport?.plan.after ?? active?.markdown ?? ''
  if (quick && quick !== handledQuick) {
    setHandledQuick(quick)
    if (busy) setStatus('Still writing the last handoff. Choose Continue in a new session again when it is ready.')
    else if (dirty) setStatus('The open handoff has unsaved edits. Save or discard them, then choose Continue in a new session again.')
    else { setActive(null); setInput(null); setPreview(null); setExportReview(null); setContext(null); setError(''); setStatus(''); setPath(''); setAutoStart(quick) }
  }

  useEffect(() => {
    if (!visible || active || !JSON.parse(key).length) return
    let live = true
    void invoke<Preview>('preview_extraction', { ids: JSON.parse(key) }).then(value => {
      if (live) setPreview({ key: sourceKey, value, error: '' })
    }).catch(e => { if (live) setPreview({ key: sourceKey, value: null, error: errorMessage(e) }) })
    return () => { live = false }
  }, [visible, active, key, sourceKey])
  useEffect(() => {
    if (!visible) return
    stepHeading.current?.focus({ preventScroll: true })
    const pane = stepHeading.current?.closest('.session-tool-view')
    if (pane) pane.scrollTop = 0
  }, [visible, step])

  useEffect(() => {
    let live = true
    const version = ++refreshVersion.current
    void invoke<Review[]>('review_handoffs').then(rows => {
      if (!live || version !== refreshVersion.current) return
      setReviews(rows)
      setActive(previous => previous?.proposal ? rows.find(row => row.draft.id === previous.draft.id) ?? previous : previous)
    }).catch(e => { if (live && version === refreshVersion.current) setError(errorMessage(e)) })
    return () => { live = false }
  }, [root])
  useEffect(() => { if (context) { contextElement.current?.focus(); contextElement.current?.scrollIntoView?.({ block: 'nearest' }) } }, [context])

  function choose(review: Review) {
    setActive(review); setInput(editInput(review.draft)); setExportReview(null); setContext(null); setError(''); setStatus(''); setPath(''); setGeneratedFor('')
  }
  function retain(review: Review) {
    refreshVersion.current += 1
    setActive(review); setInput(editInput(review.draft)); setExportReview(null)
    setReviews(rows => [review, ...rows.filter(row => row.draft.id !== review.draft.id)])
  }
  async function work(action: () => Promise<void>, label = 'Working…') {
    setBusy(true); setError(''); setStatus(label)
    try { await action() } catch (e) {
      setStatus('')
      setError(errorMessage(e))
      try {
        const version = ++refreshVersion.current
        const rows = await invoke<Review[]>('review_handoffs')
        if (version !== refreshVersion.current) return
        setReviews(rows)
        setActive(previous => previous?.proposal ? rows.find(row => row.draft.id === previous.draft.id) ?? previous : previous)
      } catch { /* Keep the original failure and the owner's local edits visible. */ }
    } finally { setBusy(false) }
  }
  async function create() {
    if (!currentPreview) return
    await work(async () => {
      const draft = await invoke<Draft>('create_handoff', { ids, previewId: currentPreview.id })
      retain({ draft, proposal: null, markdown: null }); setPreview(null); setContext(null); setPath('')
      setStatus('Draft created. Write what the next chat needs, then review the handoff.')
    }, 'Creating draft…')
  }
  async function save() {
    if (!active || !input) return
    await work(async () => {
      const draft = await invoke<Draft>('save_handoff', { id: active.draft.id, revision: active.draft.revision, input })
      retain({ draft, proposal: null, markdown: null }); setStatus('Draft saved. You can return to it from Saved handoffs.')
    }, 'Saving draft…')
  }
  async function reload() {
    if (!active) return
    await work(async () => {
      let version: number
      let rows: Review[]
      // Complete the owner's reload using a fresh read if a vault change supersedes it.
      do {
        version = ++refreshVersion.current
        rows = await invoke<Review[]>('review_handoffs')
      } while (version !== refreshVersion.current)
      const retained = rows.find(row => row.draft.id === active.draft.id)
      if (!retained) throw Error('This saved handoff is no longer available. Your local edits are retained.')
      setReviews(rows); choose(retained)
      setStatus('Saved handoff reloaded. Unsaved local edits were discarded.')
    }, 'Reloading saved handoff…')
  }
  async function prepare() {
    if (!active || !input || !canReview) return
    await work(async () => {
      let draft = active.draft
      if (dirty) {
        draft = await invoke<Draft>('save_handoff', { id: draft.id, revision: draft.revision, input })
        retain({ draft, proposal: null, markdown: null })
      }
      setStatus('Preparing your handoff…')
      retain(await invoke<Review>('prepare_handoff', { id: draft.id, revision: draft.revision }))
      setStatus('Ready to review. Copy this handoff into a new chat, or save it as a Markdown file.')
    }, 'Saving your handoff…')
  }
  async function release() {
    if (!active) return
    await work(async () => {
      const draft = await invoke<Draft>('release_handoff', { root, id: active.draft.id, revision: active.draft.revision })
      retain({ draft, proposal: null, markdown: null }); setExportReview(null)
      setStatus('You can edit again. Review the handoff again before using the revised version.')
    }, 'Opening the draft for editing…')
  }
  async function evidence(index: number) {
    if (!active) return
    sourceTrigger.current = document.activeElement as HTMLElement
    await work(async () => {
      setContext(await invoke<Context>('open_handoff_evidence', { id: active.draft.id, index }))
      setStatus('Source context loaded.')
    }, 'Loading source context…')
  }
  function closeContext() { setContext(null); requestAnimationFrame(() => sourceTrigger.current?.focus()) }
  async function previewExport() {
    if (!active?.proposal) return
    await work(async () => {
      setExportReview(null)
      setExportReview({ key: exportKey, value: await invoke<Export>('preview_adoption', { root, id: active.proposal!.id, path, append: false }) })
      setStatus('Check the filename and exact contents below, then create the Markdown file.')
    }, 'Checking the destination…')
  }
  async function accept() {
    if (!active || !currentExport) return
    await work(async () => {
      try {
        const result = await invoke<{ proposal: Proposal; note: { path: string } }>('apply_adoption', { id: currentExport.id })
        retain({ ...active, proposal: result.proposal })
        setStatus(`Saved to ${result.note.path}. Your handoff is ready to use.`)
      } finally { setExportReview(null) }
    }, 'Creating Markdown file…')
  }
  async function copy() {
    if (!markdown) return
    setBusy(true); setError(''); setStatus('Copying handoff…')
    try { await navigator.clipboard.writeText(markdown); setStatus('Copied. Paste into a new chat when you are ready to continue.') }
    catch { setStatus(''); setError('Clipboard access was unavailable. The handoff text is selected below; press Ctrl+C to copy it.'); markdownField.current?.focus(); markdownField.current?.select() }
    finally { setBusy(false) }
  }
  function startNew() {
    if (dirty || busy) return
    setActive(null); setInput(null); setPreview(null); setSourceAttempt(value => value + 1)
    setExportReview(null); setContext(null); setError(''); setStatus(''); setPath('')
  }
  function section(index: number, change: Partial<Section>) {
    setInput(previous => previous && ({ ...previous, sections: previous.sections.map((value, at) => at === index ? { ...value, ...change } : value) }))
    setExportReview(null)
  }

  function sectionField(value: Section, index: number) {
    const assessment = active?.draft.generation?.sections.find(section => section.key === value.key)
    const edited = value.text !== active?.draft.sections[index].text || assessment?.assessment === 'owner_edited'
    const label = edited ? 'Owner-edited' : assessment?.assessment === 'supported' ? 'Supported' : assessment?.assessment === 'inferred' ? 'Inferred' : 'Not established'
    return <div className="handoff-section" key={value.key}><label>{headings[value.key]}<textarea maxLength={8000} rows={3} value={value.text} placeholder={value.key === 'objective' ? 'What are you trying to accomplish?' : value.key === 'state' ? 'What is working, and where did you leave off?' : value.key === 'next' ? 'What should the next chat do first?' : undefined} onChange={event => section(index, { text: event.target.value })} /></label>{assessment && <div className="handoff-assessment"><p>{label}: {edited ? 'Retained passages supported the original generated text.' : assessment.explanation}</p>{assessment.evidence.map((reference, at) => { const source = active!.draft.excerpts.findIndex(hit => hit.id === reference.id); return <details key={at}><summary>Supporting passage {source + 1}</summary><pre>{reference.quote}</pre><button type="button" disabled={busy || source < 0} onClick={() => void evidence(source)}>Open supporting source {source + 1}</button></details> })}</div>}</div>
  }

  return <section className="extraction-panel handoff-panel" aria-label="Reviewed handoffs" aria-busy={busy || sourceLoading}>
    <div className="handoff-saved"><label>Saved handoffs<select aria-label="Saved handoffs" value={active?.draft.id ?? ''} disabled={busy || dirty} onChange={event => { const review = reviews.find(row => row.draft.id === event.target.value); if (review) choose(review) }}><option value="">Choose a saved handoff…</option>{reviews.map(review => <option key={review.draft.id} value={review.draft.id}>{review.draft.title} · {review.proposal?.state === 'adopted' ? 'exported' : review.proposal ? 'prepared' : 'draft'} · {review.draft.created}</option>)}</select></label>{active && <button disabled={busy || dirty} onClick={startNew}>Start a new handoff</button>}</div>
    {dirty && <p className="muted">Unsaved changes. Review handoff saves them automatically; Save draft lets you switch handoffs.</p>}
    {active && !!sessionIds.length && sessionIds.join() !== generatedFor && <p className="muted">To generate from your selected sessions, save any edits and choose Start a new handoff.</p>}
    <ol className="handoff-steps" aria-label="Handoff steps">{['Sources', 'Write', 'Review and use'].map((label, index) => <li key={label} aria-current={step === index + 1 ? 'step' : undefined}><span>{index + 1}</span> {label}</li>)}</ol>
    {status && <p role="status">{status}</p>}{error && <p role="alert">{error}</p>}
    {step === 1 && <>
      <h3 ref={stepHeading} tabIndex={-1}>{sessionIds.length ? '1. Review selected sessions' : ids.length ? '1. Choose source passages' : '1. Choose a chat'}</h3>
      {!!sessionIds.length && <GenerateHandoff ids={sessionIds} candidates={candidates} onSelection={onSessionIds} onBusy={value => { setBusy(value); onBusy?.(value) }} autoStart={autoStart} onAutoStarted={() => setAutoStart(0)} onPrepared={review => { retain(review); setGeneratedFor(sessionIds.join()); setStatus('Ready. Copy this handoff into a new chat; Back to edit lets you change it first.') }} onDraft={(draft, activate) => { const review = { draft, proposal: null, markdown: null }; if (activate) { retain(review); setGeneratedFor(sessionIds.join()) } else { ++refreshVersion.current; setReviews(rows => [review, ...rows.filter(row => row.draft.id !== draft.id)]) } }} />}
      {!ids.length ? !sessionIds.length && <><p>Pick a chat in Today or Sessions, then choose Continue in a new session for a handoff ready to copy, or Draft handoff to write it step by step.</p>{onToday && <button className="handoff-primary" onClick={onToday}>Go to Today</button>}<p className="muted">To build a handoff from specific passages instead, select them in a conversation in Sessions.</p><button onClick={onSources}>Choose passages in Sessions</button></> : <>
        <p>Check the passages below. Next, you’ll write a short handoff to go with them.</p>
        <div className="handoff-actions"><button className="handoff-primary" disabled={busy || !currentPreview} onClick={() => void create()}>Use these passages</button><button disabled={busy} onClick={onSources}>Change passages</button></div>
        {sourceLoading && <p role="status">Loading {ids.length} selected passages…</p>}
        {sourceError && <p role="alert">{sourceError} <button onClick={() => setSourceAttempt(value => value + 1)}>Retry loading passages</button></p>}
        {currentPreview && <section aria-label="Handoff source preview"><p>{currentPreview.excerpts.length} selected passages · {currentPreview.characters.toLocaleString()} characters. Up to 4,096 characters from each passage; only the text shown here is included.</p><MaskedNotice notice={currentPreview.masking} />{currentPreview.excerpts.map(passage => <article key={passage.id}><small>{passage.identity?.harness ?? 'Codex'} · {passage.role} · {passage.path}:{passage.line}</small><pre>{passage.text}</pre></article>)}</section>}
      </>}
    </>}
    {step === 2 && active && input && <>
      <h3 ref={stepHeading} tabIndex={-1}>2. Write the handoff</h3>
      <p>{active.draft.generation ? `AI-assisted draft from ${active.draft.generation.message_count} messages in ${active.draft.generation.source_count} sessions (${active.draft.generation.runner ?? 'Codex'} · ${active.draft.generation.model}). Check the claims, uncertainty, and supporting passages; edit before use.` : 'Write what the next chat needs to know. Start with any section below; your chosen passages will be attached. These fields are filled in by you.'}</p>
      {active.draft.generation?.notices.map((notice, index) => <p key={index}>{notice}</p>)}
      <fieldset disabled={busy} className="handoff-editor"><legend className="sr-only">Handoff sections and context</legend>
        <label>Handoff title<input maxLength={160} value={input.title} onChange={event => setInput({ ...input, title: event.target.value })} /></label>
        {input.sections.map((value, index) => mainSections.has(value.key) ? sectionField(value, index) : null)}
        <details><summary>Additional details: decisions, constraints, unresolved work (left out when empty)</summary>{input.sections.map((value, index) => !mainSections.has(value.key) ? sectionField(value, index) : null)}</details>
      </fieldset>
      <details><summary>Quoted source passages ({input.included.length} of {active.draft.excerpts.length} included)</summary><p className="muted">Check a passage to quote it in the handoff. Every passage's reference and saved evidence are kept either way. These are excerpts, not the previous chat’s full context.</p>{active.draft.excerpts.map((passage, index) => <article key={passage.id}><label><input type="checkbox" aria-label={`Include source ${passage.path}:${passage.line}`} checked={input.included.includes(passage.id)} disabled={busy} onChange={event => setInput({ ...input, included: event.target.checked ? [...input.included, passage.id] : input.included.filter(id => id !== passage.id) })} /> Include quoted excerpt · {passage.role} · {passage.path}:{passage.line}</label><pre>{passage.text}</pre><button disabled={busy} onClick={() => void evidence(index)}>Open handoff evidence {index + 1}</button></article>)}</details>
      <div className="handoff-actions handoff-next"><button className="handoff-primary" disabled={busy || !canReview} onClick={() => void prepare()}>Review handoff</button><button disabled={busy || !dirty} onClick={() => void save()}>Save draft</button></div>
      {!canReview && <p className="muted">Add a title and text in at least one section to continue.</p>}
      <p className="muted">Review saves this draft and shows the complete handoff before you use it.</p>
    </>}
    {step === 3 && active && <>
      <h3 ref={stepHeading} tabIndex={-1}>3. Review and use</h3>
      <p>Read the complete handoff below, then copy it into a new chat.</p>
      <div className="handoff-actions"><button className="handoff-primary" disabled={busy || !markdown} onClick={() => void copy()}>Copy handoff</button>{active.proposal?.state === 'pending' && <button disabled={busy} onClick={() => void release()}>Back to edit</button>}</div>
      <textarea ref={markdownField} className="handoff-markdown" aria-label="Handoff Markdown" readOnly value={markdown} rows={18} />
      <details><summary>Retained source passages ({active.draft.excerpts.length})</summary><p className="muted">Inspect the saved evidence, including quotes left out of this handoff.</p>{active.draft.excerpts.map((passage, index) => <article key={passage.id}><small>{passage.role} · {passage.path}:{passage.line}</small><p>{active.draft.included.includes(passage.id) ? 'Quote included in this handoff.' : 'Quote omitted from this handoff.'}</p><button disabled={busy} onClick={() => void evidence(index)}>Open handoff evidence {index + 1}</button></article>)}</details>
      {active.proposal?.state === 'pending' && <details className="handoff-file"><summary>Save a Markdown file</summary><p>Optionally keep a copy in your vault. Review the filename, then confirm to create it.</p>{root ? <p className="handoff-vault">Vault: {root}</p> : <p>Choose a Markdown vault to save a file. You can copy the handoff without a vault.</p>}{onChooseVault && <button disabled={busy} onClick={onChooseVault}>{root ? 'Change vault…' : 'Choose vault…'}</button>}<fieldset disabled={busy || !root}><legend className="sr-only">Save handoff file</legend><label>Handoff destination<input value={path} placeholder="Handoff.md" onChange={event => { setPath(event.target.value); setExportReview(null) }} /></label><button disabled={!path.trim()} onClick={() => void previewExport()}>Review file</button></fieldset>
        {currentExport && <section aria-label="Handoff export preview"><h4>Create {currentExport.plan.path}</h4><p>{currentExport.plan.resume ? 'Resume the saved write at its original destination using the exact text above.' : 'Create this new file with the exact handoff text above.'}</p>{currentExport.plan.sourceWarnings.map((warning, index) => <p className="metadata-warning" key={index}>{warning}</p>)}<div className="handoff-actions"><button className="handoff-primary" disabled={busy} onClick={() => void accept()}>Create Markdown file</button><button disabled={busy} onClick={() => setExportReview(null)}>Cancel file review</button></div></section>}
      </details>}
      {active.proposal?.adoption && <p>Saved to {active.proposal.adoption.path}. <button disabled={busy || root !== active.proposal.adoption.root} onClick={() => onNote?.(active.proposal!.adoption!.path, active.proposal!.adoption!.root)}>Open saved handoff</button>{root !== active.proposal.adoption.root && ' Open its original vault to navigate there.'}</p>}
    </>}
    {active && <details className="handoff-recovery"><summary>Reload saved handoff</summary><p>Discard unsaved edits and reload the last saved version. This also checks whether a file write completed after an error.</p><button disabled={busy} onClick={() => void reload()}>Discard edits and reload</button></details>}
    {context && <section ref={contextElement} tabIndex={-1} className="source-context" aria-label="Handoff source context" onKeyDown={event => { if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeContext() } }}><h4>Source context</h4><button onClick={closeContext}>Close handoff context</button>{context.warning && <p role="status">{context.warning}</p>}{context.messages.map(passage => <article key={passage.id}><small>{passage.role} · {passage.path}:{passage.line}</small><pre>{passage.text}</pre></article>)}</section>}
  </section>
}

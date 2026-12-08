import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'

export type Identity = { harness: string; record: string; parent: string; branch: string; sidechain: boolean; parentSession?: string | null }
export type Passage = { identity?: Identity | null; id: string; path: string; line: number; session: string; role: string; text: string }
export type Proposal = { id: string; category: string; title: string; body: string; state: string; model: string; runner?: string; run: string; created: string; evidence: { source: Passage; quote: string }[]; adoption?: { root: string; path: string } | null }
export type Context = { stale: boolean; warning: string; messages: Passage[] }
export type SourceRequest = { id: string; index: number; request: number }
type AdoptionReview = { id: number; plan: { path: string; append: boolean; before: string; after: string; sourceWarnings: string[]; resume: boolean } }

export function InsightReview({ proposal, onChange, root, onNote }: { proposal: Proposal; onChange: (proposal: Proposal) => void; root: string | null; onNote?: (path: string, expectedRoot?: string) => void }) {
  const [title, setTitle] = useState(proposal.title)
  const [body, setBody] = useState(proposal.body)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [status, setStatus] = useState('')
  const [context, setContext] = useState<Context | null>(null)
  const [path, setPath] = useState('')
  const [append, setAppend] = useState(false)
  const [adoption, setAdoption] = useState<{ key: string; review: AdoptionReview } | null>(null)
  const adoptionKey = JSON.stringify([root, path, append, proposal.title, proposal.body, proposal.state])
  const contextElement = useRef<HTMLElement>(null)
  const sourceTrigger = useRef<HTMLElement | null>(null)
  useEffect(() => { if (context) { contextElement.current?.focus(); contextElement.current?.scrollIntoView?.({ block: 'nearest' }) } }, [context])
  const pending = proposal.state === 'pending'
  const dirty = title !== proposal.title || body !== proposal.body
  const currentAdoption = !dirty && adoption?.key === adoptionKey ? adoption.review : null
  async function save(reject = false) {
    setBusy(true); setError(''); setStatus('')
    try {
      const next = reject ? await invoke<Proposal>('reject_insight', { id: proposal.id }) : await invoke<Proposal>('edit_insight', { id: proposal.id, title, body })
      onChange(next); setTitle(next.title); setBody(next.body)
      setStatus(reject ? 'Proposal rejected. No note was written.' : 'Proposal edits saved. No note was written.')
    } catch (e) { setError(errorMessage(e)) } finally { setBusy(false) }
  }
  async function evidence(index: number) {
    sourceTrigger.current = document.activeElement as HTMLElement
    setBusy(true); setError('')
    try { setContext(await invoke<Context>('open_proposal_evidence', { id: proposal.id, index })) }
    catch (e) { setError(errorMessage(e)) } finally { setBusy(false) }
  }
  function closeContext() { setContext(null); requestAnimationFrame(() => sourceTrigger.current?.focus()) }
  async function previewAdoption() {
    setBusy(true); setError(''); setStatus(''); setAdoption(null)
    try { setAdoption({ key: adoptionKey, review: await invoke<AdoptionReview>('preview_adoption', { root, id: proposal.id, path, append }) }) }
    catch (e) { setError(errorMessage(e)) } finally { setBusy(false) }
  }
  async function accept() {
    if (!currentAdoption) return
    setBusy(true); setError(''); setStatus('')
    try {
      const result = await invoke<{ proposal: Proposal; note: { path: string } }>('apply_adoption', { id: currentAdoption.id })
      onChange(result.proposal); setAdoption(null); setStatus(`Adopted into ${result.note.path}.`); onNote?.(result.note.path, result.proposal.adoption?.root ?? root ?? undefined)
    } catch (e) { setError(`${errorMessage(e)} The proposal stays pending until its note write is reconciled. Preview again to inspect recovery.`); setAdoption(null) }
    finally { setBusy(false) }
  }
  async function release() {
    setBusy(true); setError(''); setStatus('')
    try {
      const next = await invoke<Proposal>('release_adoption', { root, id: proposal.id })
      onChange(next); setAdoption(null)
      setStatus(next.state === 'adopted' ? 'The completed note write was reconciled as adopted.' : 'Preparation released. Existing note bytes and any recovery draft are retained; you can edit or reject the proposal.')
    } catch (e) { setError(errorMessage(e)) } finally { setBusy(false) }
  }
  return <article className="insight-proposal" aria-label={proposal.title}>
    <small>{proposal.category} · {proposal.state} · {proposal.runner ?? 'Codex'} · {proposal.model} · {proposal.created}</small>
    <h4>{proposal.title}</h4><p>Generated interpretation; sourced claims have not been independently verified.</p>
    <label>Proposal title<input value={title} maxLength={160} disabled={busy || !pending} onChange={event => setTitle(event.target.value)} /></label>
    <label>Proposal body<textarea value={body} maxLength={8000} rows={5} disabled={busy || !pending} onChange={event => setBody(event.target.value)} /></label>
    {pending && <><p className="muted">Save changes to retain your edits. Reject keeps the last saved proposal.</p><button disabled={busy || !dirty} onClick={() => void save()}>Save proposal edits</button> <button disabled={busy} onClick={() => void save(true)}>Reject proposal</button></>}
    {pending && <fieldset disabled={busy || !root || dirty}><legend>Adopt into this vault</legend>{!root && <p>Open a vault to adopt this proposal.</p>}{dirty && <p>Save proposal edits before previewing adoption.</p>}<label>Adoption mode<select value={append ? 'append' : 'new'} onChange={event => { setAppend(event.target.value === 'append'); setAdoption(null) }}><option value="new">New note</option><option value="append">Append to existing note</option></select></label><label>Adoption destination<input value={path} onChange={event => { setPath(event.target.value); setAdoption(null) }} placeholder="Ideas/Portable.md" /></label><button disabled={!path.trim()} onClick={() => void previewAdoption()}>Preview adoption</button></fieldset>}
    {pending && currentAdoption && <section className="adoption-preview" aria-label="Adoption preview"><h4>Adoption preview · {currentAdoption.plan.path}</h4><p>{currentAdoption.plan.resume ? 'Resume the previously accepted prepared adoption at its original destination.' : currentAdoption.plan.append ? 'Append the reviewed proposal to this existing note.' : 'Create this new note only after acceptance.'}</p>{currentAdoption.plan.sourceWarnings.map((warning, index) => <p className="metadata-warning" key={index}>{warning}</p>)}<details><summary>Existing Markdown</summary><pre>{currentAdoption.plan.before || '(New note)'}</pre></details><h5>Exact resulting Markdown</h5><pre>{currentAdoption.plan.after}</pre><button autoFocus disabled={busy} onClick={() => void accept()}>Accept into note</button> <button disabled={busy} onClick={() => setAdoption(null)}>Cancel adoption preview</button></section>}
    {proposal.adoption && <p>Adopted into {proposal.adoption.path}. <button disabled={busy || root !== proposal.adoption.root} onClick={() => onNote?.(proposal.adoption!.path, proposal.adoption!.root)}>Open adopted note</button>{root !== proposal.adoption.root && ' Open its original vault to navigate there.'}</p>}
    {pending && root && (error || currentAdoption?.plan.resume) && <p><button disabled={busy} onClick={() => void release()}>Release prepared adoption</button> Retains existing note bytes and recovery drafts. A completed write is reconciled as adopted.</p>}
    {status && <p role="status">{status}</p>}{error && <p role="alert">{error}</p>}
    {proposal.evidence.map((item, index) => <blockquote key={index}><p>{item.quote}</p><small>Quoted evidence · {item.source.identity?.harness ?? 'Codex'} · {item.source.role} · {item.source.path}:{item.source.line} · {item.source.session}</small><div><button disabled={busy} onClick={() => void evidence(index)}>Open evidence {item.source.path}:{item.source.line}</button></div></blockquote>)}
    {context && <section ref={contextElement} tabIndex={-1} className="source-context" aria-label="Proposal source context" onKeyDown={event => { if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); closeContext() } }}><h4>Source context</h4><button onClick={closeContext}>Close proposal context</button>{context.warning && <p role="status">{context.warning}</p>}{context.messages.map(passage => <article key={passage.id}><small>{passage.role} · {passage.path}:{passage.line}</small><pre>{passage.text}</pre></article>)}</section>}
    <details><summary>Run and provenance</summary><p>Run {proposal.run}</p>{proposal.evidence.map((item, index) => <p key={index}>Source excerpt {item.source.id}</p>)}</details>
  </article>
}

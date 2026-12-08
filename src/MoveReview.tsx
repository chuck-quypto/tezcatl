import { useState } from 'react'
import type { ReviewedMove } from './vault'

export function Change({ path, before, after }: ReviewedMove['plan']['changes'][number]) {
  const [expanded, setExpanded] = useState(false)
  return <details onToggle={event => setExpanded(event.currentTarget.open)}><summary>{path}</summary>{expanded && <div className="reference-change"><div><h3>Before</h3><pre>{before}</pre></div><div><h3>After</h3><pre>{after}</pre></div></div>}</details>
}

export function MoveReview({ review, busy, onApply, onBack, onClose }: { review: ReviewedMove; busy: boolean; onApply: () => void; onBack: () => void; onClose: () => void }) {
  const { plan } = review
  return <section className="organize-panel move-review" aria-label="Review move" onKeyDown={event => { if (event.key === 'Escape' && !busy) { event.preventDefault(); onClose() } }}>
    <h2>Review move</h2><p>{plan.source} → {plan.destination}</p>
    <p>{plan.changes.length} notes have resolved references to update. Expand each note to review its before and after text. Files are checked again before applying.</p>
    {plan.changes.map(change => <Change key={change.path} {...change} />)}
    {plan.ambiguous.length > 0 && <><h3>Ambiguous references left unchanged ({plan.ambiguous.length})</h3><ul>{plan.ambiguous.map((link, index) => <li key={index}>{link.path}:{link.line} · {link.label}</li>)}</ul></>}
    <p>A failed reference write leaves recovery drafts for unfinished edits. The move and reference edits are separate file operations.</p>
    <button autoFocus disabled={busy} onClick={onApply}>Apply reviewed move</button> <button disabled={busy} onClick={onBack}>Change destination</button> <button disabled={busy} onClick={onClose}>Cancel</button>
  </section>
}

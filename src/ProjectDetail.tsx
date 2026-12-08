import { useLayoutEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { Details, Info } from './Details'
import { approvalLabel, approveOrder, detailTabs, health, key, openLink, ready, tiers, type Change, type Charter, type DetailTab, type Entry, type OrderEdit, type ProjectData, type WorkOrder } from './projectData'
import { daysAgo, fullTime, label, repoLabel, shortTask, when } from './plain'

const attentionChoices = ['daily', 'weekly', 'monthly', 'only-when-blocked'] as const
const lines = (text: string) => text.split('\n').map(line => line.trim()).filter(Boolean)

// The fields a plan form edits, as text.
type Form = { tier: string; goal: string; doneWhen: string; milestone: string; milestoneDoneWhen: string; milestoneTarget: string; attention: string; notes: string; questions: string; decision: string }
const formOf = (charter: Charter): Form => ({
  tier: charter.tier, goal: charter.goal, doneWhen: charter.doneWhen.join('\n'), milestone: charter.milestone.name,
  milestoneDoneWhen: charter.milestone.done_when.join('\n'), milestoneTarget: charter.milestone.target, attention: charter.attention,
  notes: charter.notes, questions: charter.questions.join('\n'), decision: '',
})
// Only what the owner changed, so edits made elsewhere to other fields survive.
function changed(before: Form, after: Form): Change {
  const change: Change = {}
  if (after.tier !== before.tier) change.tier = after.tier
  if (after.goal !== before.goal) change.goal = after.goal
  if (after.doneWhen !== before.doneWhen) change.doneWhen = lines(after.doneWhen)
  if (after.milestone !== before.milestone) change.milestone = after.milestone
  if (after.milestoneDoneWhen !== before.milestoneDoneWhen) change.milestoneDoneWhen = lines(after.milestoneDoneWhen)
  if (after.milestoneTarget !== before.milestoneTarget) change.milestoneTarget = after.milestoneTarget
  if (after.attention !== before.attention && after.attention) change.attention = after.attention
  if (after.notes !== before.notes) change.notes = after.notes
  if (after.questions !== before.questions) change.questions = lines(after.questions)
  if (after.decision.trim()) change.decision = after.decision
  return change
}
// Which form field a question's answer fills.
const target: Record<string, keyof Form> = { tier: 'tier', goal: 'goal', doneWhen: 'doneWhen', milestone: 'milestone', milestoneDoneWhen: 'milestoneDoneWhen', attention: 'attention', notes: 'notes', decision: 'decision' }

function PlanForm({ entry, busy, onSave }: { entry: Entry; busy: boolean; onSave: (change: Change) => Promise<boolean> }) {
  const [before, setBefore] = useState(() => formOf(entry.charter))
  const [form, setForm] = useState(before)
  const set = (name: keyof Form) => (event: { target: { value: string } }) => setForm(current => ({ ...current, [name]: event.target.value }))
  const change = changed(before, form)
  return <form className="plan-form" aria-label={`Plan for ${entry.repo}`} onSubmit={event => { event.preventDefault(); void onSave(change).then(ok => { if (ok) { const next = { ...form, decision: '' }; setBefore(next); setForm(next) } }) }}>
    {entry.questions.length > 0 && <div className="plan-questions"><h4>Still to settle</h4><ul>{entry.questions.map(question => <li key={question.field + question.ask}>{question.ask}
      {question.recommended && <> <small>Suggested: {question.recommended}</small>{question.why && <Info text={question.why} />} {target[question.field] && <button type="button" className="link-button" onClick={() => setForm(current => ({ ...current, [target[question.field]]: question.recommended }))}>Use</button>}</>}
    </li>)}</ul></div>}
    <fieldset><legend>Where it is going</legend>
      <label>Tier <select value={form.tier} onChange={set('tier')}>{tiers.map(tier => <option key={tier} value={tier}>{label(tier)}</option>)}</select></label>
      <label>Goal <textarea rows={2} value={form.goal} onChange={set('goal')} /></label>
      <label>Done when (one per line) <textarea rows={3} value={form.doneWhen} onChange={set('doneWhen')} /></label>
    </fieldset>
    <fieldset><legend>Current milestone</legend>
      <label>Name <input value={form.milestone} onChange={set('milestone')} /></label>
      <label>Done when (one per line) <textarea rows={2} value={form.milestoneDoneWhen} onChange={set('milestoneDoneWhen')} /></label>
      <label>Target date <input type="date" value={form.milestoneTarget} onChange={set('milestoneTarget')} /></label>
    </fieldset>
    <fieldset><legend>Working with you</legend>
      <label>How often to update me <select value={form.attention} onChange={set('attention')}><option value="">not set</option>{attentionChoices.map(choice => <option key={choice} value={choice}>{label(choice)}</option>)}</select></label>
      <label>Notes for agents <textarea rows={3} value={form.notes} onChange={set('notes')} /></label>
      <label>Open questions (one per line) <textarea rows={2} value={form.questions} onChange={set('questions')} /></label>
      <label>Record a decision <input value={form.decision} placeholder="Something you decided, logged with today's date" onChange={set('decision')} /></label>
    </fieldset>
    <div className="today-actions"><button className="handoff-primary" disabled={busy || (!entry.draft && !Object.keys(change).length)}>{entry.draft ? 'Confirm plan' : 'Save plan'}</button></div>
  </form>
}

function OrderForm({ order, busy, onSave, onCancel }: { order: WorkOrder; busy: boolean; onSave: (edit: OrderEdit) => void; onCancel: () => void }) {
  const [task, setTask] = useState(order.task)
  const [acceptance, setAcceptance] = useState(order.acceptance.join('\n'))
  const [harness, setHarness] = useState(order.harness)
  // Empty: the prompt is built from the fields, so later edits reach it.
  const [prompt, setPrompt] = useState(order.promptOverride)
  const edit: OrderEdit = {
    ...(task.trim() !== order.task ? { task } : {}),
    ...(acceptance.trim() !== order.acceptance.join('\n') ? { acceptance: lines(acceptance) } : {}),
    ...(harness.trim() !== order.harness ? { harness } : {}),
    ...(prompt.trim() !== order.promptOverride.trim() ? { prompt } : {}),
  }
  return <form aria-label={`Edit ${shortTask(order.task)}`} className="plan-form" onSubmit={event => { event.preventDefault(); onSave(edit) }}>
    <label>Task <input value={task} onChange={event => setTask(event.target.value)} /></label>
    <label>Done when, one per line <textarea rows={3} value={acceptance} onChange={event => setAcceptance(event.target.value)} /></label>
    <label>Harness <input value={harness} onChange={event => setHarness(event.target.value)} /></label>
    <label>Your own prompt, instead of the one built from these fields <textarea rows={6} value={prompt} placeholder={order.prompt} onChange={event => setPrompt(event.target.value)} /></label>
    <span className="today-actions"><button type="submit" className="handoff-primary" disabled={busy || !Object.keys(edit).length}>Save task</button><button type="button" onClick={onCancel}>Cancel</button></span>
  </form>
}

function OrderRow({ order, data, runs }: { order: WorkOrder; data: ProjectData; runs: boolean | null }) {
  const { busy, act, setNote } = data
  const [editing, setEditing] = useState(false)
  const [reviewedRevision, setReviewedRevision] = useState<string | null>(null)
  const [rejecting, setRejecting] = useState(false)
  const [reason, setReason] = useState('')
  const decide = (action: string, why = '') => invoke<WorkOrder>('decide_work_order', { id: order.id, action, reason: why })
  const canApprove = order.state === 'proposed' || (order.state === 'approved' && runs === true && (!order.approval?.unattended || order.approval.revision !== order.revision))
  const reviewing = reviewedRevision === order.revision
  const runMyself = () => act(async () => {
    await navigator.clipboard.writeText(order.prompt)
    await decide('start')
    return `Prompt copied: paste it into ${order.harness}.`
  })
  return <li className="order">
    <p><span className={`tag tag-${order.state}`}>{label(order.state)}</span> {shortTask(order.task)}{order.edited && <small className="muted"> · edited</small>}</p>
    <p className="muted">Runs in {order.harness}{order.acceptance.length > 0 && ` · Done when: ${order.acceptance.join('; ')}`}</p>
    {['closed', 'rejected'].includes(order.state) && order.reason && <p className="muted">{order.reason}</p>}
    <div className="tech-details">
      <button className="link-button" aria-expanded={reviewing} onClick={() => setReviewedRevision(reviewing ? null : order.revision)}>Review saved task</button>
      {reviewing && <div>
        {shortTask(order.task) !== order.task && <p>{order.task}</p>}
        <dl>
          <dt>Scope</dt><dd>{order.scope}</dd>
          <dt>Branch</dt><dd>{order.branch}</dd>
          <dt>Harness</dt><dd>{order.harness}</dd>
          <dt>Model</dt><dd>{order.model || 'Harness default'}</dd>
        </dl>
        <p>Saved prompt</p><pre aria-label="Saved prompt">{order.prompt}</pre>
      </div>}
    </div>
    <span className="today-actions">
      {canApprove && <button className="handoff-primary" disabled={busy || editing || runs === null || (runs && !reviewing)} onClick={() => void act(() => approveOrder(order, runs === true), runs ? 'Approved: Tezcatl will run it.' : 'Approved.')}>{approvalLabel(runs)}</button>}
      {order.state === 'proposed' && <>
        <button className="quiet-button" disabled={busy} onClick={() => setEditing(!editing)}>Edit</button>
        <button className="quiet-button" disabled={busy} onClick={() => { setRejecting(true); setReason('') }}>Reject</button></>}
      {order.state === 'approved' && <button className={runs ? 'quiet-button' : 'handoff-primary'} disabled={busy} onClick={() => void runMyself()}>Run it myself (copy prompt)</button>}
      {order.state === 'started' && <button disabled={busy} onClick={() => void act(() => decide('finish'), 'Marked done.')}>Mark done</button>}
    </span>
    {rejecting && <form aria-label={`Reject ${shortTask(order.task)}`} className="today-actions" onSubmit={event => {
      event.preventDefault()
      void act(() => decide('reject', reason), 'Rejected; it will not be proposed again.').then(ok => { if (ok) setRejecting(false) })
    }}><input aria-label="Why not" placeholder="Why not?" value={reason} onChange={event => setReason(event.target.value)} /><button type="submit" disabled={busy || !reason.trim()}>Reject</button><button type="button" className="quiet-button" onClick={() => setRejecting(false)}>Cancel</button></form>}
    {editing && <OrderForm order={order} busy={busy} onCancel={() => setEditing(false)} onSave={edit => void act(() => invoke<WorkOrder>('edit_work_order', { id: order.id, edit }), 'Task saved.').then(ok => { if (ok) setEditing(false); setNote(ok ? 'Task saved.' : '') })} />}
  </li>
}

// One project in full: where it stands, its work, its plan and recent activity.
export function ProjectDetail({ repo, tab, data, onTab, onClose, onDecision }: { repo: string; tab: DetailTab; data: ProjectData; onTab: (tab: DetailTab) => void; onClose: () => void; onDecision?: (run: number) => void }) {
  const { overview, statuses, suggestions, orders, dispatch, busy, act } = data
  const entries = overview?.entries ?? []
  const index = entries.findIndex(entry => key(entry.repo) === key(repo))
  const entry = entries[index]
  const status = statuses[key(repo)]
  const suggestion = suggestions?.suggestions.find(item => key(item.project) === key(repo))
  const mine = orders.filter(order => key(order.repo) === key(repo))
  const dispatched = dispatch?.pulls?.filter(pr => key(pr.repo) === key(repo)) ?? []
  const runs = data.runsAfterApproval(repo)
  const state = health(entry, status)
  const pulls = status?.remote.pulls ?? []
  const readyIssues = (status?.remote.issues ?? []).filter(ready)
  const merged = (status?.remote.done ?? []).filter(item => item.kind === 'pull').slice(0, 5)
  const sameTier = (other?: Entry) => !!entry && !entry.draft && other?.charter.tier === entry.charter.tier && !other.draft
  const project = data.portfolio?.tracked.find(item => key(item.name) === key(repo))
  const heading = useRef<HTMLHeadingElement>(null)
  useLayoutEffect(() => {
    if (window.matchMedia?.('(max-width: 1000px)').matches) heading.current?.focus()
  }, [repo])

  return <aside className="project-detail" aria-label={`${repoLabel(repo)} details`}>
    <header>
      <div><h3 ref={heading} tabIndex={-1}>{repoLabel(repo)} <span className={`health health-${state.tone}`}><span className="health-dot" aria-hidden="true" />{state.word}</span></h3><small className="muted">{repo}{project?.private && ' · private'}</small></div>
      <button className="quiet-button" aria-label="Close project" onClick={onClose}>✕</button>
    </header>
    <div className="activity-tabs" role="tablist" aria-label="Project details" onKeyDown={event => {
      // Arrow keys, Home and End move between tabs, as the tab pattern expects.
      const index = detailTabs.findIndex(([value]) => value === tab)
      const step = { ArrowRight: 1, ArrowLeft: -1, Home: -index, End: detailTabs.length - 1 - index }[event.key]
      if (step === undefined) return
      event.preventDefault()
      const [next] = detailTabs[(index + step + detailTabs.length) % detailTabs.length]
      onTab(next)
      event.currentTarget.querySelector<HTMLElement>(`#tab-${next}`)?.focus()
    }}>{detailTabs.map(([value, name]) => <button key={value} id={`tab-${value}`} role="tab" aria-selected={tab === value} aria-controls={`panel-${value}`} tabIndex={tab === value ? 0 : -1} onClick={() => onTab(value)}>{name}</button>)}</div>

    {tab === 'overview' && <div role="tabpanel" id="panel-overview" aria-labelledby="tab-overview">
      <p>{entry?.charter.goal || project?.description || <span className="muted">No goal yet.</span>}</p>
      {entry?.charter.milestone.name && <section><h4>Milestone: {entry.charter.milestone.name}{entry.charter.milestone.target && <small className="muted"> · by {entry.charter.milestone.target}</small>}</h4>
        {!!entry.briefing?.items.length && <ul className="checklist">{entry.briefing.items.map((item, i) => <li key={i}>{item.evidence ? '✓' : '○'} {item.text}{item.evidence && <small className="muted"> · {item.evidence.url ? <button className="link-button" onClick={() => openLink(item.evidence!.url!)}>{item.evidence.what}</button> : item.evidence.what}</small>}</li>)}</ul>}
      </section>}
      {!!entry?.briefing?.signals.length && <ul className="signals">{entry.briefing.signals.map(signal => <li key={signal.kind}><strong>{label(signal.kind)}:</strong> {signal.why}</li>)}</ul>}
      {status?.error && <p className="muted">GitHub didn't answer{status.fetched !== null && ', so this is the last answer it gave'}. <Info text={status.error} /></p>}
      {pulls.length > 0 && <section><h4>Open pull requests</h4><ul className="pull-cards">{pulls.map(pull => <li key={pull.number}>
        <button className="link-button" onClick={() => openLink(pull.url)}>#{pull.number} {pull.title}</button>
        <span className="chips">{pull.checks === 'failing' && <span className="chip chip-red">Checks failing</span>}{pull.mergeable === 'CONFLICTING' && <span className="chip chip-red">Conflict</span>}{pull.checks === 'pending' && <span className="chip">Checks running</span>}{pull.draft && <span className="chip">Draft</span>}{pull.review && <span className="chip">{label(pull.review)}</span>}<small className="muted" title={fullTime(pull.updated)}>{daysAgo(pull.updated)}</small></span>
      </li>)}</ul></section>}
      {readyIssues.length > 0 && <section><h4>Ready issues</h4><ul>{readyIssues.slice(0, 8).map(issue => <li key={issue.number}><button className="link-button" onClick={() => openLink(issue.url)}>#{issue.number} {issue.title}</button></li>)}</ul></section>}
      {merged.length > 0 && <section><h4>Recently merged</h4><ul>{merged.map(item => <li key={item.number}><button className="link-button" onClick={() => openLink(item.url)}>{item.title}</button> <small className="muted" title={fullTime(item.at)}>{daysAgo(item.at)}</small></li>)}</ul></section>}
      {project && <p><button className="link-button" onClick={() => openLink(project.url)}>Open on GitHub</button></p>}
    </div>}

    {tab === 'work' && <div role="tabpanel" id="panel-work" aria-labelledby="tab-work">
      {dispatched.length > 0 && <section><h4>Dispatched PRs</h4><ul className="order-list">{dispatched.map(pr =>
        <li key={pr.parentRunId}>
          {pr.url ? <button className="link-button" onClick={() => openLink(pr.url!)}>#{pr.prNumber} {pr.task}</button> : pr.task}
          {' '}<span className="today-badge" title={pr.detail}>{pr.badge}</span>
          {onDecision && overview?.asks?.some(ask => ask.dispatchedPr?.parentRunId === pr.parentRunId) &&
            <button className="link-button" onClick={() => onDecision(pr.parentRunId)}>View decision for PR #{pr.prNumber}</button>}
        </li>)}</ul></section>}
      {suggestion ? <section><h4>Next up</h4>
        <p>{suggestion.work.url ? <button className="link-button" onClick={() => openLink(suggestion.work.url!)}>{suggestion.work.task}</button> : suggestion.work.task}</p>
        <p className="muted">{suggestion.work.reason}{suggestion.intent?.length ? ` Priority: ${suggestion.intent.join('; ')}.` : ''}</p>
        <p>Run in <span className="project-harness">{suggestion.harness}</span>{suggestion.reviewFirst && ' · start with a review'}{suggestion.harnessReasons.length > 0 && <Info text={`Why ${suggestion.harness}: ${suggestion.harnessReasons.join('; ')}`} />}</p>
        <span className="today-actions"><button className="quiet-button" onClick={() => void navigator.clipboard.writeText(suggestion.prompt).then(() => data.setNote('Prompt copied.'), () => data.setNote('Copy failed.'))}>Copy prompt</button></span>
        {suggestion.alternatives.length > 0 && <details><summary>Also possible ({suggestion.alternatives.length})</summary><ul>{suggestion.alternatives.map(work => <li key={work.task}>{work.task} <small className="muted">{work.reason}</small></li>)}</ul></details>}
      </section> : <p className="muted">Nothing to suggest yet.</p>}
      <section><h4>Tasks</h4>
        {mine.filter(order => !['rejected', 'closed', 'finished'].includes(order.state)).length ? <ul className="order-list">{mine.filter(order => !['rejected', 'closed', 'finished'].includes(order.state)).map(order => <OrderRow key={order.id} order={order} data={data} runs={runs} />)}</ul> : <p className="muted">No open tasks. Tasks are drafted from the top suggestions.</p>}
        {mine.some(order => ['rejected', 'closed', 'finished'].includes(order.state)) && <details><summary>Earlier tasks</summary><ul className="order-list">{mine.filter(order => ['rejected', 'closed', 'finished'].includes(order.state)).map(order => <OrderRow key={order.id} order={order} data={data} runs={runs} />)}</ul></details>}
      </section>
      {dispatch && dispatch.runs.some(run => key(run.repo) === key(repo)) && <section><h4>Runs</h4><ul>{dispatch.runs.filter(run => key(run.repo) === key(repo)).map(run => <li key={run.id}>{run.harness}: {run.outcome}{run.url ? <> · <button className="link-button" onClick={() => openLink(run.url!)}>open pull request</button></> : run.detail ? <small className="muted"> · {run.detail.split('\n')[0]}</small> : null}</li>)}</ul></section>}
    </div>}

    {tab === 'plan' && <div role="tabpanel" id="panel-plan" aria-labelledby="tab-plan">
      {!entry ? <p className="muted">Reading the plan…</p> : <>
        {!entry.draft && <span className="today-actions"><button className="quiet-button" aria-label={`Move ${repoLabel(repo)} up`} disabled={busy || !sameTier(entries[index - 1])} onClick={() => void act(() => invoke('move_charter', { repo, up: true }))}>Move up</button><button className="quiet-button" aria-label={`Move ${repoLabel(repo)} down`} disabled={busy || !sameTier(entries[index + 1])} onClick={() => void act(() => invoke('move_charter', { repo, up: false }))}>Move down</button></span>}
        {entry.draft && <p className="muted">This is a draft from GitHub and your sessions. Saving it confirms the plan.</p>}
        <PlanForm key={entry.charter.updated + entry.repo} entry={entry} busy={busy} onSave={change => act(() => invoke<string | null>('set_charters', { changes: [[entry.repo, entry.draft ? { tier: entry.charter.tier, ...change } : change]] }), 'Plan saved.')} />
        {entry.charter.decisions.length > 0 && <details><summary>Decisions ({entry.charter.decisions.length})</summary><ul>{entry.charter.decisions.map((decision, i) => <li key={i}><small className="muted">{decision.date}</small> {decision.text}</li>)}</ul></details>}
      </>}
    </div>}

    {tab === 'activity' && <div role="tabpanel" id="panel-activity" aria-labelledby="tab-activity">
      {status?.sessions.latest.length ? <section><h4>Recent sessions</h4><ul>{status.sessions.latest.map(session => <li key={session.harness + session.lastActive + session.title}>{session.title} <small className="muted" title={fullTime(session.lastActive)}>{session.harness} · {when(session.lastActive)}</small></li>)}</ul>
        <p className="muted">{status.sessions.recent} {status.sessions.recent === 1 ? 'session' : 'sessions'} this week{status.sessions.harnesses.length > 0 && ` (${status.sessions.harnesses.map(([harness, count]) => `${harness} ${count}`).join(', ')})`}</p>
        <Details>Sessions from {status.sessions.folders.join(', ')}</Details></section> : <p className="muted">No sessions on this project yet.</p>}
      {merged.length > 0 && <section><h4>Recently merged</h4><ul>{merged.map(item => <li key={item.number}>{item.title} <small className="muted" title={fullTime(item.at)}>{daysAgo(item.at)}</small></li>)}</ul></section>}
      {!!status?.remote.documents.length && <section><h4>Plan or handoff</h4>{status.remote.documents.map(document => <details key={document.path}><summary>{document.path.split('/').pop()}</summary><pre className="project-document">{document.excerpt}</pre></details>)}</section>}
    </div>}
  </aside>
}

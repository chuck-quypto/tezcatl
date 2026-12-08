import type { ReactNode } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { approvalLabel, approveOrder, decisionRow, describe, key, openLink, shortRepo, type DetailTab, type ProjectData } from './projectData'
import { label, repoLabel, shortTask } from './plain'

type Need = { id: string; tone: 'red' | 'amber' | 'cyan'; kind: string; repo?: string; text: string; why?: string; actions: ReactNode }

// Everything waiting on the owner's word across all projects, most urgent first, each settled
// from its own row.
export function NeedsYou({ data, onOpen, onManage }: { data: ProjectData; onOpen: (repo: string, trigger: HTMLButtonElement, tab?: DetailTab) => void; onManage: () => void }) {
  const { portfolio, statuses, overview, orders, busy, act } = data
  const needs: Need[] = []

  for (const project of portfolio?.tracked ?? []) {
    const pulls = statuses[key(project.name)]?.remote.pulls ?? []
    for (const pull of pulls.filter(pull => pull.checks === 'failing' || pull.mergeable === 'CONFLICTING')) {
      const dispatched = data.dispatch?.pulls?.find(pr => key(pr.repo) === key(project.name) && pr.prNumber === pull.number)
      if (dispatched && (dispatched.needsDecision || ['fix_queued', 'fix_running', 'limit_reached', 'closed'].includes(dispatched.state))) continue
      const failing = pull.checks === 'failing'
      needs.push({
        id: `pull:${project.name}:${pull.number}`, tone: 'red', kind: failing ? 'Checks failing' : 'Merge conflict', repo: project.name,
        text: `#${pull.number} ${pull.title}`,
        actions: <button onClick={() => openLink(pull.url)}>Open pull request</button>,
      })
    }
  }
  for (const order of orders.filter(order => order.state === 'proposed')) {
    const runs = data.runsAfterApproval(order.repo)
    needs.push({
      id: `order:${order.id}`, tone: 'amber', kind: 'Approve task', repo: order.repo, text: shortTask(order.task),
      actions: <>{runs !== true && <button className="handoff-primary" disabled={busy || runs === null} onClick={() => void act(() => approveOrder(order, false), `Approved: ${shortTask(order.task)}`)}>{approvalLabel(runs)}</button>}<button className={runs ? 'handoff-primary' : 'quiet-button'} onClick={event => onOpen(order.repo, event.currentTarget, 'work')}>Review</button></>,
    })
  }
  for (const ask of (overview?.asks ?? []).filter(ask => ask.kind !== 'proposal')) {
    const pr = ask.dispatchedPr
    const stalled = pr && pr.state !== 'ready_for_review'
    const answer = (option: string) => act(async () => {
      if (pr?.url && option.startsWith('Open PR')) await invoke('open_web_link', { url: pr.url })
      return invoke('answer_ask', { reviewed: ask, label: option })
    }, `Answered ${option}.`)
    const need: Need = {
      id: pr ? decisionRow(pr.parentRunId) : `ask:${ask.repo}:${ask.kind}`,
      tone: stalled ? 'red' : 'amber', kind: pr ? (stalled ? 'Needs decision' : 'PR review') : label(ask.kind),
      repo: ask.repo, text: shortRepo(ask.question, ask.repo), why: ask.why,
      actions: ask.options.map(option => <button key={option.label} className={ask.recommended.split(', ').includes(option.label) ? 'handoff-primary' : undefined} disabled={busy} aria-description={ask.recommended.split(', ').includes(option.label) ? 'Recommended' : undefined} onClick={() => void answer(option.label)}>{option.label[0].toUpperCase() + option.label.slice(1)}{ask.recommended.split(', ').includes(option.label) && ' (recommended)'}</button>),
    }
    if (stalled) needs.unshift(need)
    else needs.push(need)
  }
  for (const proposal of overview?.proposals ?? []) {
    needs.push({
      id: `proposal:${proposal.id}`, tone: 'amber', kind: 'From your chats', repo: proposal.repo, text: describe(proposal.change), why: [proposal.reason, proposal.quote && `“${proposal.quote}”`].filter(Boolean).join(' '),
      actions: <><button className="handoff-primary" disabled={busy} onClick={() => void act(() => invoke('decide_charter_proposal', { id: proposal.id, accept: true }), 'Applied.')}>Accept</button><button className="quiet-button" disabled={busy} onClick={() => void act(() => invoke('decide_charter_proposal', { id: proposal.id, accept: false }), 'Dropped.')}>Reject</button></>,
    })
  }
  for (const entry of (overview?.entries ?? []).filter(entry => !entry.draft && entry.questions.length)) {
    needs.push({
      id: `questions:${entry.repo}`, tone: 'cyan', kind: 'Plan questions', repo: entry.repo, text: `${entry.questions.length} ${entry.questions.length === 1 ? 'question' : 'questions'} about the plan`,
      actions: <button onClick={event => onOpen(entry.repo, event.currentTarget, 'plan')}>Answer</button>,
    })
  }
  const drafts = (overview?.entries ?? []).filter(entry => entry.draft).length
  if (drafts) needs.push({ id: 'drafts', tone: 'cyan', kind: 'Plans', text: `${drafts} ${drafts === 1 ? 'project has' : 'projects have'} no plan yet`, actions: <button onClick={onManage}>Review</button> })
  const fresh = portfolio?.new.length ?? 0
  if (fresh) needs.push({ id: 'new', tone: 'cyan', kind: 'GitHub', text: `${fresh} new ${fresh === 1 ? 'repository' : 'repositories'} on GitHub`, actions: <button onClick={onManage}>Review</button> })

  return <section className="needs-you" aria-label="Needs you">
    <h3 className="section-label">Needs you{needs.length ? ` (${needs.length})` : ''}</h3>
    {!needs.length ? <p className="muted">{data.overview ? 'Nothing needs you right now.' : data.error ? 'What needs you could not be checked.' : 'Checking what needs you…'}</p>
      : <ul>{needs.map(need => <li key={need.id} id={need.id} tabIndex={-1} className={`need need-${need.tone}`}>
        <span className="need-dot" aria-hidden="true" />
        <span className="need-kind">{need.kind}</span>
        {need.repo && <button className="link-button need-repo" title={need.repo} onClick={event => onOpen(need.repo!, event.currentTarget)}>{repoLabel(need.repo)}</button>}
        <span className="need-text">{need.text}{need.why && <small className="need-why">{need.why}</small>}</span>
        <span className="need-actions">{need.actions}</span>
      </li>)}</ul>}
  </section>
}

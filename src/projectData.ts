import { useCallback, useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { friendlyError, rememberOwner, repoLabel } from './plain'

// Everything the Projects page shows, from the native commands behind it.

export type Project = {
  name: string; url: string; description: string; private: boolean; archived: boolean; fork: boolean; pushedAt: string
  decision: 'new' | 'tracked' | 'ignored'; decided: number | null; missing: boolean
}
// Scans list the owner's own repositories, so their account is the most common owner here.
export function rememberPortfolio(portfolio: Portfolio | null | undefined) {
  if (portfolio) rememberOwner([...portfolio.tracked ?? [], ...portfolio.new ?? [], ...portfolio.ignored ?? []].map(project => project.name))
}
export type ScanStatus = { at: number; error: string | null; found: number; added: number }
export type Portfolio = { tracked: Project[]; new: Project[]; ignored: Project[]; lastScan: ScanStatus | null; lastSuccess: number | null }

export type Pull = { number: number; title: string; url: string; draft: boolean; author: string; updated: string; checks: 'passing' | 'failing' | 'pending' | 'none'; review: string; mergeable: string }
export type Issue = { number: number; title: string; url: string; labels: string[]; updated: string; blocked?: boolean }
export type Finished = { kind: string; number: number; title: string; url: string; at: string }
export type ProjectStatus = {
  name: string; url: string; description: string; pushedAt: string; fetched: number | null; error: string | null
  remote: { pulls: Pull[]; issues: Issue[]; commits: { sha: string; message: string; author: string; date: string }[]; documents: { path: string; excerpt: string }[]; done?: Finished[] }
  sessions: { recent: number; harnesses: [string, number][]; lastActive: string | null; latest: { title: string; harness: string; lastActive: string; latestMessage: string }[]; folders: string[] }
}

export type Work = { task: string; reason: string; url: string | null; kind: string; priority: number }
export type Suggestion = { project: string; work: Work; alternatives: Work[]; harness: string; harnessReasons: string[]; reviewFirst: boolean; prompt: string; intent?: string[] }
export type Suggestions = {
  suggestions: Suggestion[]; notices: string[]; preferences: string
  headroom: { harness: string; remainingPercent: number; window: string; resetsAt: number | null; observedAt: number; stale: boolean }[]
}

export type Charter = {
  repo: string; tier: string; rank: number | null; goal: string; doneWhen: string[]
  milestone: { name: string; done_when: string[]; target: string }
  attention: string; autonomy: string; standing: string[]; harness: string; budget: { runs_per_day: number }
  updated: string; notes: string; decisions: { date: string; text: string }[]; questions: string[]
}
export type Question = { field: string; ask: string; recommended: string; why: string }
export type Change = Partial<{
  tier: string; rank: number; goal: string; doneWhen: string[]; milestone: string; milestoneDoneWhen: string[]; milestoneTarget: string
  attention: string; autonomy: string; standing: string[]; harness: string; runsPerDay: number; notes: string; questions: string[]; decision: string
}>
export type Proposal = { id: number; repo: string; change: Change; reason: string; quote: string; created: number }
export type Briefing = {
  repo: string; tier: string; state: string; signals: { kind: string; why: string }[]; milestone: string; target: string
  items: { text: string; evidence: { what: string; url: string | null } | null }[]
  lastMoved: string | null; idleDays: number | null; recentSessions: number; openPulls: number; failingPulls: number; blockedIssues: number; latest: string[]
}
export type Ask = { repo: string; kind: string; question: string; options: { label: string; change: Change | null }[]; recommended: string; why: string; proposal: number | null; dispatchedPr?: DispatchedPr; planRevisions: Record<string, string> }
export type Entry = { repo: string; charter: Charter; draft: boolean; questions: Question[]; briefing?: Briefing | null }
export type Overview = {
  entries: Entry[]
  proposals: Proposal[]; focusLimit: number; notices: string[]; asks?: Ask[]
  sync: { at: number; repo: string; error: string | null; pending: number } | null
}

export type WorkOrder = {
  id: number; repo: string; task: string; scope: string; acceptance: string[]; harness: string; model: string; branch: string
  runsPerDay: number; promptOverride: string; state: 'proposed' | 'approved' | 'started' | 'finished' | 'rejected' | 'closed'; reason: string; edited: boolean; prompt: string
  revision: string; approval?: { revision: string; unattended: boolean }
  followUp?: { parentRunId: number; attempt: number; headSha: string }
}
export type OrderEdit = Partial<{ task: string; scope: string; acceptance: string[]; harness: string; prompt: string }>
export type DispatchStatus = {
  paused: boolean
  // Projects that let Tezcatl run approved tasks; empty means nothing can run.
  enabled?: string[]
  runs: { id: number; order: number; repo: string; harness: string; outcome: string; detail: string; url: string | null }[]
  waiting: { order: number; repo: string; task: string; why: string }[]
  pulls?: DispatchedPr[]
  rollup?: { readyForReview: number; inFlightFixes: number; waitingOnChecks: number; merged: number; needsDecision: number; awaitingPr: number }
}

export type DispatchedPr = {
  parentRunId: number; repo: string; prNumber: number | null; url: string | null
  task: string; changes: string; headSha: string; detail: string; needsDecision: boolean
  state: 'awaiting_pr' | 'checks_pending' | 'checks_failing' | 'fix_queued' | 'fix_running' | 'ready_for_review' | 'merged' | 'closed' | 'limit_reached'
  badge: string; attempt: number; maxAttempts: number; fixOrderId: number | null
}

export const decisionRow = (run: number) => `dispatched-decision-${run}`

export type Report = { id: number; created: number; since: number; markdown: string }

export const tiers = ['focus', 'active', 'maintain', 'parked', 'done'] as const
export const detailTabs = [['overview', 'Overview'], ['work', 'Work'], ['plan', 'Plan'], ['activity', 'Activity']] as const
export type DetailTab = (typeof detailTabs)[number][0]
export const interviewPrompt = 'Use the Tezcatl charter_interview tool to interview me about my projects. Ask me a few questions at a time, offer your recommended answer when there is one, and record each of my answers with set_charter as soon as I give it. Keep going until I say stop.'
// Matches projects::STALE_AFTER_MS: the list is rescanned on opening when older than this.
export const staleAfterMs = 6 * 60 * 60 * 1000
// Autonomy levels under which Tezcatl runs approved orders itself (dispatch::DISPATCHING).
export const dispatching = ['approve-each', 'standing', 'milestone']
export function approvalLabel(runs: boolean | null) {
  if (runs === null) return 'Refresh plan to approve'
  return runs ? 'Let Tezcatl run it' : 'Approve'
}

export const approveOrder = (order: WorkOrder, unattended: boolean) => invoke<WorkOrder>('decide_work_order', {
  id: order.id, action: 'approve', reason: '', approval: { revision: order.revision, unattended },
})

export const openLink = (url: string) => void invoke('open_web_link', { url }).catch(() => undefined)
// Matches Issue::ready: labelled ready and not blocked by an open issue.
export const ready = (issue: Issue) => !issue.blocked && issue.labels.some(label => label.toLowerCase().includes('ready'))
export const key = (repo: string) => repo.toLowerCase()
export const describe = (change: Change) => Object.entries(change).map(([name, value]) => `${name.replace(/[A-Z]/g, c => ` ${c.toLowerCase()}`)} → ${Array.isArray(value) ? value.join('; ') : value}`).join(', ')
// A question names the repository in full; the page shows its short name.
export const shortRepo = (text: string, repo: string) => text.split(repo).join(repoLabel(repo))

export type ProjectData = ReturnType<typeof useProjectData>

// Loads the page's data when it opens and after every action, rescanning GitHub on opening (and
// hourly while open) when the last scan is stale.
export function useProjectData(visible: boolean) {
  const [portfolio, setPortfolio] = useState<Portfolio | null>(null)
  const [statuses, setStatuses] = useState<Record<string, ProjectStatus>>({})
  const [suggestions, setSuggestions] = useState<Suggestions | null>(null)
  const [overview, setOverview] = useState<Overview | null>(null)
  const [chartersCurrent, setChartersCurrent] = useState(false)
  const latestLoad = useRef(0)
  const [orders, setOrders] = useState<WorkOrder[]>([])
  const [dispatch, setDispatch] = useState<DispatchStatus | null>(null)
  const [busy, setBusy] = useState(false)
  const [checking, setChecking] = useState(false)
  const [note, setNote] = useState('')
  const [error, setError] = useState('')
  const [loadError, setLoadError] = useState('')

  const showStatus = (list: ProjectStatus[]) => setStatuses(Object.fromEntries(list.map(status => [key(status.name), status])))
  // Each part loads on its own, so one failing command leaves the rest on screen and says so.
  const loadDetails = useCallback(async (refresh = false) => {
    const load = ++latestLoad.current
    setChartersCurrent(false)
    const failed: unknown[] = []
    // Status reconciliation may close a fix or raise a decision. Read both after the refresh.
    const list = await invoke<ProjectStatus[]>('project_status', { refresh }).catch(reason => { failed.push(reason); return undefined })
    if (load !== latestLoad.current) return
    if (list) showStatus(list)
    const [charters, dispatchStatus] = await Promise.all([
      invoke<Overview | undefined>('project_charters', { sync: false }).catch(reason => { failed.push(reason); return undefined }),
      invoke<DispatchStatus | undefined>('dispatch_status').catch(() => undefined),
    ])
    if (load !== latestLoad.current) return
    if (charters) setOverview(charters)
    if (dispatchStatus) setDispatch(dispatchStatus)
    // Suggestions draft orders and close stale ones, so orders are read after them.
    const next = await invoke<Suggestions | undefined>('project_suggestions', { refresh: false }).catch(reason => { failed.push(reason); return undefined })
    if (load !== latestLoad.current) return
    if (next) setSuggestions(next)
    const current = await invoke<WorkOrder[] | undefined>('work_orders').catch(reason => { failed.push(reason); return null })
    if (load !== latestLoad.current) return
    if (current !== null) setOrders(current ?? [])
    setChartersCurrent(!!charters && current !== null)
    setLoadError(failed.length ? `Some project details could not be loaded: ${friendlyError(failed[0])}` : '')
  }, [])
  const reload = useCallback(async () => {
    const current = await invoke<Portfolio>('project_portfolio')
    rememberPortfolio(current)
    setPortfolio(current)
    if (current?.tracked.length) await loadDetails()
    return current
  }, [loadDetails])

  // Runs an action, says how it went, and reloads the page's data.
  const act = useCallback(async (action: () => Promise<unknown>, done = '') => {
    setBusy(true); setNote(''); setError('')
    let ok = true
    try {
      const result = await action()
      setNote(typeof result === 'string' ? result : done)
    } catch (reason) { setError(friendlyError(reason)); ok = false }
    try { await reload() } catch (reason) { setError(friendlyError(reason)) }
    setBusy(false)
    return ok
  }, [reload])
  const scan = useCallback(() => act(() => invoke('scan_projects')), [act])
  const refreshStatus = useCallback(async () => {
    setChecking(true)
    try { await loadDetails(true) } catch (reason) { setError(friendlyError(reason)) }
    setChecking(false)
  }, [loadDetails])

  useEffect(() => {
    if (!visible) return
    let live = true
    const check = async () => {
      try {
        const current = await invoke<Portfolio>('project_portfolio')
        if (!live) return
        rememberPortfolio(current)
        setPortfolio(current)
        if (!current.lastSuccess || Date.now() - current.lastSuccess >= staleAfterMs) await scan()
        else if (current.tracked.length) await loadDetails()
      } catch (reason) { if (live) setError(friendlyError(reason)) }
    }
    void check()
    const timer = setInterval(() => void check(), 60 * 60 * 1000)
    return () => { live = false; clearInterval(timer) }
  }, [visible, scan, loadDetails])

  const runsAfterApproval = (repo: string): boolean | null => {
    if (!chartersCurrent) return null
    const autonomy = overview?.entries.find(entry => key(entry.repo) === key(repo))?.charter.autonomy
    // The native charter format defaults an empty setting on a loaded plan to suggest.
    if (autonomy === 'suggest' || autonomy === '') return false
    return autonomy && dispatching.includes(autonomy) ? true : null
  }

  return { portfolio, statuses, suggestions, overview, orders, dispatch, busy, checking, note, error: error || loadError, setNote, act, scan, refreshStatus, reload, setDispatch, runsAfterApproval }
}

// Health of one project, as a word and a colour that always come together.
export type Health = { word: string; tone: 'red' | 'amber' | 'green' | 'grey' }
export function health(entry: Entry | undefined, status: ProjectStatus | undefined): Health {
  const pulls = status?.remote.pulls ?? []
  if (pulls.some(pull => pull.checks === 'failing')) return { word: 'Checks failing', tone: 'red' }
  if (pulls.some(pull => pull.mergeable === 'CONFLICTING')) return { word: 'Conflict', tone: 'red' }
  const tier = entry?.charter.tier
  if (tier === 'parked') return { word: 'Parked', tone: 'grey' }
  if (tier === 'done') return { word: 'Done', tone: 'grey' }
  switch (entry?.briefing?.state) {
    case 'at-risk': return { word: 'At risk', tone: 'amber' }
    case 'stalled': return { word: 'Stalled', tone: 'amber' }
    case 'drift': case 'drifting': return { word: 'Drifting', tone: 'amber' }
    case 'met': return { word: 'Milestone met', tone: 'green' }
    case 'moving': return { word: 'Moving', tone: 'green' }
    case 'no-milestone': return { word: 'No milestone', tone: 'grey' }
    case 'quiet': return { word: 'Quiet', tone: 'grey' }
  }
  return { word: entry?.draft ? 'No plan yet' : 'Quiet', tone: 'grey' }
}

export type BoardRow = { project: Project; entry?: Entry; status?: ProjectStatus; suggestion?: Suggestion; order?: WorkOrder }

// The tracked projects in the owner's plan order (tier, then rank), each with what the card shows.
export function boardRows(data: ProjectData): BoardRow[] {
  const { portfolio, overview, statuses, suggestions, orders } = data
  const entries = overview?.entries ?? []
  const position = (name: string) => { const at = entries.findIndex(entry => key(entry.repo) === key(name)); return at < 0 ? entries.length : at }
  return [...(portfolio?.tracked ?? [])].sort((a, b) => position(a.name) - position(b.name) || a.name.localeCompare(b.name)).map(project => ({
    project,
    entry: entries.find(entry => key(entry.repo) === key(project.name)),
    status: statuses[key(project.name)],
    suggestion: suggestions?.suggestions.find(suggestion => key(suggestion.project) === key(project.name)),
    order: orders.find(order => key(order.repo) === key(project.name) && ['approved', 'started'].includes(order.state)),
  }))
}

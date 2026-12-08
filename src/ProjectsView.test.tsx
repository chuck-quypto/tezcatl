import { readFileSync } from 'node:fs'
import { beforeEach, expect, test, vi } from 'vitest'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ProjectsView } from './ProjectsView'
import { interviewPrompt, staleAfterMs, type Change, type Charter, type DispatchStatus, type Entry, type Overview, type Portfolio, type Project, type ProjectStatus, type Suggestions, type WorkOrder } from './projectData'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

const repo = (name: string, decision: Project['decision'], extra: Partial<Project> = {}): Project => ({
  name, url: `https://github.com/${name}`, description: `About ${name}`, private: true, archived: false, fork: false,
  pushedAt: '', decision, decided: null, missing: false, ...extra,
})
const charter = (name: string, extra: Partial<Charter> = {}): Charter => ({
  repo: name, tier: 'active', rank: null, goal: '', doneWhen: [], milestone: { name: '', done_when: [], target: '' }, attention: '', autonomy: 'suggest',
  standing: [], harness: 'any', budget: { runs_per_day: 0 }, updated: '', notes: '', decisions: [], questions: [], ...extra,
})
const entry = (name: string, extra: Partial<Charter> = {}, more: Partial<Entry> = {}): Entry => ({ repo: name, charter: charter(name, extra), draft: false, questions: [], briefing: null, ...more })
const status = (name: string, extra: Partial<ProjectStatus> = {}): ProjectStatus => ({
  name, url: `https://github.com/${name}`, description: '', pushedAt: '', fetched: 1, error: null,
  remote: { pulls: [], issues: [], commits: [], documents: [] },
  sessions: { recent: 0, harnesses: [], lastActive: null, latest: [], folders: [] }, ...extra,
})
const order = (id: number, state: WorkOrder['state'], extra: Partial<WorkOrder> = {}): WorkOrder => ({
  id, repo: 'me/app', task: `Task ${id}`, scope: 'Only this.', acceptance: ['Checks pass'], harness: 'Codex', model: '', branch: 'a new branch, bg/task',
  runsPerDay: 0, promptOverride: '', state, reason: '', edited: false, prompt: `Prompt ${id}`, revision: `revision-${id}`, ...extra,
})
const noSuggestions: Suggestions = { suggestions: [], headroom: [], notices: [], preferences: 'C:/data/routing.toml' }

type World = { repos: Project[]; lastSuccess?: number | null; statuses?: ProjectStatus[]; suggestions?: Suggestions; entries?: Entry[]; charterError?: string; proposals?: Overview['proposals']; asks?: Overview['asks']; orders?: WorkOrder[]; dispatch?: DispatchStatus }

// A small stand-in for the native commands: decisions move repositories between lists, saved
// plans update their entries and decided orders change state.
function backend(world: World) {
  let { repos, entries = [], proposals = [], orders = [] } = world
  let lastSuccess = world.lastSuccess === undefined ? Date.now() : world.lastSuccess
  let dispatch = world.dispatch
  const portfolio = (): Portfolio => ({
    tracked: repos.filter(r => r.decision === 'tracked'), new: repos.filter(r => r.decision === 'new'), ignored: repos.filter(r => r.decision === 'ignored'),
    lastScan: lastSuccess ? { at: lastSuccess, error: null, found: repos.length, added: 0 } : null, lastSuccess,
  })
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    switch (command) {
      case 'project_portfolio': return portfolio()
      case 'project_status': return (world.statuses ?? []).filter(s => repos.some(r => r.decision === 'tracked' && r.name === s.name))
      case 'project_suggestions': return world.suggestions ?? noSuggestions
      case 'project_charters':
        if (world.charterError) throw new Error(world.charterError)
        return { entries, proposals, focusLimit: 3, notices: [], asks: world.asks ?? [], sync: { at: 1, repo: 'me/portfolio', error: null, pending: 0 } } satisfies Overview
      case 'work_orders': return orders
      case 'dispatch_status': return dispatch
      case 'set_dispatch_paused': dispatch = { ...dispatch!, paused: args!.paused as boolean }; return dispatch
      case 'scan_projects': lastSuccess = Date.now(); return portfolio().lastScan
      case 'decide_projects': {
        const names = args!.names as string[]
        repos = repos.map(r => names.includes(r.name) ? { ...r, decision: args!.track ? 'tracked' : 'ignored' } : r)
        return names
      }
      case 'add_project':
        if (args!.name === 'someone/missing') throw { message: 'someone/missing not found' }
        repos = [...repos, repo(args!.name as string, 'tracked')]
        return repos.at(-1)
      case 'set_charters':
        for (const [name, change] of args!.changes as [string, Change][]) entries = entries.map(e => e.repo === name ? {
          ...e, draft: false, questions: [],
          charter: { ...e.charter, ...(change.tier ? { tier: change.tier } : {}), ...(change.goal !== undefined ? { goal: change.goal } : {}), ...(change.milestone !== undefined ? { milestone: { ...e.charter.milestone, name: change.milestone } } : {}), updated: String(Math.random()) },
        } : e)
        return null
      case 'decide_charter_proposal': proposals = proposals.filter(p => p.id !== args!.id); return null
      case 'decide_work_order': case 'edit_work_order': {
        const next = { approve: 'approved', reject: 'rejected', start: 'started', finish: 'finished' }[args!.action as string] as WorkOrder['state']
        orders = orders.map(o => o.id !== args!.id ? o : command === 'edit_work_order' ? { ...o, ...(args!.edit as object), edited: true } : { ...o, state: next, reason: args!.reason as string, approval: (args!.approval as WorkOrder['approval']) ?? o.approval })
        return orders.find(o => o.id === args!.id)
      }
      case 'answer_ask': case 'move_charter': case 'open_routing_file': case 'open_web_link': return null
    }
  })
}
const calls = (command: string) => native.invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args)

beforeEach(() => native.invoke.mockReset())

test('on first use the owner chooses projects to track and the rest are set aside', async () => {
  backend({ repos: [repo('me/tezcatl', 'new'), repo('me/inkwell', 'new', { archived: true }), repo('me/m-dash', 'new')] })
  render(<ProjectsView visible />)
  await userEvent.click(await screen.findByRole('button', { name: 'Choose projects' }))
  const choices = await screen.findByRole('region', { name: 'Choose projects to track' })
  expect(within(choices).getByText('private · archived')).toBeInTheDocument()
  await userEvent.click(within(choices).getByRole('checkbox', { name: 'tezcatl' }))
  await userEvent.click(within(choices).getByRole('checkbox', { name: 'm-dash' }))
  await userEvent.click(within(choices).getByRole('button', { name: 'Track 2, set aside 1' }))
  const tracked = await screen.findByRole('region', { name: 'Tracked projects' })
  await waitFor(() => expect(within(tracked).getAllByRole('listitem')).toHaveLength(2))
  expect(calls('decide_projects')).toEqual([{ names: ['me/tezcatl', 'me/m-dash'], track: true }, { names: ['me/inkwell'], track: false }])
  expect(screen.getByText('Set aside (1)')).toBeInTheDocument()
  expect(calls('scan_projects')).toHaveLength(0)
})

test('a stale or never-scanned list is rescanned on opening, and nothing happens while hidden', async () => {
  backend({ repos: [repo('me/a', 'tracked')], lastSuccess: Date.now() - staleAfterMs - 1 })
  const { rerender } = render(<ProjectsView visible={false} />)
  await new Promise(resolve => setTimeout(resolve, 20))
  expect(native.invoke).not.toHaveBeenCalled()
  rerender(<ProjectsView visible />)
  await waitFor(() => expect(calls('scan_projects')).toHaveLength(1))
})

test('needs you gathers everything waiting on the owner, most urgent first, and settles it in place', async () => {
  const stalled = { repo: 'me/site', kind: 'stalled', question: 'me/site has stalled. Keep it maintain?', options: [{ label: 'keep', change: null }, { label: 'park', change: { tier: 'parked' } }], recommended: 'park', why: 'no changes in 55 days', proposal: null, planRevisions: { 'me/site': 'plan-1' } }
  backend({
    repos: [repo('me/app', 'tracked'), repo('me/site', 'tracked'), repo('me/tool', 'new')],
    statuses: [status('me/app', { remote: { pulls: [{ number: 82, title: 'Track projects', url: 'pr82', draft: false, author: 'me', updated: '', checks: 'failing', review: '', mergeable: 'MERGEABLE' }], issues: [], commits: [], documents: [] } })],
    entries: [entry('me/app', { autonomy: 'approve-each' }), entry('me/site', { tier: 'maintain' }, { questions: [{ field: 'goal', ask: 'What is it for?', recommended: '', why: '' }] })],
    asks: [stalled],
    proposals: [{ id: 4, repo: 'me/app', change: { milestone: 'Beta' }, reason: 'You said so', quote: 'beta next', created: 1 }],
    orders: [order(1, 'proposed', { repo: 'me/app', task: 'Review and merge #7 Beta' })],
  })
  render(<ProjectsView visible />)
  const needs = await screen.findByRole('region', { name: 'Needs you' })
  await waitFor(() => expect(within(needs).getAllByRole('listitem')).toHaveLength(6))
  const rows = within(needs).getAllByRole('listitem').map(item => item.textContent)
  expect(rows[0]).toMatch(/^Checks failingapp#82 Track projects/)
  expect(rows[1]).toMatch(/^Approve taskappReview and merge #7 Beta/)
  expect(rows[2]).toMatch(/^StalledsiteThe site has stalled|^Stalledsitesite has stalled\. Keep it maintain\?/)
  expect(rows[3]).toMatch(/^From your chatsappmilestone → Beta/)
  expect(rows[4]).toMatch(/^Plan questionssite1 question about the plan/)
  expect(rows[5]).toMatch(/^GitHub1 new repository on GitHub/)
  expect(within(needs).queryByRole('button', { name: 'Let Tezcatl run it' })).not.toBeInTheDocument()
  const task = within(within(needs).getAllByRole('listitem')[1])
  await userEvent.click(task.getByRole('button', { name: 'Review' }))
  const detail = within(screen.getByRole('tabpanel', { name: 'Work' }))
  await userEvent.click(detail.getByRole('button', { name: 'Review saved task' }))
  await userEvent.click(detail.getByRole('button', { name: 'Let Tezcatl run it' }))
  expect(calls('decide_work_order')).toEqual([{ id: 1, action: 'approve', reason: '', approval: { revision: 'revision-1', unattended: true } }])
  await userEvent.click(within(needs).getByRole('button', { name: 'Park (recommended)' }))
  expect(calls('answer_ask')).toEqual([{ reviewed: stalled, label: 'park' }])
  await userEvent.click(within(needs).getByRole('button', { name: 'Accept' }))
  expect(calls('decide_charter_proposal')).toEqual([{ id: 4, accept: true }])
  await waitFor(() => expect(within(needs).queryByText(/Review and merge/)).not.toBeInTheDocument())
})

test('Needs you sends the displayed milestone decision and shows an updated choice after a stale answer', async () => {
  const ask = (milestone: string, revision: string) => ({
    repo: 'me/app', kind: 'milestone-met', question: `Make ${milestone} the next milestone?`,
    options: [{ label: 'next', change: { milestone, milestoneDoneWhen: [], milestoneTarget: '' } }],
    recommended: 'next', why: 'All checks passed', proposal: null, planRevisions: { 'me/app': revision },
  })
  const displayed = ask('Beta', 'first')
  const updated = ask('Launch', 'second')
  const world = { repos: [repo('me/app', 'tracked')], asks: [displayed] }
  backend(world)
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'answer_ask') throw Error('The decision changed. Review the updated options.')
    return original(command, args)
  })
  render(<ProjectsView visible />)
  await screen.findByText('Make Beta the next milestone?')
  world.asks = [updated]
  await userEvent.click(screen.getByRole('button', { name: 'Next (recommended)' }))
  expect(calls('answer_ask')).toEqual([{ reviewed: displayed, label: 'next' }])
  expect(await screen.findByText('Make Launch the next milestone?')).toBeVisible()
  expect(screen.getByText(/Review the updated options/)).toBeVisible()
})

test('both task approval buttons require a current plan after a failed load or refresh', async () => {
  const user = userEvent.setup()
  const app = entry('me/app')
  const world: World = { repos: [repo('me/app', 'tracked')], entries: [app], orders: [order(1, 'proposed')], charterError: 'Plan unavailable' }
  backend(world)
  render(<ProjectsView visible />)
  const needs = within(await screen.findByRole('region', { name: 'Needs you' }))
  await user.click(await needs.findByRole('button', { name: 'Review' }))
  const detail = within(screen.getByRole('tabpanel', { name: 'Work' }))
  const refresh = () => user.click(screen.getByRole('button', { name: 'Refresh' }))
  const expectBlocked = async () => {
    expect(await screen.findByRole('alert')).toHaveTextContent('Plan unavailable')
    for (const view of [needs, detail]) {
      const button = view.getByRole('button', { name: 'Refresh plan to approve' })
      expect(button).toBeDisabled()
      await user.click(button)
    }
    expect(calls('decide_work_order')).toEqual([])
  }
  await expectBlocked()
  world.charterError = undefined
  await refresh()
  for (const view of [needs, detail]) expect(await view.findByRole('button', { name: 'Approve' })).toBeEnabled()

  world.charterError = 'Plan unavailable'
  await refresh()
  await expectBlocked()
  world.charterError = undefined
  app.charter.autonomy = 'unrecognized'
  await refresh()
  for (const view of [needs, detail]) expect(view.getByRole('button', { name: 'Refresh plan to approve' })).toBeDisabled()
  app.charter.autonomy = 'standing'
  await refresh()
  expect(needs.queryByRole('button', { name: 'Let Tezcatl run it' })).not.toBeInTheDocument()
  expect(await detail.findByRole('button', { name: 'Let Tezcatl run it' })).toBeDisabled()
  await user.click(detail.getByRole('button', { name: 'Review saved task' }))
  expect(detail.getByRole('button', { name: 'Let Tezcatl run it' })).toBeEnabled()
  await user.click(detail.getByRole('button', { name: 'Let Tezcatl run it' }))
  expect(calls('decide_work_order')).toEqual([{ id: 1, action: 'approve', reason: '', approval: { revision: 'revision-1', unattended: true } }])
})

test('a manually approved task needs a separate decision to run unattended', async () => {
  const user = userEvent.setup()
  backend({
    repos: [repo('me/app', 'tracked')],
    entries: [entry('me/app', { autonomy: 'approve-each' })],
    orders: [order(1, 'approved', { approval: { revision: 'revision-1', unattended: false } })],
  })
  render(<ProjectsView visible />)
  await user.click(await screen.findByRole('button', { name: 'Open app' }))
  await user.click(screen.getByRole('tab', { name: 'Work' }))
  const detail = within(screen.getByRole('tabpanel', { name: 'Work' }))
  expect(detail.getByRole('button', { name: 'Run it myself (copy prompt)' })).toBeEnabled()
  expect(detail.getByRole('button', { name: 'Let Tezcatl run it' })).toBeDisabled()
  await user.click(detail.getByRole('button', { name: 'Review saved task' }))
  await user.click(detail.getByRole('button', { name: 'Let Tezcatl run it' }))
  expect(calls('decide_work_order')).toEqual([{ id: 1, action: 'approve', reason: '', approval: { revision: 'revision-1', unattended: true } }])
  await waitFor(() => expect(detail.queryByRole('button', { name: 'Let Tezcatl run it' })).not.toBeInTheDocument())
})

test('unattended approval requires the saved prompt even after a prompt-only refresh', async () => {
  const user = userEvent.setup()
  const saved = order(1, 'proposed', { model: 'fixture-model', prompt: 'First saved prompt\n  Keep this indentation.' })
  const orders = [saved]
  backend({ repos: [repo('me/app', 'tracked')], entries: [entry('me/app', { autonomy: 'approve-each' })], orders })
  render(<ProjectsView visible />)
  const needs = within(await screen.findByRole('region', { name: 'Needs you' }))
  await user.click(await needs.findByRole('button', { name: 'Review' }))
  const detail = within(screen.getByRole('tabpanel', { name: 'Work' }))
  const approve = () => detail.getByRole('button', { name: 'Let Tezcatl run it' })
  const review = () => detail.getByRole('button', { name: 'Review saved task' })

  expect(approve()).toBeDisabled()
  expect(detail.queryByLabelText('Saved prompt')).not.toBeInTheDocument()
  await user.click(review())
  expect(detail.getByLabelText('Saved prompt').textContent).toBe(saved.prompt)
  for (const field of [saved.scope, saved.branch, saved.harness, saved.model]) expect(detail.getByText(field, { exact: true })).toBeVisible()
  expect(approve()).toBeEnabled()

  await user.click(detail.getByRole('button', { name: 'Edit' }))
  await user.type(detail.getByRole('textbox', { name: /Your own prompt/ }), 'Unsaved prompt')
  expect(approve()).toBeDisabled()
  await user.click(approve())
  expect(calls('decide_work_order')).toEqual([])
  await user.click(detail.getByRole('button', { name: 'Cancel' }))
  expect(approve()).toBeEnabled()

  const replacement = 'Different saved prompt.\nDo different work.'
  orders[0] = { ...saved, revision: 'revision-2', prompt: replacement, promptOverride: replacement }
  await user.click(screen.getByRole('button', { name: 'Refresh' }))
  await waitFor(() => expect(review()).toHaveAttribute('aria-expanded', 'false'))
  expect(needs.getByText('Task 1')).toBeVisible()
  expect(needs.queryByRole('button', { name: 'Let Tezcatl run it' })).not.toBeInTheDocument()
  expect(approve()).toBeDisabled()
  expect(detail.queryByLabelText('Saved prompt')).not.toBeInTheDocument()
  await user.click(approve())
  expect(calls('decide_work_order')).toEqual([])

  await user.click(review())
  expect(detail.getByLabelText('Saved prompt').textContent).toBe(replacement)
  await user.click(approve())
  expect(calls('decide_work_order')).toEqual([{ id: 1, action: 'approve', reason: '', approval: { revision: 'revision-2', unattended: true } }])
})

test('an older successful plan refresh cannot restore approval after a newer failure', async () => {
  const world: World = { repos: [repo('me/app', 'tracked')], entries: [entry('me/app')], orders: [order(1, 'proposed')] }
  backend(world)
  const { rerender } = render(<ProjectsView visible />)
  expect(await screen.findByRole('button', { name: 'Approve' })).toBeEnabled()
  let finish!: () => void
  const older = new Promise<void>(resolve => { finish = resolve })
  const invoke = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command, args) => {
    const result = await invoke(command, args)
    if (command === 'project_charters') await older
    return result
  })
  await userEvent.click(screen.getByRole('button', { name: 'Refresh' }))
  expect(screen.getByRole('button', { name: 'Refresh plan to approve' })).toBeDisabled()
  world.charterError = 'Plan unavailable'
  rerender(<ProjectsView visible={false} />)
  rerender(<ProjectsView visible />)
  expect(await screen.findByRole('alert')).toHaveTextContent('Plan unavailable')
  await act(async () => { finish() })
  expect(screen.getByRole('button', { name: 'Refresh plan to approve' })).toBeDisabled()
  expect(calls('decide_work_order')).toEqual([])
})

test('with nothing waiting, needs you shrinks to one line', async () => {
  backend({ repos: [repo('me/a', 'tracked')], entries: [entry('me/a')] })
  render(<ProjectsView visible />)
  expect(await screen.findByText('Nothing needs you right now.')).toBeInTheDocument()
})

test('the board shows one card per project by tier, with health, progress, next work and last change', async () => {
  const today = new Date().toISOString()
  backend({
    repos: [repo('me/tezcatl', 'tracked'), repo('me/m-dash', 'tracked'), repo('me/site', 'tracked'), repo('me/old', 'tracked')],
    entries: [
      entry('me/tezcatl', { tier: 'focus', milestone: { name: 'Supervised dispatch', done_when: ['a', 'b'], target: '' } }, { briefing: { repo: 'me/tezcatl', tier: 'focus', state: 'moving', signals: [], milestone: 'Supervised dispatch', target: '', items: [{ text: 'a', evidence: { what: 'PR #1', url: null } }, { text: 'b', evidence: null }], lastMoved: today, idleDays: 0, recentSessions: 6, openPulls: 0, failingPulls: 0, blockedIssues: 0, latest: [] } }),
      entry('me/m-dash', { tier: 'active' }, { briefing: { repo: 'me/m-dash', tier: 'active', state: 'stalled', signals: [{ kind: 'stalled', why: 'no changes in 20 days' }], milestone: '', target: '', items: [], lastMoved: '2026-01-02T00:00:00Z', idleDays: 20, recentSessions: 0, openPulls: 0, failingPulls: 0, blockedIssues: 0, latest: [] } }),
      entry('me/site', { tier: 'maintain' }),
      entry('me/old', { tier: 'parked' }),
    ],
    statuses: [status('me/tezcatl', { sessions: { recent: 6, harnesses: [['Claude Code', 6]], lastActive: today, latest: [], folders: [] } })],
    suggestions: { ...noSuggestions, suggestions: [{ project: 'me/tezcatl', work: { task: 'Build stage 6', reason: 'Next in the handoff.', url: null, kind: 'handoff', priority: 60 }, alternatives: [], harness: 'Claude Code', harnessReasons: [], reviewFirst: false, prompt: 'Do it', intent: ['focus project'] }] },
    orders: [order(3, 'approved', { repo: 'me/tezcatl' })],
  })
  render(<ProjectsView visible />)
  const focus = await screen.findByRole('region', { name: 'Focus' })
  const card = await within(focus).findByRole('button', { name: 'Open tezcatl' })
  expect(card).toHaveTextContent('Moving')
  expect(card).toHaveTextContent('Supervised dispatch')
  expect(within(card).getByRole('progressbar', { name: 'Supervised dispatch: 1 of 2 done' })).toBeInTheDocument()
  expect(card).toHaveTextContent('Next: Build stage 6 · Claude CodeApproved')
  expect(card).toHaveTextContent('Active today · 6 sessions this week')
  const active = screen.getByRole('region', { name: 'Active' })
  expect(within(active).getByRole('button', { name: 'Open m-dash' })).toHaveTextContent(/StalledSet a milestone to track progressLast change/)
  // Quiet tiers are one line each, collapsed until opened.
  expect(screen.getByText('Maintain (1)')).toBeInTheDocument()
  expect(screen.getByText('Parked (1)')).toBeInTheDocument()
  await userEvent.click(screen.getByRole('button', { name: 'Maintain' }))
  expect(screen.queryByRole('region', { name: 'Focus' })).not.toBeInTheDocument()
  expect(screen.getByRole('button', { name: /^site/ })).toBeVisible()
})

test('narrow project detail focuses its heading and returns to the control that opened it', async ({ onTestFinished }) => {
  vi.stubGlobal('matchMedia', (query: string) => ({ matches: query === '(max-width: 1000px)' }))
  onTestFinished(() => { vi.unstubAllGlobals() })
  backend({
    repos: [repo('me/app', 'tracked'), repo('me/site', 'tracked')],
    entries: [entry('me/app'), entry('me/site', { tier: 'maintain' })],
    orders: [order(1, 'proposed')],
  })
  const user = userEvent.setup()
  render(<ProjectsView visible />)
  const card = await screen.findByRole('button', { name: 'Open app' })
  const review = within(screen.getByRole('region', { name: 'Needs you' })).getByRole('button', { name: 'Review' })
  await user.click(screen.getByText('Maintain (1)'))
  const line = within(screen.getByRole('group', { name: 'Maintain' })).getByRole('button')
  for (const control of [card, review, line]) {
    control.focus()
    await user.keyboard('{Enter}')
    const detail = screen.getByRole('complementary')
    expect(within(detail).getByRole('heading', { level: 3 })).toHaveFocus()
    await user.tab()
    expect(within(detail).getByRole('button', { name: 'Close project' })).toHaveFocus()
    await user.keyboard('{Enter}')
    expect(control).toBeVisible()
    expect(control).toHaveFocus()
  }
  await user.click(review)
  const detail = screen.getByRole('complementary')
  await user.click(within(detail).getByRole('button', { name: 'Approve' }))
  await waitFor(() => expect(review).not.toBeInTheDocument())
  await user.click(within(detail).getByRole('button', { name: 'Close project' }))
  expect(card).toHaveFocus()
})

test('a plan save reports its error and retry in shared feedback outside both project panes', async () => {
  backend({
    repos: [repo('me/app', 'tracked')],
    entries: [entry('me/app', {}, { questions: [{ field: 'goal', ask: 'What is the goal?', recommended: '', why: '' }] })],
  })
  const user = userEvent.setup()
  render(<ProjectsView visible />)
  await user.click(screen.getByRole('button', { name: 'Focus' }))
  await user.click(await screen.findByRole('button', { name: 'Answer' }))
  await user.type(screen.getByRole('textbox', { name: 'Goal' }), 'Ship the beta')
  const save = screen.getByRole('button', { name: 'Save plan' })
  native.invoke.mockRejectedValueOnce(new Error('Could not write the plan'))
  await user.click(save)
  const feedback = await screen.findByRole('alert')
  expect(feedback).toHaveTextContent('Could not write the plan')
  expect(feedback.closest('.projects-main, .project-detail')).toBeNull()

  await user.click(save)
  expect(await screen.findByRole('status')).toHaveTextContent('Plan saved.')
  expect(feedback).toHaveAttribute('role', 'status')
  await user.click(screen.getByRole('button', { name: 'Close project' }))
  expect(feedback).toBeVisible()
  expect(screen.getByRole('heading', { name: 'Projects' })).toHaveFocus()
})

test('a card opens the project detail with its overview, work, plan and activity', async () => {
  const user = userEvent.setup()
  const copy = vi.spyOn(navigator.clipboard, 'writeText')
  backend({
    repos: [repo('me/app', 'tracked')],
    entries: [entry('me/app', { tier: 'focus', goal: 'Ship it', milestone: { name: 'Beta', done_when: [], target: '' } }, { questions: [{ field: 'milestone', ask: 'What is the next usable milestone?', recommended: 'Beta build', why: 'the next action in docs/handoff.md' }] })],
    statuses: [status('me/app', {
      error: 'rate limited',
      remote: {
        pulls: [{ number: 82, title: 'Track projects', url: 'pr', draft: true, author: 'me', updated: '2026-10-13T19:00:00Z', checks: 'failing', review: 'REVIEW_REQUIRED', mergeable: 'MERGEABLE' }],
        issues: [{ number: 5, title: 'Portfolio status', url: 'i5', labels: ['ready-for-agent'], updated: '' }, { number: 6, title: 'Someday', url: 'i6', labels: [], updated: '' }],
        commits: [], documents: [{ path: 'docs/handoff.md', excerpt: '# Handoff\n\nNext: step 2.' }],
        done: [{ kind: 'pull', number: 80, title: 'Add the board', url: 'pr80', at: '2026-10-12T00:00:00Z' }],
      },
      sessions: { recent: 3, harnesses: [['Codex', 2], ['Claude Code', 1]], lastActive: '2026-10-13T10:00:00Z', latest: [{ title: 'Portfolio plan', harness: 'Claude Code', lastActive: '2026-10-13T10:00:00Z', latestMessage: '' }], folders: ['/Users/me/app'] },
    })],
    suggestions: { ...noSuggestions, suggestions: [{ project: 'me/app', work: { task: 'Fix the failing checks on #82 Track projects', reason: 'An open pull request is red.', url: 'pr', kind: 'fix-checks', priority: 100 }, alternatives: [{ task: '#5 Portfolio status', reason: 'Ready.', url: 'i5', kind: 'issue', priority: 50 }], harness: 'Codex', harnessReasons: ['your default'], reviewFirst: false, prompt: 'Fix it', intent: ['focus project'] }] },
    orders: [order(1, 'proposed'), order(2, 'proposed'), order(3, 'approved'), order(4, 'started'), order(5, 'closed', { reason: 'Pull request #7 was merged.' })],
  })
  render(<ProjectsView visible />)
  const card = await screen.findByRole('button', { name: 'Open app' })
  await user.click(card)
  expect(card).toHaveFocus()
  const detail = screen.getByRole('complementary', { name: 'app details' })
  expect(within(detail).getByText('Ship it')).toBeInTheDocument()
  expect(within(detail).getAllByText('Checks failing').length).toBeGreaterThan(0)
  expect(within(detail).getByText('Review needed')).toBeInTheDocument()
  expect(within(detail).getByRole('button', { name: '#5 Portfolio status' })).toBeInTheDocument()
  expect(within(detail).queryByText(/Someday/)).not.toBeInTheDocument()
  expect(within(detail).getByRole('button', { name: 'Add the board' })).toBeInTheDocument()
  expect(within(detail).getByText(/GitHub didn't answer, so this is the last answer it gave/)).toBeInTheDocument()

  await user.click(within(detail).getByRole('tab', { name: 'Work' }))
  expect(within(detail).getByText('Priority: focus project.', { exact: false })).toBeInTheDocument()
  expect(within(detail).getByRole('img', { name: 'Why Codex: your default' })).toBeInTheDocument()
  await user.click(within(detail).getAllByRole('button', { name: 'Approve' })[0])
  expect(calls('decide_work_order')).toEqual([{ id: 1, action: 'approve', reason: '', approval: { revision: 'revision-1', unattended: false } }])
  const second = (await within(detail).findByText('Task 2')).closest('li')!
  await user.click(within(second).getByRole('button', { name: 'Reject' }))
  const reject = within(second).getByRole('form', { name: /^Reject / })
  expect(within(reject).getByRole('button', { name: 'Reject' })).toBeDisabled()
  await user.type(within(reject).getByRole('textbox', { name: 'Why not' }), 'Not now')
  await user.click(within(reject).getByRole('button', { name: 'Reject' }))
  expect(calls('decide_work_order').at(-1)).toEqual({ id: 2, action: 'reject', reason: 'Not now' })
  const third = within(detail).getByText('Task 3').closest('li')!
  await user.click(within(third).getByRole('button', { name: 'Run it myself (copy prompt)' }))
  expect(copy).toHaveBeenCalledWith('Prompt 3')
  expect(await screen.findByText('Prompt copied: paste it into Codex.')).toBeInTheDocument()
  await user.click(within(detail).getByText('Earlier tasks'))
  expect(within(detail).getByText('Pull request #7 was merged.')).toBeInTheDocument()

  await user.click(within(detail).getByRole('tab', { name: 'Plan' }))
  const form = within(detail).getByRole('form', { name: 'Plan for me/app' })
  expect(within(form).getByRole('button', { name: 'Save plan' })).toBeDisabled()
  await user.click(within(form).getByRole('button', { name: 'Use' }))
  await user.clear(within(form).getByRole('textbox', { name: 'Goal' }))
  await user.type(within(form).getByRole('textbox', { name: 'Goal' }), 'Ship the beta')
  await user.click(within(form).getByRole('button', { name: 'Save plan' }))
  expect(calls('set_charters')).toEqual([{ changes: [['me/app', { goal: 'Ship the beta', milestone: 'Beta build' }]] }])

  await user.click(within(detail).getByRole('tab', { name: 'Activity' }))
  expect(within(detail).getByText('Portfolio plan')).toBeInTheDocument()
  expect(within(detail).getByText('3 sessions this week (Codex 2, Claude Code 1)')).toBeInTheDocument()
  expect(within(detail).getByText('handoff.md')).toBeInTheDocument()
  await user.click(within(detail).getByRole('button', { name: 'Close project' }))
  expect(screen.queryByRole('complementary')).not.toBeInTheDocument()
  expect(card).toHaveFocus()
})

test.each(['pending', 'settled'] as const)('closing a task review moves focus safely when its approval is %s', async timing => {
  const user = userEvent.setup()
  backend({ repos: [repo('me/app', 'tracked')], entries: [entry('me/app')], orders: [order(1, 'proposed')] })
  let approve!: () => void
  const pending = new Promise<void>(resolve => { approve = resolve })
  const invoke = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command, args) => {
    if (command === 'decide_work_order') await pending
    return invoke(command, args)
  })
  render(<ProjectsView visible />)
  const card = await screen.findByRole('button', { name: 'Open app' })
  const review = await screen.findByRole('button', { name: 'Review' })
  await user.click(review)
  const detail = screen.getByRole('complementary', { name: 'app details' })
  expect(review).toHaveFocus()
  await user.click(within(detail).getByRole('button', { name: 'Approve' }))
  expect(within(detail).getByRole('button', { name: 'Approve' })).toBeDisabled()
  const settle = async () => {
    approve()
    await waitFor(() => expect(review).not.toBeInTheDocument())
  }
  if (timing === 'settled') await settle()
  await user.click(within(detail).getByRole('button', { name: 'Close project' }))
  expect(card).toHaveFocus()
  if (timing === 'pending') await settle()
  expect(card).toHaveFocus()
})

test('long approval errors are scrollable with Close and retry visible', async () => {
  const user = userEvent.setup()
  const message = `Approval failed. ${'A long native error. '.repeat(100)}`.trim()
  backend({ repos: [repo('me/app', 'tracked')], entries: [entry('me/app')], orders: [order(1, 'proposed')] })
  const invoke = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command, args) => {
    if (command === 'decide_work_order') throw { message }
    return invoke(command, args)
  })
  render(<ProjectsView visible />)
  await user.click(await screen.findByRole('button', { name: 'Review' }))
  const detail = within(screen.getByRole('complementary', { name: 'app details' }))
  const retry = detail.getByRole('button', { name: 'Approve' })
  await user.click(retry)
  const feedback = await screen.findByRole('alert')
  expect(feedback).toHaveTextContent(message)
  expect(feedback).toHaveAttribute('tabindex', '0')
  expect(feedback).not.toContainElement(detail.getByRole('button', { name: 'Close project' }))
  expect(feedback).not.toContainElement(retry)
  await waitFor(() => expect(retry).toBeEnabled())

  const sheet = new CSSStyleSheet()
  sheet.replaceSync(readFileSync('src/style.css', 'utf8'))
  const rule = Array.from(sheet.cssRules).filter(rule => rule instanceof CSSStyleRule)
    .find(rule => rule.style.getPropertyValue('max-height') && feedback.matches(rule.selectorText))
  expect(rule?.style.getPropertyValue('overflow-y')).toBe('auto')
  expect(rule?.style.getPropertyValue('overflow-wrap')).toBe('anywhere')
  expect(rule?.style.getPropertyValue('max-height')).toMatch(/25dvh/)
})

test('manage keeps tracking, plans sync, drafts and routing out of the main view', async () => {
  const user = userEvent.setup()
  const copy = vi.spyOn(navigator.clipboard, 'writeText')
  backend({
    repos: [repo('me/a', 'tracked'), repo('me/b', 'tracked')],
    entries: [entry('me/a'), { ...entry('me/b', { goal: 'A busy tool' }), draft: true, questions: [{ field: 'tier', ask: 'How important?', recommended: 'active', why: '4 harness sessions on it this week' }] }],
  })
  render(<ProjectsView visible />)
  const needs = await screen.findByRole('region', { name: 'Needs you' })
  await user.click(await within(needs).findByRole('button', { name: 'Review' }))
  const manage = screen.getByRole('region', { name: 'Manage projects' })
  const triage = within(manage).getByRole('region', { name: 'Confirm drafts' })
  expect(within(triage).getByText('Suggested active: 4 harness sessions on it this week.')).toBeInTheDocument()
  await user.selectOptions(within(triage).getByRole('combobox', { name: 'Tier for me/b' }), 'focus')
  await user.click(within(triage).getByRole('button', { name: 'Confirm' }))
  expect(calls('set_charters')).toEqual([{ changes: [['me/b', { tier: 'focus', goal: 'A busy tool' }]] }])
  await waitFor(() => expect(within(manage).queryByRole('region', { name: 'Confirm drafts' })).not.toBeInTheDocument())

  await user.click(within(manage).getByRole('button', { name: 'Copy interview prompt' }))
  expect(copy).toHaveBeenCalledWith(interviewPrompt)
  await user.click(within(manage).getByRole('button', { name: 'Sync plans' }))
  expect(calls('project_charters')).toContainEqual({ sync: true })
  await user.click(within(manage).getByRole('button', { name: 'Open routing file' }))
  expect(calls('open_routing_file')).toHaveLength(1)

  const tracked = within(manage).getByRole('region', { name: 'Tracked projects' })
  await user.click(within(tracked).getAllByRole('button', { name: 'Stop tracking' })[0])
  expect(calls('decide_projects')).toEqual([{ names: ['me/a'], track: false }])
  await user.type(within(tracked).getByRole('textbox', { name: 'Track another repository' }), 'someone/missing')
  await user.click(within(tracked).getByRole('button', { name: 'Add' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('someone/missing not found')
  await user.click(within(manage).getByRole('button', { name: 'Back to projects' }))
  expect(screen.getByRole('region', { name: 'Needs you' })).toBeInTheDocument()
})

test('the dispatch strip says whether Tezcatl runs tasks and pauses it', async () => {
  backend({ repos: [repo('me/a', 'tracked')], dispatch: { paused: false, runs: [{ id: 1, order: 2, repo: 'me/a', harness: 'Codex', outcome: 'published', detail: '', url: 'pr7' }], waiting: [{ order: 3, repo: 'me/a', task: 'Task 3', why: 'outside its hours' }] } })
  render(<ProjectsView visible />)
  const strip = await screen.findByRole('group', { name: 'Running approved tasks' })
  expect(strip).toHaveTextContent('Running approved tasks: on · 1 recent run · 1 approved task waits')
  await userEvent.click(within(strip).getByRole('button', { name: 'Pause' }))
  expect(calls('set_dispatch_paused')).toEqual([{ paused: true }])
  await waitFor(() => expect(screen.getByRole('group', { name: 'Running approved tasks' })).toHaveTextContent('Running approved tasks: paused'))
})

test('dispatched PRs link from Work to the matching decision and leave merging to the owner', async () => {
  const user = userEvent.setup()
  const ready = { repo: 'me/app', parentRunId: 20, prNumber: 7, url: 'https://github.com/me/app/pull/7',
    task: 'Add export', changes: 'Tested CSV export.', headSha: 'abc', detail: 'Checks passed.', needsDecision: true,
    state: 'ready_for_review' as const, badge: 'Ready for review', attempt: 0, maxAttempts: 2, fixOrderId: null }
  const ask = { repo: 'me/app', kind: 'dispatch-review-7', question: 'Review dispatched PR #7', recommended: 'Open PR to merge',
    options: ['Open PR to merge', 'Snooze', 'Close order'].map(label => ({ label, change: null })), why: 'Tested CSV export. Checks passed.',
    proposal: null, planRevisions: {}, dispatchedPr: ready }
  backend({ repos: [repo('me/app', 'tracked')], entries: [entry('me/app')], asks: [ask], dispatch: {
    paused: false, enabled: ['me/app'], runs: [], waiting: [], pulls: [ready,
      { ...ready, parentRunId: 21, prNumber: 8, state: 'fix_queued', badge: 'Fix queued (attempt 1/2)', attempt: 1, needsDecision: false },
      { ...ready, parentRunId: 22, prNumber: 9, state: 'checks_pending', badge: 'Checks running', needsDecision: false },
      { ...ready, parentRunId: 23, prNumber: 10, state: 'limit_reached', badge: 'Needs decision (fix limit reached)' }],
    rollup: { readyForReview: 1, inFlightFixes: 1, waitingOnChecks: 1, merged: 0, needsDecision: 1, awaitingPr: 0 },
  } })
  render(<ProjectsView visible />)
  const needs = within(await screen.findByRole('region', { name: 'Needs you' }))
  const decision = await needs.findByText('Review dispatched PR #7')
  const row = decision.closest('li')!
  await user.click(within(row).getByTitle('me/app'))
  await user.click(screen.getByRole('tab', { name: 'Work' }))
  const work = within(screen.getByRole('tabpanel', { name: 'Work' }))
  for (const badge of ['Ready for review', 'Fix queued (attempt 1/2)', 'Checks running', 'Needs decision (fix limit reached)']) {
    expect(work.getByText(badge)).toBeVisible()
  }
  await user.click(work.getByRole('button', { name: 'View decision for PR #7' }))
  expect(row).toHaveFocus()
  await user.click(within(row).getByRole('button', { name: /Open PR to merge/ }))
  expect(calls('open_web_link')).toEqual([{ url: ready.url }])
  expect(calls('answer_ask')).toEqual([{ reviewed: ask, label: 'Open PR to merge' }])
})

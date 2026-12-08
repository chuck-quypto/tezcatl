import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { TodayView } from './TodayView'
import type { CatalogSession } from './sessionCatalog'
import type { ProjectActivity, TodayDigest, TodaySession } from './today'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

// Rust (src-tauri/src/digest.rs) groups the day; these tests give the view its answer.
const at = (day: number, hour: number, minute = 0) => new Date(2026, 9, day, hour, minute)
const session = (id: string, project: string, started: Date, lastActive: Date, extra: Partial<TodaySession> = {}): TodaySession => ({
  id, source: 'source', path: `${id}.jsonl`, session: id, parentSession: null, harness: 'Codex', kind: 'main',
  title: `Chat ${id}`, titleOrigin: 'Codex title', project, started: started.toISOString(), lastActive: lastActive.toISOString(),
  description: '', latestMessage: `Left at step ${id}`, openingEvidence: null, latestEvidence: null, passages: 1, active: false, newSinceLastLook: false, ...extra,
})
const project = (name: string, sessions: TodaySession[], workers = 0): ProjectActivity =>
  ({ key: name, name, path: `C:\\work\\${name}`, lastActive: Math.max(...sessions.map(row => Date.parse(row.lastActive))), sessions, workers, approvals: 0 })
const active = session('active', 'C:\\work\\tezcatl', at(8, 8), at(8, 8, 55), { active: true, newSinceLastLook: true })
const claude = session('claude', 'C:\\work\\tezcatl', at(8, 6), at(8, 7), { harness: 'Claude Code', newSinceLastLook: true })
const pi = session('pi', 'C:\\work\\inkwell', at(8, 5), at(8, 5, 30), { harness: 'Pi' })
const yesterday = session('yesterday', 'C:\\work\\jev', at(7, 14), at(7, 15))
const antigravity = session('antigravity', 'C:\\work\\tezcatl', at(2, 7), at(2, 8), { harness: 'Antigravity' })
const days: Record<string, TodayDigest> = {
  today: { heading: 'Today, Thursday, October 8, 2026', start: at(8, 0).getTime(), end: at(9, 0).getTime(), groups: [project('tezcatl', [active, claude], 1), project('inkwell', [pi])] },
  yesterday: { heading: 'Yesterday, Wednesday, October 7, 2026', start: at(7, 0).getTime(), end: at(8, 0).getTime(), groups: [project('jev', [yesterday])] },
  last24: { heading: 'Last 24 hours to Oct 8, 9:00 AM', start: at(7, 9).getTime(), end: at(8, 9).getTime(), groups: [project('tezcatl', [active])] },
  last7days: { heading: 'Last 7 days · Oct 2, 2026 – Oct 8, 2026', start: at(2, 0).getTime(), end: at(9, 0).getTime(), groups: [project('tezcatl', [active, claude, antigravity]), project('inkwell', [pi]), project('jev', [yesterday])] },
  '2026-10-01': { heading: 'Thursday, October 1, 2026', start: at(1, 0).getTime(), end: at(2, 0).getTime(), groups: [] },
}
const catalogRows: CatalogSession[] = [active, claude, pi, yesterday]
const props = { catalog: { sessions: catalogRows, warnings: [] }, loading: false, error: '', hasSources: true, onRead: vi.fn(), onDraft: vi.fn(), onSources: vi.fn() }
// Answers Today's own commands; `extra` answers the rest.
const answer = (extra: (command: string, args?: Record<string, unknown>) => unknown = () => []) =>
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'today_view') {
      const digest = days[args!.period as string]
      const groups = digest.groups
        .filter(group => !args?.repoFilter || group.key === args.repoFilter)
        .map(group => args?.harnessFilter ? { ...group, sessions: group.sessions.filter(row => row.harness === args.harnessFilter) } : group)
        .filter(group => group.sessions.length)
      return {
        ...digest, groups,
        repositories: digest.groups.map(({ key, name, path }) => ({ key, name, path })),
        harnesses: [...new Set(digest.groups.flatMap(group => group.sessions.map(row => row.harness)))],
      }
    }
    if (command === 'today_markdown') return `# Agent work · ${days[args!.period as string].heading}\n`
    return extra(command, args)
  })

beforeEach(() => {
  localStorage.clear()
  native.invoke.mockReset()
  answer()
  vi.useFakeTimers({ toFake: ['Date'] })
  vi.setSystemTime(at(8, 9))
})
afterEach(() => vi.useRealTimers())

test('today groups each project’s sessions with where they left off and what is still active', async () => {
  const onRead = vi.fn(), onDraft = vi.fn()
  render(<TodayView {...props} onRead={onRead} onDraft={onDraft} />)
  expect(await screen.findByRole('heading', { level: 2, name: 'Today, Thursday, October 8, 2026' })).toBeVisible()
  expect(native.invoke).toHaveBeenCalledWith('today_view', { period: 'today', lastLook: null })
  expect(screen.getByRole('status')).toHaveTextContent('3 sessions in 2 projects · 1 active now')
  const projects = within(screen.getByRole('region', { name: 'Today' })).getAllByRole('region').map(region => region.getAttribute('aria-label'))
  expect(projects).toEqual(['tezcatl', 'inkwell'])
  const tezcatl = screen.getByRole('region', { name: 'tezcatl' })
  expect(within(tezcatl).getAllByRole('heading', { level: 4 }).map(heading => heading.textContent)).toEqual(['Chat active', 'Chat claude'])
  expect(within(tezcatl).getByText('Active now')).toBeVisible()
  expect(within(tezcatl).getByText('Left at step active')).toBeVisible()
  expect(within(tezcatl).getByText('Also 1 background run')).toBeVisible()
  // Codex and Claude Code main chats can draft a handoff; Pi chats cannot.
  expect(within(tezcatl).getAllByRole('button', { name: /^More actions/ }).map(button => button.getAttribute('aria-label'))).toEqual(['More actions: Chat active', 'More actions: Chat claude'])
  expect(within(screen.getByRole('region', { name: 'inkwell' })).queryByRole('button', { name: /^More actions/ })).toBeNull()
  expect(screen.getByRole('img', { name: /Claude Code and Pi archives can contain alternate branches/ })).toBeInTheDocument()
  const user = userEvent.setup()
  await user.click(within(tezcatl).getByRole('button', { name: 'Read conversation: Chat claude' }))
  expect(onRead).toHaveBeenCalledWith(expect.objectContaining({ id: 'claude' }))
  await user.click(within(tezcatl).getByRole('button', { name: 'More actions: Chat active' }))
  await user.click(within(tezcatl).getByRole('button', { name: 'Draft handoff: Chat active' }))
  expect(within(tezcatl).queryByRole('group', { name: 'More actions: Chat active' })).not.toBeInTheDocument()
  expect(onDraft).toHaveBeenCalledWith(expect.objectContaining({ id: 'active' }))
})

test('new marks activity Today has not shown before, and other periods can be chosen', async () => {
  localStorage.setItem('tezcatl.todayLastLook', String(at(8, 6, 30).getTime()))
  const user = userEvent.setup()
  render(<TodayView {...props} />)
  expect(await screen.findAllByText('New since you last looked')).toHaveLength(2)
  expect(native.invoke).toHaveBeenCalledWith('today_view', { period: 'today', lastLook: at(8, 6, 30).getTime() })
  // The mark becomes the newest activity in the catalog, not the clock time of the visit.
  expect(Number(localStorage.getItem('tezcatl.todayLastLook'))).toBe(at(8, 8, 55).getTime())
  await user.selectOptions(screen.getByRole('combobox', { name: 'Period' }), 'Yesterday')
  expect(await screen.findByRole('region', { name: 'jev' })).toHaveTextContent('Chat yesterday')
  await user.selectOptions(screen.getByRole('combobox', { name: 'Period' }), 'A chosen day')
  await user.clear(screen.getByLabelText('Day'))
  await user.type(screen.getByLabelText('Day'), '2026-10-01')
  expect(await screen.findByText('No session activity in this period.')).toBeVisible()
})

test('the weekly timeline combines repository and harness filters and keeps session previews available', async () => {
  const user = userEvent.setup()
  const onRead = vi.fn(), onTeleport = vi.fn(), onContinue = vi.fn()
  render(<TodayView {...props} onRead={onRead} onTeleport={onTeleport} onContinue={onContinue} />)
  await user.selectOptions(screen.getByRole('combobox', { name: 'Period' }), 'Last 7 days')
  expect(await screen.findByRole('heading', { name: days.last7days.heading })).toBeVisible()
  expect(screen.getByRole('heading', { name: 'Chat yesterday' })).toBeVisible()
  expect(native.invoke).toHaveBeenCalledWith('today_view', { period: 'last7days', lastLook: null })

  const repository = screen.getByRole('combobox', { name: 'Repository' })
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  await user.selectOptions(repository, 'tezcatl')
  expect(await screen.findByRole('heading', { name: 'Chat active' })).toBeVisible()
  expect(screen.queryByRole('region', { name: 'jev' })).not.toBeInTheDocument()
  await user.selectOptions(harness, 'Antigravity')
  const group = await screen.findByRole('region', { name: 'tezcatl' })
  expect(within(group).getAllByRole('heading', { level: 4 }).map(row => row.textContent)).toEqual(['Chat antigravity'])
  expect(screen.getByRole('status')).toHaveTextContent('1 session in 1 project')
  expect(native.invoke).toHaveBeenCalledWith('today_view', { period: 'last7days', lastLook: null, repoFilter: 'tezcatl', harnessFilter: 'Antigravity' })
  expect(within(group).queryByRole('button', { name: /Continue in a new session/ })).not.toBeInTheDocument()
  await user.click(within(group).getByRole('button', { name: 'Read conversation: Chat antigravity' }))
  await user.click(within(group).getByRole('button', { name: 'Move / Teleport…' }))
  expect(onRead).toHaveBeenCalledWith(antigravity)
  expect(onTeleport).toHaveBeenCalledWith(antigravity)
  expect(onContinue).not.toHaveBeenCalled()

  await user.selectOptions(repository, 'inkwell')
  expect(await screen.findByText('No session activity matches these filters.')).toBeVisible()
  await user.selectOptions(harness, 'All harnesses')
  expect(await screen.findByRole('region', { name: 'inkwell' })).toHaveTextContent('Chat pi')
})

test('while the catalog is loading, nothing is marked seen and the day is asked for again when it arrives', async () => {
  localStorage.setItem('tezcatl.todayLastLook', String(at(8, 6, 30).getTime()))
  const { rerender } = render(<TodayView {...props} catalog={{ sessions: [], warnings: [] }} loading />)
  expect(screen.getByRole('status')).toHaveTextContent('Reading indexed sessions…')
  const asked = native.invoke.mock.calls.filter(([command]) => command === 'today_view').length
  rerender(<TodayView {...props} loading />)
  expect(await screen.findByRole('status')).toHaveTextContent('3 sessions in 2 projects')
  expect(native.invoke.mock.calls.filter(([command]) => command === 'today_view').length).toBeGreaterThan(asked)
  expect(Number(localStorage.getItem('tezcatl.todayLastLook'))).toBe(at(8, 6, 30).getTime())
})

test('Copy work digest writes the work log Rust prints, or explains a failure', async () => {
  const user = userEvent.setup()
  render(<TodayView {...props} />)
  await screen.findByRole('region', { name: 'tezcatl' })
  const copy = screen.getByRole('button', { name: 'Copy work digest' })
  await user.click(copy)
  expect(native.invoke).toHaveBeenCalledWith('today_markdown', { period: 'today' })
  expect(await navigator.clipboard.readText()).toBe('# Agent work · Today, Thursday, October 8, 2026\n')
  expect(screen.getByRole('status')).toHaveTextContent('Copied')
  vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValueOnce(new Error('denied'))
  await user.click(copy)
  expect(screen.getByRole('status')).toHaveTextContent('Clipboard access was unavailable')
  answer(command => { throw Error(command) })
  native.invoke.mockImplementationOnce(async () => { throw { message: 'index unavailable' } })
  await user.click(copy)
  expect(screen.getByRole('status')).toHaveTextContent('The work log could not be built')
})

test('Copy work digest copies the redacted Markdown for the selected week and filters', async () => {
  const markdown = `# Agent work · ${days.last7days.heading}\n\n## tezcatl\n\n- **Chat antigravity**\n  > Shipped for \\[REDACTED:email\\]\n`
  const defaultAnswer = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'today_markdown' && args?.period === 'last7days' && args.repoFilter === 'tezcatl' && args.harnessFilter === 'Antigravity') return markdown
    return defaultAnswer(command, args)
  })
  const user = userEvent.setup()
  render(<TodayView {...props} />)
  await user.selectOptions(screen.getByRole('combobox', { name: 'Period' }), 'Last 7 days')
  await screen.findByRole('heading', { name: days.last7days.heading })
  await user.selectOptions(screen.getByRole('combobox', { name: 'Repository' }), 'tezcatl')
  await user.selectOptions(screen.getByRole('combobox', { name: 'Harness' }), 'Antigravity')
  await screen.findByRole('region', { name: 'tezcatl' })
  expect(native.invoke.mock.calls.some(([command]) => command === 'today_markdown')).toBe(false)
  await user.click(screen.getByRole('button', { name: 'Copy work digest' }))
  expect(native.invoke).toHaveBeenCalledWith('today_markdown', { period: 'last7days', repoFilter: 'tezcatl', harnessFilter: 'Antigravity' })
  expect(await navigator.clipboard.readText()).toBe(markdown)
  expect(screen.getByRole('status')).toHaveTextContent('Copied the work digest.')
})

test('a day that cannot be read says why, and another period does not keep the message', async () => {
  answer()
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'today_view' && args?.period === 'today') throw { kind: 'sessions', message: 'Session catalog is unavailable.' }
    return original(command, args)
  })
  render(<TodayView {...props} />)
  expect(await screen.findByRole('alert')).toHaveTextContent('Session catalog is unavailable.')
  await userEvent.setup().selectOptions(screen.getByRole('combobox', { name: 'Period' }), 'Yesterday')
  expect(await screen.findByRole('region', { name: 'jev' })).toBeVisible()
  expect(screen.queryByRole('alert')).toBeNull()
})

test('without session sources, today explains how to start', async () => {
  const onSources = vi.fn()
  native.invoke.mockResolvedValue({ ...days.today, groups: [] })
  render(<TodayView {...props} hasSources={false} catalog={{ sessions: [], warnings: [] }} onSources={onSources} />)
  await userEvent.setup().click(screen.getByRole('button', { name: 'Manage sources' }))
  expect(onSources).toHaveBeenCalled()
  expect(screen.queryByRole('button', { name: 'Copy work digest' })).toBeNull()
})

test('today shows tokens and tool calls for Codex and Claude Code chats in the chosen period', async () => {
  answer(command => command === 'activity_totals' ? [{ id: 'active', tokens: 12_345, toolCalls: 4 }, { id: 'claude', tokens: 1_250_000, toolCalls: 1 }] : [])
  render(<TodayView {...props} />)
  const tezcatl = await screen.findByRole('region', { name: 'tezcatl' })
  expect(await within(tezcatl).findByText('12.3k tokens · 4 tool calls')).toBeVisible()
  expect(within(tezcatl).getByText('1.3M tokens · 1 tool call')).toBeVisible()
  expect(screen.getByRole('status')).toHaveTextContent('1.3M tokens · 5 tool calls')
  expect(native.invoke).toHaveBeenCalledWith('activity_totals', { ids: ['active', 'claude'], from: days.today.start, to: days.today.end })
})

test('counts say when they are partial and that background runs are not counted', async () => {
  answer(command => command === 'activity_totals' ? [{ id: 'active', tokens: 12_345, toolCalls: 4 }] : [])
  render(<TodayView {...props} />)
  expect(await screen.findByText('12.3k tokens · 4 tool calls')).toBeVisible()
  expect(screen.getByRole('status')).toHaveTextContent('12.3k tokens · 4 tool calls (partial)')
  expect(screen.getByRole('img', { name: /background runs are not counted/ })).toBeInTheDocument()
})

test('a new period does not keep showing the previous period’s counts', async () => {
  answer((command, args) => {
    if (command === 'activity_totals' && args?.from === days.today.start) return [{ id: 'active', tokens: 12_345, toolCalls: 4 }, { id: 'claude', tokens: 10, toolCalls: 1 }]
    throw Error(command)
  })
  const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime })
  render(<TodayView {...props} />)
  expect(await screen.findByText('12.3k tokens · 4 tool calls')).toBeVisible()
  await user.selectOptions(screen.getByLabelText('Period'), 'last24')
  await act(async () => { await Promise.resolve() })
  expect(screen.queryByText('12.3k tokens · 4 tool calls')).toBeNull()
})

test('a saved summary shows on its chat, marked when the chat has moved on, and Summarize starts one', async () => {
  const onSummarize = vi.fn()
  answer(command => command === 'session_summaries' ? [
    { catalogId: 'active', resultId: 'r1', title: 'Parser', summary: 'Grammar remains.', state: 'pending', runner: 'Claude Code', model: 'opus', created: at(8, 8, 30).toISOString(), through: at(8, 8, 30).toISOString(),
      sections: [{ key: 'did', text: 'Built the tokenizer.' }, { key: 'state', text: 'The grammar is not written.' }, { key: 'next', text: 'Write the grammar.' }] },
  ] : [])
  render(<TodayView {...props} onSummarize={onSummarize} />)
  const state = await screen.findByText('The grammar is not written.')
  const item = state.closest('li')!
  expect(within(item).getByText(/Summary from/)).toHaveAttribute('title', expect.stringMatching(/^Claude Code · opus · /))
  expect(within(item).getByText(/continued since/)).toBeInTheDocument()
  expect(within(item).queryByText('Left at step active')).not.toBeInTheDocument()
  expect(screen.getByText('Left at step claude')).toBeInTheDocument()
  const user = userEvent.setup()
  await user.click(within(item).getByRole('button', { name: 'More actions: Chat active' }))
  expect(within(item).getByRole('button', { name: 'Update summary: Chat active' })).toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'More actions: Chat claude' }))
  expect(within(item).queryByRole('button', { name: 'Update summary: Chat active' })).not.toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Summarize: Chat claude' }))
  expect(onSummarize).toHaveBeenCalledWith(expect.objectContaining({ id: 'claude' }))
  expect(screen.queryByRole('button', { name: /Summarize: Chat pi/ })).not.toBeInTheDocument()
  expect(native.invoke).toHaveBeenCalledWith('session_summaries', { ids: expect.arrayContaining(['active', 'claude']) })
})

test('each chat can continue in a new session with one click', async () => {
  const onContinue = vi.fn()
  render(<TodayView {...props} onContinue={onContinue} />)
  const user = userEvent.setup()
  await user.click(await screen.findByRole('button', { name: 'Continue in a new session: Chat claude' }))
  expect(onContinue).toHaveBeenCalledWith(expect.objectContaining({ id: 'claude' }))
  expect(screen.queryByRole('button', { name: 'Continue in a new session: Chat pi' })).toBeNull()
})

test('this morning’s report sits at the top of Today as a short card with the full report a click away', async () => {
  const markdown = '# Portfolio report\n\n## Decisions needed\n\n- **me/app** met its milestone.\n\n## What moved\n\n### me/app\n\n- Opened #12 Board\n\n## Dispatched PRs\n\n1 ready for review · 2 in-flight fixes · 3 waiting on checks · 4 merged\n\n## Blocked\n\nNothing is blocked.\n\n## Next\n\n1. **me/app**: Write the docs (Codex)\n'
  answer(command => command === 'project_portfolio' ? { tracked: [{ name: 'me/app' }] } : command === 'portfolio_report' ? { id: 1, created: at(8, 7).getTime(), since: 0, markdown } : [])
  const onProjects = vi.fn()
  const user = userEvent.setup()
  render(<TodayView {...props} onProjects={onProjects} />)
  const card = await screen.findByRole('region', { name: 'This morning' })
  expect(await within(card).findByText(/app met its milestone/)).toBeInTheDocument()
  expect(card).toHaveTextContent('Blocked: nothing.')
  expect(card).toHaveTextContent('Next: app: Write the docs (Codex)')
  expect(card).toHaveTextContent('Moved: app')
  expect(card).toHaveTextContent('Dispatched PRs')
  expect(card).toHaveTextContent('1 ready for review · 2 in-flight fixes · 3 waiting on checks · 4 merged')
  await user.click(within(card).getByRole('button', { name: 'Open Projects' }))
  expect(onProjects).toHaveBeenCalled()
  await user.click(within(card).getByRole('button', { name: 'Open full report' }))
  expect(within(card).getByRole('heading', { name: 'Portfolio report' })).toBeInTheDocument()
  expect(native.invoke).toHaveBeenCalledWith('portfolio_report', { new: false })
})

test('with no tracked projects Today shows no morning card', async () => {
  answer(command => command === 'project_portfolio' ? { tracked: [] } : [])
  render(<TodayView {...props} />)
  await screen.findByRole('heading', { level: 2 })
  await waitFor(() => expect(native.invoke).toHaveBeenCalledWith('project_portfolio'))
  expect(screen.queryByRole('region', { name: 'This morning' })).not.toBeInTheDocument()
})

test('each chat has one primary action with the rest under ⋯, and a tracked project shows its health', async () => {
  answer(command => command === 'project_portfolio' ? { tracked: [{ name: 'me/inkwell' }], new: [], ignored: [] }
    : command === 'project_status' ? [{ name: 'me/inkwell', remote: { pulls: [{ number: 3, checks: 'failing', mergeable: 'MERGEABLE' }] }, sessions: { folders: ['c:/work/inkwell'] } }]
    : command === 'project_charters' ? { entries: [] } : [])
  const onContinue = vi.fn(), onRead = vi.fn()
  const user = userEvent.setup()
  render(<TodayView {...props} onRead={onRead} onContinue={onContinue} />)
  const inkwell = await screen.findByRole('region', { name: 'inkwell' })
  expect(await within(inkwell).findByRole('button', { name: /Checks failing/ })).toBeInTheDocument()
  expect(within(screen.getByRole('region', { name: 'tezcatl' })).queryByText(/Checks failing/)).not.toBeInTheDocument()
  const item = screen.getByText('Chat claude').closest('li')!
  const actions = within(item).getAllByRole('button').filter(button => button.closest('.today-actions') && !button.closest('.more-menu'))
  expect(actions.map(button => button.textContent)).toEqual(['Continue'])
  await user.click(within(item).getByRole('button', { name: 'More actions: Chat claude' }))
  await user.click(within(item).getByRole('button', { name: 'Read conversation: Chat claude' }))
  expect(onRead).toHaveBeenCalledWith(expect.objectContaining({ id: 'claude' }))
})

test('a first run offers the harness session folders found on this computer in one click', async () => {
  const onEnableFound = vi.fn()
  const found = [{ harness: 'claude', root: '/home/me/.claude/projects' }, { harness: 'codex', root: '/home/me/.codex/sessions' }]
  render(<TodayView {...props} catalog={{ sessions: [], warnings: [] }} hasSources={false} found={found} onEnableFound={onEnableFound} />)
  expect(screen.getByText(/found Claude Code and Codex sessions on this computer/)).toBeInTheDocument()
  expect(screen.getByText('/home/me/.codex/sessions')).toBeInTheDocument()
  await userEvent.click(screen.getByRole('button', { name: 'Use these folders' }))
  expect(onEnableFound).toHaveBeenCalledWith(['claude', 'codex'])
  await userEvent.click(screen.getByRole('button', { name: 'Choose folders…' }))
  expect(props.onSources).toHaveBeenCalled()
})

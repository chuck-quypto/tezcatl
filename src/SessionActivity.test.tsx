import { expect, test, vi } from 'vitest'
import { act, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { SessionBrowser } from './SessionBrowser'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))
const row = { id: 'chat', source: 's', path: 'chat.jsonl', session: 'main', parentSession: null, harness: 'Codex', kind: 'main', title: 'Fixture chat', titleOrigin: 'Codex', project: 'fixture', started: '2026-10-07T10:00:00Z', lastActive: '2026-10-07T10:01:00Z', description: 'Inspect usage', latestMessage: '', openingEvidence: 'e1', latestEvidence: null, passages: 2, fingerprint: 'first' } as CatalogSession
const tokens = { input: 300, cached: 190, output: 50, reasoning: 15, total: 350 }
const activity = { id: 'chat', fingerprint: 'first', throughBytes: 1000, throughLine: 12, lastTimestamp: row.lastActive, spanMs: 60000, usage: tokens, usageTurns: 1, models: ['fixture-model'], notices: [], turns: [
  { id: 't1', state: 'completed', started: row.started, completed: row.lastActive, elapsedMs: 10000, ttftMs: 500, models: ['fixture-model'], usage: tokens, usageSource: 'response records', firstLine: 2, lastLine: 8 },
  { id: 't2', state: 'in progress', started: row.lastActive, completed: null, elapsedMs: null, ttftMs: null, models: [], usage: null, usageSource: 'unavailable', firstLine: 9, lastLine: 12 },
] }

test('open activity, inspect a turn, and retain that snapshot and selection until explicitly refreshed', async () => {
  native.invoke.mockReset(); native.invoke.mockResolvedValue(activity)
  const props = { loading: false, error: '', onRefresh: vi.fn(), onSources: vi.fn(), onEvidence: vi.fn() }
  const ui = render(<SessionBrowser {...props} catalog={{ sessions: [row], warnings: [] }} />)
  const user = userEvent.setup()
  await user.click(screen.getByRole('button', { name: 'Activity' }))
  const panel = await screen.findByRole('region', { name: 'Session activity' })
  expect(panel).toHaveTextContent('Usage available for 1 of 2 turns')
  expect(within(panel).getByLabelText('Recorded input tokens')).toHaveTextContent('300')
  expect(within(panel).getByLabelText('Cached input tokens')).toHaveTextContent('190')
  await user.click(within(panel).getByRole('button', { name: /Turn 2/ }))
  expect(within(panel).getByRole('region', { name: 'Selected turn' })).toHaveTextContent('in progress')
  expect(within(panel).getByRole('region', { name: 'Selected turn' })).toHaveTextContent('Usage unavailable')
  ui.rerender(<SessionBrowser {...props} catalog={{ sessions: [{ ...row, fingerprint: 'second', passages: 3 }], warnings: [] }} />)
  expect(panel).toHaveTextContent('Newer indexed data is available')
  expect(within(panel).getByRole('region', { name: 'Selected turn' })).toHaveTextContent('in progress')
  native.invoke.mockResolvedValue({ ...activity, fingerprint: 'second', usageTurns: 2, turns: [activity.turns[0], { ...activity.turns[1], state: 'completed', usage: tokens }] })
  await user.click(within(panel).getByRole('button', { name: 'Refresh activity' }))
  await act(async () => {})
  expect(within(panel).getByRole('region', { name: 'Selected turn' })).toHaveTextContent('completed')
  expect(panel).toHaveTextContent('Usage available for 2 of 2 turns')
  native.invoke.mockResolvedValue({ stale: false, warning: 'Bounded turn passages', messages: [{ id: 'e2', role: 'user', timestamp: row.started, text: 'The second request', line: 10 }] })
  await user.click(within(panel).getByRole('button', { name: 'Read this turn' }))
  expect(await within(panel).findByText('The second request')).toBeVisible()
  await user.click(within(panel).getByRole('button', { name: 'Open source passage · line 10' }))
  expect(props.onEvidence).toHaveBeenCalledWith(expect.objectContaining({ id: 'e2' }))
})

test('inspect exact tool names, limit calls to the selected turn and open bounded call/result records', async () => {
  const calls = [
    { id: 'c1', name: 'exec', category: 'Orchestration', turnId: 't1', started: row.started, completed: row.lastActive, elapsedMs: 5000, call: { line: 4 }, result: { line: 6 } },
    { id: 'c2', name: 'collaboration.spawn_agent', category: 'Agent coordination', turnId: 't2', started: row.started, completed: null, elapsedMs: null, call: { line: 10 }, result: null },
  ]
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'session_activity') return { ...activity, calls, turns: activity.turns.map(turn => ({ ...turn, toolCalls: 1 })) }
    if (command === 'activity_call_context') return { name: 'exec', callLine: 4, resultLine: 6, call: 'Recorded exec input', result: 'Recorded result', warning: 'Bounded verified records' }
    throw Error(command)
  })
  render(<SessionBrowser loading={false} error="" onRefresh={vi.fn()} onSources={vi.fn()} onEvidence={vi.fn()} catalog={{ sessions: [row], warnings: [] }} />)
  const user = userEvent.setup()
  await user.click(screen.getByRole('button', { name: 'Activity' }))
  await user.click(await screen.findByRole('button', { name: 'Tools' }))
  const tools = screen.getByRole('region', { name: 'Recorded tools' })
  expect(tools).toHaveTextContent('2 recorded calls')
  expect(tools).toHaveTextContent('Nested operations inside exec are not separately recorded')
  await user.selectOptions(within(tools).getByLabelText('Calls from'), 'selected')
  expect(within(tools).getByRole('table', { name: 'Tool calls' })).toHaveTextContent('exec')
  expect(within(tools).getByRole('table', { name: 'Tool calls' })).not.toHaveTextContent('collaboration.spawn_agent')
  await user.click(within(tools).getByRole('button', { name: 'Open call at line 4' }))
  expect(await screen.findByText('Recorded exec input')).toBeVisible()
  expect(screen.getByText('Recorded result')).toBeVisible()
  expect(native.invoke).toHaveBeenCalledWith('activity_call_context', { id: 'chat', fingerprint: 'first', callId: 'c1' })
})

test('a Claude Code main chat offers activity too; worker logs do not', async () => {
  native.invoke.mockReset(); native.invoke.mockResolvedValue({ ...activity, id: 'claude' })
  const props = { loading: false, error: '', onRefresh: vi.fn(), onSources: vi.fn(), onEvidence: vi.fn() }
  const claude = { ...row, id: 'claude', harness: 'Claude Code', titleOrigin: 'Claude Code' }
  const ui = render(<SessionBrowser {...props} catalog={{ sessions: [claude], warnings: [] }} />)
  const user = userEvent.setup()
  await user.click(screen.getByRole('button', { name: 'Activity' }))
  expect(await screen.findByRole('region', { name: 'Session activity' })).toHaveTextContent('Usage available for 1 of 2 turns')
  expect(native.invoke).toHaveBeenCalledWith('session_activity', { id: 'claude' })
  ui.unmount()
  render(<SessionBrowser {...props} catalog={{ sessions: [{ ...claude, id: 'worker', kind: 'worker' }], warnings: [] }} />)
  expect(screen.queryByRole('button', { name: 'Activity' })).toBeNull()
})

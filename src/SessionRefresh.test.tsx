import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { act, fireEvent, render, screen } from '@testing-library/react'
import { SessionPanel } from './SessionPanel'
import { SessionBrowser } from './SessionBrowser'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }))
// The top bar's slot for the "Up to date" indicator.
const slot = document.body.appendChild(document.createElement('div'))
const props = { statusSlot: slot, visible: false, view: 'sources' as const, onView: vi.fn(), root: null, buffer: null, busy: false, onNote: vi.fn(), onClose: vi.fn() }
beforeEach(() => {
  vi.useFakeTimers(); localStorage.clear(); native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'session_sources') return [{ id: 'source', root: 'C:/fixture' }]
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'last_session_scan') return null
    if (command === 'review_handoffs' || command === 'review_insights') return []
    if (command === 'refresh_sessions') throw new Error('Fixture source is unavailable')
    throw new Error(command)
  })
})
afterEach(() => { vi.useRealTimers(); localStorage.clear() })

test('refreshes while Notes is visible, reports failure in the library, and retains pause across remount', async () => {
  const ui = render(<SessionPanel {...props} />)
  await act(async () => {})
  await act(async () => { await vi.advanceTimersByTimeAsync(30_000) })
  ui.rerender(<SessionPanel {...props} visible />)
  await act(async () => {})
  expect(screen.getByRole('alert')).toHaveTextContent('Fixture source is unavailable')
  fireEvent.click(screen.getByRole('checkbox', { name: 'Check session files every 30 seconds while Tezcatl is open' }))
  expect(screen.getByRole('checkbox', { name: 'Check session files every 30 seconds while Tezcatl is open' })).not.toBeChecked()
  ui.unmount()
  render(<SessionPanel {...props} visible />)
  await act(async () => {})
  expect(screen.getByRole('checkbox', { name: 'Check session files every 30 seconds while Tezcatl is open' })).not.toBeChecked()
  const attempts = native.invoke.mock.calls.filter(([command]) => command === 'refresh_sessions').length
  await act(async () => { await vi.advanceTimersByTimeAsync(60_000) })
  expect(native.invoke.mock.calls.filter(([command]) => command === 'refresh_sessions')).toHaveLength(attempts)
  fireEvent.click(screen.getByRole('button', { name: 'Check session files now' }))
  await act(async () => {})
  expect(screen.getByRole('alert')).toHaveTextContent('Fixture source is unavailable')
})

test('an index refresh retains the default selection and loaded conversation until the reader reloads it', async () => {
  const row: CatalogSession = { id: 'original', source: 's', path: 'one.jsonl', session: 'one', parentSession: null, harness: 'Codex', kind: 'main', title: 'Original chat', titleOrigin: 'Codex', project: 'fixture', started: '2026-10-06T01:00:00Z', lastActive: '2026-10-06T01:00:00Z', description: 'Original request', latestMessage: 'First answer', openingEvidence: 'e1', latestEvidence: 'e2', passages: 2 }
  native.invoke.mockResolvedValue({ messages: [{ id: 'e1', role: 'user', timestamp: row.started, text: 'Retained conversation', line: 2 }], next: null, warning: '' })
  const options = { loading: false, error: '', onRefresh: vi.fn(), onSources: vi.fn(), onEvidence: vi.fn() }
  const ui = render(<SessionBrowser {...options} catalog={{ sessions: [row], warnings: [] }} />)
  fireEvent.click(screen.getByRole('button', { name: 'Read conversation' }))
  await act(async () => {})
  ui.rerender(<SessionBrowser {...options} catalog={{ sessions: [{ ...row, id: 'new', title: 'Newer chat', started: '2026-10-07T01:00:00Z' }, { ...row, passages: 3, latestEvidence: 'e3', lastActive: '2026-10-07T02:00:00Z' }], warnings: [] }} />)
  expect(screen.getByRole('region', { name: 'Session overview' })).toHaveTextContent('Original chat')
  expect(screen.getByRole('region', { name: 'Indexed conversation' })).toHaveTextContent('Retained conversation')
  expect(screen.getByRole('button', { name: 'Load updated conversation' })).toBeVisible()
})

test('a slow refresh admits one run and keeps the manual control disabled until it finishes', async () => {
  const original = native.invoke.getMockImplementation()!
  let finish!: (value: unknown) => void
  native.invoke.mockImplementation((command: string) => command === 'refresh_sessions' ? new Promise(resolve => { finish = resolve }) : original(command))
  render(<SessionPanel {...props} visible />)
  await act(async () => {})
  await act(async () => { await vi.advanceTimersByTimeAsync(90_000) })
  expect(native.invoke.mock.calls.filter(([command]) => command === 'refresh_sessions')).toHaveLength(1)
  expect(screen.getByRole('button', { name: 'Check session files now' })).toBeDisabled()
  await act(async () => { finish({ indexed: 0, skipped: 0, unsupported: 0, malformed: 0, partial: 0, bytes: 0, cancelled: false, diagnostics: [], lastScan: '2026-10-07T20:00:00Z', lastSuccess: '2026-10-07T20:00:00Z' }) })
  expect(screen.getByRole('button', { name: 'Check session files now' })).toBeEnabled()
  expect(screen.getAllByText(/Up to date/)[0]).toBeVisible()
})

test('opening Today checks for new session data at once, even when timed refresh is paused', async () => {
  const refreshes = () => native.invoke.mock.calls.filter(([command]) => command === 'refresh_sessions').length
  const ui = render(<SessionPanel {...props} view="today" visible />)
  await act(async () => {})
  expect(refreshes()).toBe(1)
  ui.unmount()
  // Pausing stops the 30-second timer only; opening Today is an explicit look.
  localStorage.setItem('tezcatl.autoRefresh', 'paused')
  render(<SessionPanel {...props} view="today" visible />)
  await act(async () => {})
  expect(refreshes()).toBe(2)
  await act(async () => { await vi.advanceTimersByTimeAsync(60_000) })
  expect(refreshes()).toBe(2)
})

test('a damaged session index is named plainly with how to rebuild it', async () => {
  const fallback = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, ...rest: unknown[]) => command === 'last_session_scan'
    ? { indexed: 0, skipped: 0, unsupported: 0, malformed: 0, partial: 0, bytes: 0, cancelled: false, diagnostics: ['a.jsonl: The session index is damaged.'], failed: 17, indexDamaged: true, lastScan: '2026-10-16T20:15:00Z' }
    : fallback(command, ...rest))
  render(<SessionPanel {...props} visible />)
  await act(async () => {})
  expect(slot).toHaveTextContent('Session index damaged')
  expect(slot).not.toHaveTextContent("Couldn't read")
  expect(screen.getByRole('alert')).toHaveTextContent('delete session-index.sqlite')
})

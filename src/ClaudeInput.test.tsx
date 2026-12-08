import { expect, test, vi } from 'vitest'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { GenerateHandoff } from './GenerateHandoff'
import { SessionBrowser } from './SessionBrowser'
import { SessionWorkPanel } from './SessionWorkPanel'
import { TodayView } from './TodayView'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn(async () => []) }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

const now = new Date()
const chat = (id: string, harness: string, kind = 'main') => ({ id, source: 's', path: `${id}.jsonl`, session: id, parentSession: null, harness, kind, title: `${harness} ${kind} ${id}`, titleOrigin: '', project: 'C:/work/app', started: new Date(now.getTime() - 3_600_000).toISOString(), lastActive: new Date(now.getTime() - 60_000).toISOString(), description: '', latestMessage: 'Left off here.', openingEvidence: null, latestEvidence: null, passages: 1 }) as CatalogSession
const codex = chat('codex', 'Codex')
const claude = chat('claude', 'Claude Code')
const claudeWorker = chat('worker', 'Claude Code', 'worker')
const pi = chat('pi', 'Pi')

test('related-chat choices include Claude Code main chats but not workers or Pi', () => {
  render(<GenerateHandoff ids={['codex']} candidates={[codex, claude, claudeWorker, pi]} onSelection={vi.fn()} onDraft={vi.fn()} onBusy={vi.fn()} />)
  const options = within(screen.getByLabelText('Add a related session')).getAllByRole('option').map(option => option.getAttribute('value'))
  expect(options).toEqual(['', 'claude'])
})

test('Development and Lessons offer Claude Code main chats', async () => {
  const user = userEvent.setup()
  render(<SessionWorkPanel purpose="development" visible candidates={[codex, claude, claudeWorker, pi]} />)
  const options = within(screen.getByLabelText('Add a session')).getAllByRole('option').map(option => option.getAttribute('value'))
  expect(options).toEqual(['', 'codex', 'claude'])
  await user.selectOptions(screen.getByLabelText('Add a session'), 'claude')
  expect(screen.getByRole('button', { name: `Remove ${claude.title}` })).toBeVisible()
})

test('a Claude Code main chat can start a generated handoff from Sessions and Today', async () => {
  const onDraft = vi.fn()
  const user = userEvent.setup()
  const browser = render(<SessionBrowser loading={false} error="" onRefresh={vi.fn()} onSources={vi.fn()} onEvidence={vi.fn()} onDraft={onDraft} catalog={{ sessions: [claude], warnings: [] }} />)
  await user.click(screen.getByRole('button', { name: 'Draft handoff' }))
  expect(onDraft).toHaveBeenCalledWith(claude)
  browser.unmount()
  // Rust lists main chats and counts the worker log with its project.
  native.invoke.mockImplementation((async (command: string) => command === 'today_view'
    ? { heading: 'Today', start: 0, end: now.getTime(), groups: [{ key: 'app', name: 'app', path: 'C:/work/app', lastActive: 0, sessions: [{ ...claude, active: true, newSinceLastLook: false }], workers: 1, approvals: 0 }] }
    : []) as never)
  render(<TodayView catalog={{ sessions: [claude, claudeWorker], warnings: [] }} loading={false} error="" hasSources onRead={vi.fn()} onDraft={onDraft} onSources={vi.fn()} />)
  await user.click(await screen.findByRole('button', { name: `More actions: ${claude.title}` }))
  await user.click(screen.getByRole('button', { name: `Draft handoff: ${claude.title}` }))
  expect(onDraft).toHaveBeenLastCalledWith(expect.objectContaining({ id: 'claude' }))
  expect(screen.queryByRole('button', { name: `More actions: ${claudeWorker.title}` })).toBeNull()
})

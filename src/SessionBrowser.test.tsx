import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { fireEvent, render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { SessionBrowser } from './SessionBrowser'
import type { CatalogSession, ConversationPage } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

function row(id: string, harness: string, overrides: Partial<CatalogSession> = {}): CatalogSession {
  return {
    id, source: 'fixture-source', path: `fixtures/${id}.jsonl`, session: id,
    parentSession: null, harness, kind: 'main', title: id, titleOrigin: 'Fixture',
    project: '/fixtures/project', started: '2026-10-07T10:00:00', lastActive: '2026-10-08T12:00:00',
    description: `Opening request for ${id}`, latestMessage: `Latest reply for ${id}`,
    openingEvidence: null, latestEvidence: null, passages: 2, fingerprint: 'fixture',
    ...overrides,
  }
}

function renderBrowser(sessions: CatalogSession[]) {
  return render(<SessionBrowser catalog={{ sessions, warnings: [] }} loading={false} error="" onRefresh={vi.fn()} onSources={vi.fn()} onEvidence={vi.fn()} />)
}

function expectCatalog(titles: string[]) {
  const buttons = within(screen.getByRole('list', { name: 'Session catalog' })).queryAllByRole('button')
  expect(buttons).toHaveLength(titles.length)
  titles.forEach((title, index) => expect(within(buttons[index]).getByText(title, { exact: true })).toBeVisible())
  expect(screen.getByRole('status')).toHaveTextContent(new RegExp(`^${titles.length} sessions shown$`))
}

beforeEach(() => {
  native.invoke.mockReset()
  localStorage.clear()
})

afterEach(() => {
  vi.restoreAllMocks()
  localStorage.clear()
})

test('defaults to All harnesses, matches exact harness values, and restores unlisted harnesses without writes', async () => {
  const sessions = [
    row('pi-chat', 'Pi'),
    row('codex-chat', 'Codex'),
    row('claude-chat', 'Claude Code'),
    row('antigravity-chat', 'Antigravity'),
    row('other-chat', 'Other'),
    row('lowercase-chat', 'codex'),
    row('extended-chat', 'Codex CLI'),
    row('unclassified', 'Codex', { kind: 'unknown' }),
    row('worker-log', 'Codex', { kind: 'worker' }),
    row('approval-log', 'Claude Code', { kind: 'approval' }),
  ]
  const original = JSON.stringify(sessions)
  const writes = vi.spyOn(Storage.prototype, 'setItem')
  renderBrowser(sessions)
  const user = userEvent.setup()
  fireEvent.click(screen.getByRole('button', { name: /^Filters/ }))
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  expect(harness).toHaveDisplayValue('All harnesses')
  expect(within(harness).getAllByRole('option')).toHaveLength(5)
  const all = ['antigravity-chat', 'claude-chat', 'codex-chat', 'extended-chat', 'lowercase-chat', 'other-chat', 'pi-chat', 'unclassified']
  expectCatalog(all)

  for (let tabs = 0; tabs < 30 && document.activeElement !== harness; tabs++) await user.tab()
  expect(harness).toHaveFocus()

  const cases: [string, string[]][] = [
    ['Codex', ['codex-chat', 'unclassified']],
    ['Claude Code', ['claude-chat']],
    ['Antigravity', ['antigravity-chat']],
    ['Pi', ['pi-chat']],
  ]
  for (const [label, titles] of cases) {
    await user.selectOptions(harness, within(harness).getByRole('option', { name: label }))
    expectCatalog(titles)
  }
  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'All harnesses' }))
  expectCatalog(all)
  expect(writes).not.toHaveBeenCalled()
  expect(native.invoke).not.toHaveBeenCalled()
  expect(JSON.stringify(sessions)).toBe(original)
})

test('an absent harness shows zero sessions and the existing no-match view', async () => {
  renderBrowser([row('codex-chat', 'Codex'), row('claude-chat', 'Claude Code')])
  const user = userEvent.setup()
  fireEvent.click(screen.getByRole('button', { name: /^Filters/ }))
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'Pi' }))
  expectCatalog([])
  expect(screen.getByRole('heading', { name: 'No sessions match these filters.' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Manage sources' })).toBeVisible()

  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'All harnesses' }))
  expectCatalog(['claude-chat', 'codex-chat'])
  expect(screen.queryByRole('heading', { name: 'No sessions match these filters.' })).not.toBeInTheDocument()
})

test('opens a remembered Antigravity conversation when the catalog arrives and explains an empty transcript', async () => {
  const chat = row('antigravity-chat', 'Antigravity', { passages: 0, description: '', latestMessage: '' })
  localStorage.setItem('tezcatl.lastConversation', chat.id)
  native.invoke.mockResolvedValue({ messages: [], next: null, warning: 'Indexed passages from this transcript.' })
  const props = { readOnOpen: true, error: '', onRefresh: vi.fn(), onSources: vi.fn(), onEvidence: vi.fn() }
  const { rerender } = render(<SessionBrowser {...props} catalog={{ sessions: [], warnings: [] }} loading />)
  expect(native.invoke).not.toHaveBeenCalled()

  rerender(<SessionBrowser {...props} catalog={{ sessions: [chat], warnings: [] }} loading={false} />)
  const conversation = await screen.findByRole('region', { name: 'Indexed conversation' })
  expect(within(conversation).getByText('No indexed messages in this conversation.')).toBeVisible()
  expect(within(conversation).queryByRole('button', { name: 'Load more messages' })).not.toBeInTheDocument()
  expect(native.invoke).toHaveBeenCalledExactlyOnceWith('session_conversation', { id: chat.id, after: 0 })
  expect(screen.getByRole('button', { name: 'Read conversation' })).toBeEnabled()
})

test('returns to the Antigravity overview when a refresh leaves no indexed activity', () => {
  const chat = row('antigravity-chat', 'Antigravity')
  native.invoke.mockReturnValue(new Promise(() => {}))
  const props = { loading: false, error: '', onRefresh: vi.fn(), onSources: vi.fn(), onEvidence: vi.fn() }
  const { rerender } = render(<SessionBrowser {...props} catalog={{ sessions: [chat], warnings: [] }} />)
  fireEvent.click(screen.getByRole('button', { name: 'Activity' }))
  expect(screen.getByRole('region', { name: 'Session activity' })).toBeVisible()

  const cleared = { ...chat, kind: 'unknown', description: '', latestMessage: '', passages: 0 }
  rerender(<SessionBrowser {...props} catalog={{ sessions: [cleared], warnings: [] }} />)
  expect(screen.queryByRole('region', { name: 'Session activity' })).not.toBeInTheDocument()
  expect(screen.getByRole('button', { name: 'Read conversation' })).toBeVisible()
})

test('Harness composes with query, local date, kind and sort settings and preserves them on All restoration', async () => {
  const matching = { kind: 'worker', description: 'Repair search behavior' }
  renderBrowser([
    row('codex-late', 'Codex', { ...matching, started: '2026-10-07T09:00:00', lastActive: '2026-10-08T12:00:00' }),
    row('different-request', 'Codex', { ...matching, description: 'Repair display layout' }),
    row('claude-middle', 'Claude Code', { ...matching, lastActive: '2026-10-08T11:00:00' }),
    row('different-day', 'Codex', { ...matching, started: '2026-10-08T09:00:00', lastActive: '2026-10-07T12:00:00' }),
    row('main-chat', 'Codex', { ...matching, kind: 'main' }),
    row('pi-early', 'Pi', { ...matching, lastActive: '2026-10-08T09:00:00' }),
    row('approval-log', 'Codex', { ...matching, kind: 'approval' }),
    row('codex-early', 'Codex', { ...matching, started: '2026-10-07T13:00:00', lastActive: '2026-10-08T10:00:00' }),
  ])
  const user = userEvent.setup()
  fireEvent.click(screen.getByRole('button', { name: /^Filters/ }))
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  await user.type(screen.getByLabelText('Find a session'), ' REPAIR search ')
  await user.selectOptions(screen.getByLabelText('Session kind'), 'worker')
  await user.selectOptions(screen.getByLabelText('Date and sort field'), 'lastActive')
  await user.selectOptions(screen.getByLabelText('Order'), 'oldest')
  fireEvent.change(screen.getByLabelText('Session date'), { target: { value: '2026-10-08' } })
  expectCatalog(['pi-early', 'codex-early', 'claude-middle', 'codex-late'])

  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'Codex' }))
  expectCatalog(['codex-early', 'codex-late'])
  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'All harnesses' }))
  expectCatalog(['pi-early', 'codex-early', 'claude-middle', 'codex-late'])
  expect(screen.getByLabelText('Find a session')).toHaveValue(' REPAIR search ')
  expect(screen.getByLabelText('Session date')).toHaveValue('2026-10-08')
  expect(screen.getByLabelText('Session kind')).toHaveDisplayValue('Background runs')
  expect(screen.getByLabelText('Date and sort field')).toHaveDisplayValue('Last active')
  expect(screen.getByLabelText('Order')).toHaveDisplayValue('Oldest first')
})

test('Harness changes preserve saved selection and loaded conversation until a session is explicitly chosen', async () => {
  const chosen = row('codex-second', 'Codex')
  localStorage.setItem('tezcatl.lastConversation', 'claude-saved')
  localStorage.setItem('tezcatl.lastConversationKind', 'main')
  const writes = vi.spyOn(Storage.prototype, 'setItem')
  renderBrowser([chosen, row('codex-first', 'Codex'), row('claude-saved', 'Claude Code')])
  const user = userEvent.setup()
  fireEvent.click(screen.getByRole('button', { name: /^Filters/ }))
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  const list = screen.getByRole('list', { name: 'Session catalog' })
  const overview = screen.getByRole('region', { name: 'Session overview' })
  expect(within(overview).getByRole('heading', { name: 'claude-saved' })).toBeVisible()

  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'Codex' }))
  expectCatalog(['codex-first', 'codex-second'])
  expect(within(list).queryByRole('button', { pressed: true })).not.toBeInTheDocument()
  expect(localStorage.getItem('tezcatl.lastConversation')).toBe('claude-saved')
  expect(localStorage.getItem('tezcatl.lastConversationKind')).toBe('main')
  expect(writes).not.toHaveBeenCalled()
  expect(native.invoke).not.toHaveBeenCalled()

  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'All harnesses' }))
  expect(within(list).getByRole('button', { name: /^claude-saved/, pressed: true })).toBeVisible()
  expect(within(overview).getByRole('heading', { name: 'claude-saved' })).toBeVisible()
  expect(writes).not.toHaveBeenCalled()

  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'Codex' }))
  await user.click(within(list).getByRole('button', { name: /^codex-second/ }))
  expect(within(overview).getByRole('heading', { name: 'codex-second' })).toBeVisible()
  expect(localStorage.getItem('tezcatl.lastConversation')).toBe('codex-second')
  expect(writes).toHaveBeenCalledWith('tezcatl.lastConversation', 'codex-second')
  expect(writes).toHaveBeenCalledWith('tezcatl.lastConversationKind', 'main')

  const page: ConversationPage = {
    messages: [{
      id: 'fixture-passage', source: chosen.source, path: chosen.path,
      offset: 0, length: 29, line: 2, digest: 'fixture-digest',
      session: chosen.session, project: chosen.project, timestamp: chosen.started,
      role: 'user', text: 'Inspect the fixture behavior.',
    }],
    next: null, warning: 'Sanitized indexed conversation',
  }
  native.invoke.mockResolvedValue(page)
  await user.click(within(overview).getByRole('button', { name: 'Read conversation' }))
  const conversation = await screen.findByRole('region', { name: 'Indexed conversation' })
  expect(within(conversation).getByText('Inspect the fixture behavior.')).toBeVisible()
  expect(native.invoke).toHaveBeenCalledWith('session_conversation', { id: 'codex-second', after: 0 })

  writes.mockClear()
  native.invoke.mockClear()
  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'Claude Code' }))
  expectCatalog(['claude-saved'])
  expect(within(list).queryByRole('button', { pressed: true })).not.toBeInTheDocument()
  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'All harnesses' }))
  expect(within(list).getByRole('button', { name: /^codex-second/, pressed: true })).toBeVisible()
  expect(within(screen.getByRole('region', { name: 'Indexed conversation' })).getByText('Inspect the fixture behavior.')).toBeVisible()
  expect(localStorage.getItem('tezcatl.lastConversation')).toBe('codex-second')
  expect(localStorage.getItem('tezcatl.lastConversationKind')).toBe('main')
  expect(writes).not.toHaveBeenCalled()
  expect(native.invoke).not.toHaveBeenCalled()
})

test('related-session navigation resets Harness to All with the existing filters and explicitly selects the related row', async () => {
  const parent = row('parent-chat', 'Codex')
  const child = row('child-log', 'Claude Code', {
    kind: 'worker', parentSession: parent.session,
    started: '2026-10-06T09:00:00', lastActive: '2026-10-06T10:00:00',
  })
  renderBrowser([child, parent])
  const user = userEvent.setup()
  fireEvent.click(screen.getByRole('button', { name: /^Filters/ }))
  const harness = screen.getByRole('combobox', { name: 'Harness' })
  await user.selectOptions(harness, within(harness).getByRole('option', { name: 'Codex' }))
  await user.type(screen.getByLabelText('Find a session'), 'parent-chat')
  await user.selectOptions(screen.getByLabelText('Date and sort field'), 'lastActive')
  await user.selectOptions(screen.getByLabelText('Order'), 'oldest')
  fireEvent.change(screen.getByLabelText('Session date'), { target: { value: '2026-10-08' } })
  expectCatalog(['parent-chat'])

  const overview = screen.getByRole('region', { name: 'Session overview' })
  await user.click(within(overview).getByText('Details'))
  await user.click(within(overview).getByRole('button', { name: 'Background run · child-log' }))
  expect(harness).toHaveDisplayValue('All harnesses')
  expect(screen.getByLabelText('Find a session')).toHaveValue('')
  expect(screen.getByLabelText('Session date')).toHaveValue('')
  expect(screen.getByLabelText('Session kind')).toHaveDisplayValue('Everything')
  expect(screen.getByLabelText('Date and sort field')).toHaveDisplayValue('Last active')
  expect(screen.getByLabelText('Order')).toHaveDisplayValue('Oldest first')
  expectCatalog(['child-log', 'parent-chat'])
  expect(within(screen.getByRole('list', { name: 'Session catalog' })).getByRole('button', { name: /^child-log/, pressed: true })).toBeVisible()
  expect(within(overview).getByRole('heading', { name: 'child-log' })).toBeVisible()
  expect(localStorage.getItem('tezcatl.lastConversation')).toBe('child-log')
  expect(localStorage.getItem('tezcatl.lastConversationKind')).toBe('worker')
  expect(native.invoke).not.toHaveBeenCalled()
})

test('when the open session is filtered out but others match, the overview asks for a choice instead of saying nothing matches', async () => {
  native.invoke.mockResolvedValue({ messages: [], next: null, warning: '' })
  renderBrowser([row('Flowgraph build', 'Codex'), row('Parser plan', 'Claude Code', { started: '2026-10-07T11:00:00' })])
  const user = userEvent.setup()
  await user.click(within(screen.getByRole('list', { name: 'Session catalog' })).getByText('Parser plan', { exact: true }))
  await user.type(screen.getByLabelText('Find a session'), 'flowgraph')
  expectCatalog(['Flowgraph build'])
  const overview = screen.getByRole('region', { name: 'Session overview' })
  expect(within(overview).getByRole('heading', { name: 'Choose a session from the list.' })).toBeVisible()
  expect(within(overview).queryByText('No sessions match these filters.')).toBeNull()
  expect(within(overview).queryByRole('button', { name: 'Manage sources' })).toBeNull()
})

test('rarely used filters sit behind Filters, and an active one stays visible as a chip that clears it', async () => {
  renderBrowser([row('codex-chat', 'Codex'), row('pi-chat', 'Pi')])
  const user = userEvent.setup()
  expect(screen.queryByRole('combobox', { name: 'Harness' })).not.toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Filters' }))
  await user.selectOptions(screen.getByRole('combobox', { name: 'Harness' }), 'Pi')
  await user.click(screen.getByRole('button', { name: 'Filters (1)' }))
  expect(screen.queryByRole('combobox', { name: 'Harness' })).not.toBeInTheDocument()
  expectCatalog(['pi-chat'])
  await user.click(screen.getByRole('button', { name: 'Clear filter: Pi' }))
  expectCatalog(['codex-chat', 'pi-chat'])
  expect(screen.getByRole('button', { name: 'Filters' })).toBeInTheDocument()
})

test('Lessons is always offered from Sessions', async () => {
  const onTool = vi.fn()
  render(<SessionBrowser catalog={{ sessions: [row('codex-chat', 'Codex')], warnings: [] }} loading={false} error='' onRefresh={vi.fn()} onSources={vi.fn()} onEvidence={vi.fn()} onTool={onTool} />)
  await userEvent.setup().click(screen.getByRole('button', { name: 'Lessons' }))
  expect(onTool).toHaveBeenCalledWith('lessons')
})

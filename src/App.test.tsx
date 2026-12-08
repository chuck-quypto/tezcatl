import { beforeEach, expect, test, vi } from 'vitest'
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { EditorView } from 'codemirror'
import { App } from './App'

const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: native.listen }))
const appWindow = vi.hoisted(() => ({ requestClose: null as null | ((event: { preventDefault: () => void }) => void), destroy: vi.fn() }))
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ onCloseRequested: async (handler: typeof appWindow.requestClose) => { appWindow.requestClose = handler; return () => {} }, destroy: appWindow.destroy }) }))

beforeEach(() => {
  localStorage.clear()
  native.invoke.mockReset()
  native.listen.mockReset()
  native.listen.mockResolvedValue(() => {})
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'recent_vaults' || command === 'session_sources' || command === 'review_insights' || command === 'review_handoffs') return []
    if (command === 'last_session_scan') return null
    if (command === 'session_catalog') return { sessions: [], warnings: [] }
    if (command === 'today_view') return { heading: 'Today', start: 0, end: 0, groups: [] }
    if (command === 'note_links') return { outgoing: [], backlinks: [], ambiguousBacklinks: [], diagnostics: [] }
    if (command === 'choose_vault') return { root: 'C:/disposable-vault', drafts: [], tree: [{ name: 'Ideas', path: 'Ideas', directory: true, children: [{ name: '旅行.MD', path: 'Ideas/旅行.MD', directory: false, children: [] }] }] }
    if (command === 'open_note') return { path: 'Ideas/旅行.MD', text: '# café 🌒\n', revision: 'original', crlf: false, bom: false, missing: false, draft: null }
    if (command === 'put_draft') return
    throw new Error(`Unexpected command: ${command}`)
  })
})

// Tezcatl opens on Today; most tests start from Notes.
function renderNotes() {
  const view = render(<App />)
  fireEvent.click(screen.getByRole('button', { name: 'Notes' }))
  return view
}

test('Tezcatl opens on Today, and a session chosen there opens in Sessions', async () => {
  const now = Date.now()
  const row = { id: 'today-chat', source: 'source', path: 'today.jsonl', session: 'today-chat', parentSession: null, harness: 'Claude Code', kind: 'main', title: 'Plan the Today view', titleOrigin: 'Opening request', project: 'C:/work/tezcatl', started: new Date(now - 3_600_000).toISOString(), lastActive: new Date(now - 60_000).toISOString(), description: 'Plan the Today view', latestMessage: 'The plan is ready for review.', openingEvidence: null, latestEvidence: null, passages: 4 }
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'session_sources') return [{ id: 'source', root: 'C:/fixture' }]
    if (command === 'session_catalog') return { sessions: [row], warnings: [] }
    if (command === 'today_view') return { heading: 'Today', start: now - 3_600_000, end: now, groups: [{ key: 'c:/work/tezcatl', name: 'tezcatl', path: 'C:/work/tezcatl', lastActive: now - 60_000, sessions: [{ ...row, active: true, newSinceLastLook: false }], workers: 0, approvals: 0 }] }
    if (command === 'refresh_sessions') return { indexed: 0, skipped: 0, unsupported: 0, malformed: 0, partial: 0, bytes: 0, cancelled: false, diagnostics: [] }
    if (command === 'session_conversation') return { messages: [{ id: 'm1', source: 'source', path: 'today.jsonl', offset: 0, length: 10, line: 1, digest: 'd', session: 'today-chat', project: 'C:/work/tezcatl', timestamp: new Date(now - 3_000_000).toISOString(), role: 'user', text: 'Please plan the Today view.' }], next: null, warning: '' }
    return original(command, args)
  })
  const user = userEvent.setup()
  render(<App />)
  expect(screen.getByRole('button', { name: 'Today' })).toHaveAttribute('aria-current', 'page')
  const project = await screen.findByRole('region', { name: 'tezcatl' })
  expect(project).toHaveTextContent('The plan is ready for review.')
  expect(within(project).getByText('Active now')).toBeVisible()
  await user.click(within(project).getByRole('button', { name: 'More actions: Plan the Today view' }))
  await user.click(within(project).getByRole('button', { name: 'Read conversation: Plan the Today view' }))
  expect(screen.getByRole('button', { name: 'Sessions' })).toHaveAttribute('aria-current', 'page')
  const conversation = await screen.findByRole('region', { name: 'Indexed conversation' })
  expect(conversation).toHaveTextContent('Please plan the Today view.')
  expect(screen.getByRole('region', { name: 'Session overview' })).toHaveFocus()
})

test('restarts on Today with the last vault, note and selected conversation behind it', async () => {
  const vault = { root: 'C:/disposable-vault', drafts: [], tree: [{ name: 'Ideas', path: 'Ideas', directory: true, children: [{ name: '旅行.MD', path: 'Ideas/旅行.MD', directory: false, children: [] }] }] }
  const base = { source: 'source', parentSession: null, harness: 'Codex', kind: 'main', project: 'C:/work/tezcatl', titleOrigin: 'Codex title', latestMessage: '', openingEvidence: null, latestEvidence: null, passages: 1 }
  const older = { ...base, id: 'older', session: 'older', path: 'older.jsonl', title: 'Earlier conversation', description: 'Resume this one.', started: '2026-10-06T12:00:00Z', lastActive: '2026-10-06T13:00:00Z' }
  const newer = { ...base, id: 'newer', session: 'newer', path: 'newer.jsonl', title: 'Newer conversation', description: 'Leave this one.', started: '2026-10-07T12:00:00Z', lastActive: '2026-10-07T13:00:00Z' }
  let opened = false
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return opened ? [vault.root] : []
    if (command === 'choose_vault') { opened = true; return vault }
    if (command === 'reopen_vault') return vault
    if (command === 'session_catalog') return { sessions: [older, newer], warnings: [] }
    return original(command, args)
  })
  const user = userEvent.setup()
  const first = renderNotes()
  await user.click(screen.getByRole('button', { name: 'Open vault…' }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  await user.click(screen.getByRole('button', { name: 'Sessions' }))
  const list = await screen.findByRole('list', { name: 'Session catalog' })
  await user.click(within(list).getByRole('button', { name: /Earlier conversation/ }))
  first.unmount()

  render(<App />)
  expect(screen.getByRole('button', { name: 'Today' })).toHaveAttribute('aria-current', 'page')
  await user.click(screen.getByRole('button', { name: 'Sessions' }))
  expect(await screen.findByRole('region', { name: 'Session overview' })).toHaveTextContent('Resume this one.')
  expect(native.invoke).toHaveBeenCalledWith('reopen_vault', { index: 0 })
  await user.click(screen.getByRole('button', { name: 'Notes' }))
  expect(await screen.findByRole('heading', { name: 'Ideas/旅行.MD' })).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('# café 🌒')
})

test('a missing last vault explains the failure and keeps Open vault available', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return ['C:/missing-vault']
    if (command === 'reopen_vault') throw new Error('Folder no longer exists')
    return original(command, args)
  })
  render(<App />)
  const alert = await screen.findByRole('alert')
  expect(alert).toHaveTextContent(/last vault.*unavailable/i)
  expect(within(alert).getByRole('button', { name: 'Open vault…' })).toBeVisible()
  expect(native.invoke).not.toHaveBeenCalledWith('open_note', expect.anything())
})

test('a missing last note keeps the vault open and offers its note tree', async () => {
  localStorage.setItem('tezcatl.lastNote', JSON.stringify({ root: 'C:/disposable-vault', path: 'Gone.md' }))
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return ['C:/disposable-vault']
    if (command === 'reopen_vault') return { root: 'C:/disposable-vault', drafts: [], tree: [{ name: 'Other.md', path: 'Other.md', directory: false, children: [] }] }
    if (command === 'open_note' && args?.path === 'Gone.md') return { path: 'Gone.md', text: '', revision: '', crlf: false, bom: false, missing: true, draft: null }
    return original(command, args)
  })
  renderNotes()
  expect(await screen.findByRole('alert')).toHaveTextContent(/last note.*unavailable/i)
  expect(screen.getByText('Vault: disposable-vault')).toBeVisible()
  expect(screen.getByRole('button', { name: 'Other.md' })).toBeVisible()
  expect(screen.queryByRole('button', { name: 'Restore deleted note' })).not.toBeInTheDocument()
})

test('resuming a note with an unfinished draft keeps recovery review visible', async () => {
  localStorage.setItem('tezcatl.lastNote', JSON.stringify({ root: 'C:/disposable-vault', path: 'Ideas/旅行.MD' }))
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return ['C:/disposable-vault']
    if (command === 'reopen_vault') return { root: 'C:/disposable-vault', drafts: ['Ideas/旅行.MD'], tree: [] }
    if (command === 'open_note') return { path: 'Ideas/旅行.MD', text: '# Disk', revision: 'original', crlf: false, bom: false, missing: false, draft: { path: 'Ideas/旅行.MD', text: '# Unfinished', revision: 'original', crlf: false, bom: false } }
    return original(command, args)
  })
  renderNotes()
  expect(await screen.findByRole('region', { name: 'Interrupted edit recovery' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Restore draft' })).toBeVisible()
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('# Disk'), { timeout: 3000 })
})

test('navigating away from recovery disables discard until the next note is displayed', async () => {
  const root = 'C:/disposable-vault'
  const paths = ['First.md', 'Second.md']
  const vault = { root, drafts: paths, tree: paths.map(path => ({ name: path, path, directory: false, children: [] })) }
  const note = (path: string) => ({
    path, text: `Disk ${path}`, revision: 'original', crlf: false, bom: false, missing: false,
    draft: { path, text: `Draft ${path}`, revision: 'original', crlf: false, bom: false, fingerprint: `draft:${path}` },
  })
  let release!: (value: ReturnType<typeof note>) => void
  const pending = new Promise<ReturnType<typeof note>>(resolve => { release = resolve })
  const original = native.invoke.getMockImplementation()!
  localStorage.setItem('tezcatl.lastNote', JSON.stringify({ root, path: paths[0] }))
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return [root]
    if (command === 'reopen_vault' || command === 'refresh_vault') return vault
    if (command === 'open_note') return args?.path === paths[1] ? pending : note(paths[0])
    if (command === 'discard_draft') return { ...note(args!.path as string), draft: null }
    return original(command, args)
  })
  renderNotes()
  const discard = await screen.findByRole('button', { name: 'Discard draft and use disk' })
  fireEvent.click(within(screen.getByRole('navigation', { name: 'Vault notes' })).getByRole('button', { name: paths[1] }))
  expect(discard).toBeDisabled()
  fireEvent.click(discard)
  await act(async () => { release(note(paths[1])) })
  expect(screen.getByRole('heading', { name: paths[1] })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Discard draft and use disk' })).toBeEnabled()
  expect(native.invoke.mock.calls.filter(([command]) => command === 'discard_draft')).toEqual([])

  fireEvent.click(screen.getByRole('button', { name: 'Discard draft and use disk' }))
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Saved'))
  expect(native.invoke.mock.calls.filter(([command]) => command === 'discard_draft')).toEqual([['discard_draft', { root, path: paths[1], revision: 'original', draftFingerprint: `draft:${paths[1]}` }]])
})

test('a queued discard becomes stale when a refresh changes the displayed recovery', async () => {
  const root = 'C:/disposable-vault'
  const path = 'Review.md'
  const vault = { root, drafts: [path], tree: [] }
  const originalNote = { path, text: 'Disk', revision: 'original', crlf: false, bom: false, missing: false, draft: { path, text: 'Draft', revision: 'original', crlf: false, bom: false } }
  let release!: (value: typeof originalNote) => void
  const pending = new Promise<typeof originalNote>(resolve => { release = resolve })
  let reads = 0
  const original = native.invoke.getMockImplementation()!
  localStorage.setItem('tezcatl.lastNote', JSON.stringify({ root, path }))
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return [root]
    if (command === 'reopen_vault' || command === 'refresh_vault') return vault
    if (command === 'open_note') return ++reads === 1 ? originalNote : pending
    if (command === 'discard_draft') return
    return original(command, args)
  })
  renderNotes()
  const discard = await screen.findByRole('button', { name: 'Discard draft and use disk' })
  fireEvent.click(screen.getByRole('button', { name: 'Refresh vault' }))
  await waitFor(() => expect(reads).toBe(2))
  fireEvent.click(discard)
  await act(async () => { release({ ...originalNote, text: 'External edit', revision: 'external' }) })
  expect(screen.getByRole('region', { name: 'Interrupted edit recovery' })).toBeVisible()
  expect(native.invoke.mock.calls.filter(([command]) => command === 'discard_draft')).toEqual([])
})

test('a queued replacement preserves a disk revision first displayed after the click', async () => {
  const root = 'C:/disposable-vault'
  const path = 'Review.md'
  const draft = { path, text: 'My edits', revision: 'base', crlf: false, bom: false }
  const reviewed = { ...draft, text: 'First disk edit', revision: 'first', missing: false, draft }
  const newer = { ...reviewed, text: 'Second disk edit', revision: 'second' }
  let release!: () => void
  const refreshing = new Promise<void>(resolve => { release = resolve })
  let reads = 0
  const original = native.invoke.getMockImplementation()!
  localStorage.setItem('tezcatl.lastNote', JSON.stringify({ root, path }))
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return [root]
    if (command === 'reopen_vault' || command === 'refresh_vault') return { root, drafts: [path], tree: [] }
    if (command === 'open_note') {
      if (++reads === 1) return reviewed
      await refreshing
      return newer
    }
    if (command === 'save_note') return { ...newer, text: args?.text, draft: null }
    return original(command, args)
  })
  renderNotes()
  fireEvent.click(await screen.findByRole('button', { name: 'Restore draft' }))
  const replace = screen.getByRole('button', { name: 'Replace disk with my edits' })
  fireEvent.click(screen.getByRole('button', { name: 'Refresh vault' }))
  await waitFor(() => expect(reads).toBe(2))
  fireEvent.click(replace)
  await act(async () => { release() })
  expect(native.invoke.mock.calls.filter(([command]) => command === 'save_note' || command === 'restore_deleted')).toEqual([])
  expect(screen.getByRole('region', { name: 'Disk conflict' })).toHaveTextContent('Second disk edit')
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('My edits')
  fireEvent.click(replace)
  await waitFor(() => expect(native.invoke).toHaveBeenCalledWith('save_note', { path, text: 'My edits', revision: 'second' }))
})

test.each(['note', 'draft'] as const)('discard preserves the recovery draft when the %s changed before refresh', async changed => {
  const root = 'C:/disposable-vault'
  const path = 'Review.md'
  const reviewed = {
    path, text: 'Reviewed disk', revision: 'reviewed', crlf: false, bom: false, missing: false,
    draft: { path, text: 'Reviewed draft', revision: 'reviewed', crlf: false, bom: false, fingerprint: 'reviewed-draft' },
  }
  const changedNote = changed === 'note'
    ? { ...reviewed, text: 'External edit', revision: 'external' }
    : { ...reviewed, draft: { ...reviewed.draft, text: 'Newer draft', fingerprint: 'new-draft' } }
  let disk: typeof reviewed | Omit<typeof reviewed, 'draft'> & { draft: null } = reviewed
  let release!: () => void
  const pending = new Promise<void>(resolve => { release = resolve })
  let reads = 0
  const original = native.invoke.getMockImplementation()!
  localStorage.setItem('tezcatl.lastNote', JSON.stringify({ root, path }))
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return [root]
    if (command === 'reopen_vault' || command === 'refresh_vault') return { root, tree: [], drafts: disk.draft ? [path] : [] }
    if (command === 'open_note') {
      if (++reads === 2) await pending
      return disk
    }
    if (command === 'discard_draft') {
      disk = { ...disk, draft: null }
      return disk
    }
    return original(command, args)
  })

  renderNotes()
  fireEvent.click(await screen.findByRole('button', { name: 'Discard draft and use disk' }))
  await waitFor(() => expect(reads).toBe(2))
  disk = changedNote
  await act(async () => { release() })
  expect(screen.getByRole('alert')).toHaveTextContent(/refresh and review/i)
  expect(screen.getByRole('region', { name: 'Interrupted edit recovery' })).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('Reviewed disk')
  expect(native.invoke.mock.calls.filter(([command]) => command === 'discard_draft')).toEqual([])
  expect(disk.draft).toEqual(changedNote.draft)

  fireEvent.click(screen.getByRole('button', { name: 'Refresh vault' }))
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Recovery'))
  fireEvent.click(screen.getByRole('button', { name: 'Discard draft and use disk' }))
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Saved'))
  expect(native.invoke.mock.calls.filter(([command]) => command === 'discard_draft')).toEqual([
    ['discard_draft', { root, path, revision: changedNote.revision, draftFingerprint: changedNote.draft.fingerprint }],
  ])
})

test('resumes an explicitly selected worker conversation outside the default main filter', async () => {
  const worker = { id: 'worker', source: 'source', path: 'worker.jsonl', session: 'worker', parentSession: 'parent', harness: 'Codex', kind: 'worker', project: 'C:/work/tezcatl', title: 'Worker conversation', titleOrigin: 'Codex title', started: '2026-10-07T12:00:00Z', lastActive: '2026-10-07T13:00:00Z', description: 'Worker details.', latestMessage: '', openingEvidence: null, latestEvidence: null, passages: 1 }
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => command === 'session_catalog' ? { sessions: [worker], warnings: [] } : original(command, args))
  const user = userEvent.setup()
  const first = renderNotes()
  await user.click(screen.getByRole('button', { name: 'Sessions' }))
  await user.click(screen.getByRole('button', { name: /^Filters/ }))
  await user.selectOptions(screen.getByRole('combobox', { name: 'Session kind' }), 'all')
  await user.click(await screen.findByRole('button', { name: /Worker conversation/ }))
  first.unmount()
  render(<App />)
  await user.click(screen.getByRole('button', { name: 'Sessions' }))
  expect(await screen.findByRole('region', { name: 'Session overview' })).toHaveTextContent('Worker details.')
  expect(screen.getByRole('button', { name: 'Clear filter: Everything' })).toBeInTheDocument()
})

test('a missing last conversation offers another choice and source controls', async () => {
  localStorage.setItem('tezcatl.lastConversation', 'gone')
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'session_catalog') return { sessions: [{ id: 'available', source: 'source', path: 'available.jsonl', session: 'available', parentSession: null, harness: 'Codex', kind: 'main', project: 'C:/work/tezcatl', title: 'Available conversation', titleOrigin: 'Codex title', started: '2026-10-07T12:00:00Z', lastActive: '2026-10-07T13:00:00Z', description: 'A different conversation.', latestMessage: '', openingEvidence: null, latestEvidence: null, passages: 1 }], warnings: [] }
    return original(command, args)
  })
  const user = userEvent.setup()
  render(<App />)
  await user.click(screen.getByRole('button', { name: 'Sessions' }))
  expect(await screen.findByText(/last conversation.*unavailable/i)).toBeVisible()
  expect(screen.getByRole('button', { name: 'Manage sources' })).toBeVisible()
  await user.click(screen.getByRole('button', { name: /Available conversation/ }))
  expect(screen.getByRole('region', { name: 'Session overview' })).toHaveTextContent('A different conversation.')
  expect(localStorage.getItem('tezcatl.lastConversation')).toBe('available')
})

test('Notes separates workspace navigation, vault switching and secondary tools from the note tree', async () => {
  const user = userEvent.setup(); renderNotes()
  await user.click(screen.getByRole('button', { name: 'Open vault…' }))
  const sidebar = screen.getByRole('complementary', { name: 'Notes vault' })
  expect(within(sidebar).queryByRole('navigation', { name: 'Workspaces' })).not.toBeInTheDocument()
  expect(screen.getByRole('navigation', { name: 'Workspaces' })).toBeVisible()
  expect(within(sidebar).getByRole('navigation', { name: 'Vault notes' })).toBeVisible()
  expect(screen.getByText('Vault: disposable-vault')).toBeVisible()
  for (const name of ['Search notes', 'New note…', 'Refresh vault']) expect(within(sidebar).getByRole('button', { name })).toBeVisible()
  expect(screen.getByRole('button', { name: 'New folder…' })).not.toBeVisible()
  await user.click(screen.getByText('Vault tools'))
  expect(screen.getByRole('button', { name: 'New folder…' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Removed notes…' })).toBeVisible()
  for (const name of ['Calendar…', 'Templates…', 'Tags…', 'Tasks…', 'GitHub vault…']) expect(screen.queryByRole('button', { name })).not.toBeInTheDocument()
  expect(screen.queryByRole('checkbox', { name: 'Show classic note tools' })).not.toBeInTheDocument()
  await user.click(screen.getByText('Vault: disposable-vault'))
  expect(screen.getByRole('button', { name: 'Open vault…' })).toBeVisible()
})


test('switching a recent vault from its disclosure preserves unfinished note text', async () => {
  const original = native.invoke.getMockImplementation()!
  let opened = false
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'recent_vaults') return opened ? ['C:/disposable-vault', 'C:/another-vault'] : []
    if (command === 'choose_vault') { opened = true; return original(command, args) }
    if (command === 'reopen_vault') return { root: 'C:/another-vault', drafts: [], tree: [] }
    return original(command, args)
  })
  const user = userEvent.setup(); renderNotes()
  await user.click(screen.getByRole('button', { name: 'Open vault…' }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = 'Continue this later'; fireEvent.input(editor, { inputType: 'insertText' })
  expect(screen.getByRole('button', { name: 'C:/another-vault' })).not.toBeVisible()
  const vaultChoice = screen.getByText('Vault: disposable-vault'); vaultChoice.focus(); await user.keyboard('{Enter}')
  await user.click(screen.getByRole('button', { name: 'C:/another-vault' }))
  expect(await screen.findByText('Vault: another-vault')).toBeVisible()
  expect(native.invoke).toHaveBeenCalledWith('put_draft', expect.objectContaining({ path: 'Ideas/旅行.MD', text: 'Continue this later' }))
  expect(native.invoke).toHaveBeenCalledWith('reopen_vault', { index: 1 })
})

test('browse titled main chats by local date, select their overview and keep source controls out of the workspace', async () => {
  const original = native.invoke.getMockImplementation()!
  const base = { source: 'source', parentSession: null, harness: 'Codex', kind: 'main', project: 'C:/work/tezcatl', titleOrigin: 'Codex title', latestMessage: 'The change is ready for review.', openingEvidence: null, latestEvidence: null, passages: 3 }
  const older = { ...base, id: 'older', session: 'older', path: 'z-older.jsonl', title: 'Create project handoffs', description: 'Separate the next three workstreams.', started: new Date(2026, 9, 6, 19, 57).toISOString(), lastActive: new Date(2026, 9, 6, 20).toISOString() }
  const newer = { ...base, id: 'newer', session: 'newer', path: 'a-newer.jsonl', title: 'Compare Tezcatl directions', description: 'Make past work easy to continue.', started: new Date(2026, 9, 6, 20).toISOString(), lastActive: new Date(2026, 9, 7, 10).toISOString() }
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'session_catalog') return { sessions: [older, { ...newer, id: 'approval', session: 'approval', kind: 'approval', parentSession: 'newer', title: 'Command approval' }, newer], warnings: [] }
    if (command === 'session_conversation') return { messages: [{ id: 'older-message', path: older.path, role: 'user', timestamp: older.started, text: 'Original conversation text.', line: 2 }], next: null, warning: 'Indexed user and assistant text.' }
    return original(command, args)
  })
  const user = userEvent.setup(); renderNotes()
  await user.click(screen.getByRole('button', { name: 'Sessions' }))
  const list = await screen.findByRole('list', { name: 'Session catalog' })
  expect(within(list).getAllByRole('button').map(button => button.textContent)).toEqual([expect.stringContaining('Compare Tezcatl directions'), expect.stringContaining('Create project handoffs')])
  expect(within(list).queryByText('Command approval')).not.toBeInTheDocument()
  expect(screen.queryByRole('button', { name: 'Enable Codex source…' })).not.toBeInTheDocument()
  expect(screen.getByText('Room for your thoughts.')).not.toBeVisible()
  await user.click(screen.getByRole('button', { name: /^Filters/ }))
  fireEvent.change(screen.getByLabelText('Session date'), { target: { value: '2026-10-06' } })
  expect(within(list).getAllByRole('button')).toHaveLength(2)
  await user.selectOptions(screen.getByRole('combobox', { name: 'Date and sort field' }), 'lastActive')
  expect(within(list).getAllByRole('button')).toHaveLength(1)
  await user.click(within(list).getByRole('button', { name: /Create project handoffs/ }))
  expect(screen.getByRole('region', { name: 'Session overview' })).toHaveTextContent('Separate the next three workstreams.')
  await user.click(screen.getByRole('button', { name: 'Read conversation' }))
  expect(await screen.findByRole('region', { name: 'Indexed conversation' })).toHaveTextContent('Original conversation text.')
  expect(native.invoke).toHaveBeenCalledWith('session_conversation', { id: 'older', after: 0 })
  await user.click(screen.getByRole('button', { name: 'Settings' }))
  expect(screen.getByRole('button', { name: 'Enable Codex source…' })).toBeVisible()
  expect(screen.queryByRole('list', { name: 'Session catalog' })).not.toBeInTheDocument()
  expect(native.invoke.mock.calls.some(([command]) => command === 'extract_insights' || command === 'create_handoff')).toBe(false)
})

test('a failed save remains visible from Sessions and routes note conflicts back to Notes', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'save_note') throw { kind: 'conflict', message: 'The note changed on disk.' }
    return original(command, args)
  })
  const user = userEvent.setup(); renderNotes()
  await user.click(screen.getByRole('button', { name: 'Open vault…' }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = 'Retain this note edit'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button', { name: 'Sessions' }))
  fireEvent.keyDown(window, { key: 's', ctrlKey: true })
  await waitFor(() => expect(screen.getByText('The note changed on disk.')).toBeVisible())
  await user.click(screen.getByRole('button', { name: 'Review note recovery' }))
  expect(screen.getByRole('region', { name: 'Disk conflict' })).toBeVisible()
  expect(editor).toHaveTextContent('Retain this note edit')
})

test('an adopted Markdown source link opens retained evidence with a stale warning and keyboard focus', async () => {
  const original = native.invoke.getMockImplementation()!
  const id = 'a'.repeat(64)
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'open_note') return { path: 'Ideas/旅行.MD', text: `[Open retained evidence](tezcatl://insight/${id}/0)`, revision: 'adopted', crlf: false, bom: false, missing: false, draft: null }
    if (command === 'search_notes' || command === 'search_sessions') return []
    if (command === 'open_proposal_evidence') return { stale: true, warning: 'Source changed; retained excerpt.', messages: [{ id: 'source', role: 'user', path: 'sanitized.jsonl', line: 1, text: 'Markdown files remain authoritative' }] }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  await user.click(screen.getByRole('button', { name: 'Preview' }))
  await user.click(await screen.findByRole('link', { name: 'Open retained evidence' }))
  const context = await screen.findByRole('region', { name: 'Retained source evidence' })
  expect(context).toHaveTextContent('Markdown files remain authoritative')
  expect(context).toHaveTextContent('Source changed; retained excerpt.')
  expect(context).toHaveFocus()
  expect(native.invoke).toHaveBeenCalledWith('open_proposal_evidence', { id, index: 0 })
  expect(native.invoke.mock.calls.some(([command]) => command === 'open_web_link')).toBe(false)
  await user.keyboard('{Escape}')
  expect(screen.queryByRole('region', { name: 'Retained source evidence' })).not.toBeInTheDocument()
  expect(screen.getByRole('searchbox', { name: 'Search notes and sessions' })).toHaveFocus()
})

test('a current-buffer wiki-link in preview navigates to its unique note and heading', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'note_links') return { outgoing: [{ target: 'Moon', heading: 'Target heading', label: 'Go moon', start: 0, end: 30, line: 1, candidates: [{ path: 'Moon.md', line: 3, headingMissing: false }] }], backlinks: [], ambiguousBacklinks: [], diagnostics: [] }
    if (command === 'open_note' && args?.path === 'Moon.md') return { path: 'Moon.md', text: '# Moon\n\n## Target heading\n', revision: 'moon', crlf: false, bom: false, missing: false, draft: null }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = '[[Moon#Target heading|Go moon]]'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button', { name: 'Split' }))
  await user.click(await screen.findByRole('link', { name: 'Go moon' }))
  expect(await screen.findByRole('heading', { name: 'Moon.md' })).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('Target heading')
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveFocus()
  expect(native.invoke.mock.calls.some(([command]) => command === 'open_web_link')).toBe(false)
})

test('following a wiki-link from Preview keeps reading in Preview at the linked heading', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'note_links') return { outgoing: args?.path === 'Moon.md' ? [] : [{ target: 'Moon', heading: 'Target heading', label: 'Go moon', start: 0, end: 31, line: 1, candidates: [{ path: 'Moon.md', line: 3, headingMissing: false }] }], backlinks: [], ambiguousBacklinks: [], diagnostics: [] }
    if (command === 'open_note' && args?.path === 'Moon.md') return { path: 'Moon.md', text: '# Moon\n\n## Target heading\n', revision: 'moon', crlf: false, bom: false, missing: false, draft: null }
    return original(command, args)
  })
  const scrolled = vi.fn()
  const scrollIntoView = Element.prototype.scrollIntoView
  Element.prototype.scrollIntoView = function () { scrolled(this) }
  try {
    const user = userEvent.setup()
    renderNotes()
    await user.click(screen.getByRole('button', { name: /Open vault/ }))
    await user.click(await screen.findByRole('button', { name: 'Ideas' }))
    await user.click(screen.getByRole('button', { name: '旅行.MD' }))
    const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
    editor.textContent = '[[Moon#Target heading|Go moon]]'
    fireEvent.input(editor, { inputType: 'insertText' })
    await user.click(screen.getByRole('button', { name: 'Preview' }))
    await user.click(await screen.findByRole('link', { name: 'Go moon' }))
    expect(await screen.findByRole('heading', { name: 'Moon.md' })).toBeVisible()
    expect(screen.getByRole('button', { name: 'Preview' })).toHaveAttribute('aria-pressed', 'true')
    const target = within(screen.getByRole('region', { name: 'Markdown preview' })).getByRole('heading', { name: 'Target heading' })
    await waitFor(() => expect(scrolled).toHaveBeenCalledWith(target))
    expect(screen.getByRole('region', { name: 'Markdown preview' })).toHaveFocus()
    // A later view change starts a new preview without replaying the old navigation.
    scrolled.mockClear()
    await user.click(screen.getByRole('button', { name: 'Edit' }))
    await user.click(screen.getByRole('button', { name: 'Split' }))
    expect(screen.getByRole('region', { name: 'Markdown preview' })).toBeVisible()
    expect(scrolled).not.toHaveBeenCalled()
  } finally {
    Element.prototype.scrollIntoView = scrollIntoView
  }
})

test('split preview keeps resolved wiki-links while a lookup for the edited text is pending', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'note_links') {
      if (args?.text !== '[[Moon]]') return new Promise(() => {})
      return { outgoing: [{ target: 'Moon', heading: null, label: 'Moon', start: 0, end: 8, line: 1, candidates: [{ path: 'Moon.md', line: null, headingMissing: false }] }], backlinks: [], ambiguousBacklinks: [], diagnostics: [] }
    }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = '[[Moon]]'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button', { name: 'Split' }))
  const preview = screen.getByRole('region', { name: 'Markdown preview' })
  expect(await within(preview).findByRole('link', { name: 'Moon' })).toBeVisible()
  editor.textContent = 'Go [[Moon]]'
  fireEvent.input(editor, { inputType: 'insertText' })
  await waitFor(() => expect(preview).toHaveTextContent('Go Moon'))
  expect(within(preview).getByRole('link', { name: 'Moon' })).toBeVisible()
  expect(preview).not.toHaveTextContent('[[')
})

test('an ambiguous wiki-link opens a keyboard chooser instead of silently choosing a duplicate name', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'note_links') return { outgoing: [{ target: 'Moon', heading: null, label: 'Moon', start: 0, end: 8, line: 1, candidates: [{ path: 'A/Moon.md', line: null, headingMissing: false }, { path: 'B/Moon.md', line: null, headingMissing: false }] }], backlinks: [], ambiguousBacklinks: [], diagnostics: [] }
    if (command === 'open_note' && args?.path === 'B/Moon.md') return { path: 'B/Moon.md', text: 'Chosen moon', revision: 'moon', crlf: false, bom: false, missing: false, draft: null }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = '[[Moon]]'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button', { name: 'Split' }))
  await user.click(await screen.findByRole('link', { name: 'Moon' }))
  expect(screen.getByRole('region', { name: 'Ambiguous wiki-link' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'A/Moon.md' })).toHaveFocus()
  await user.keyboard('{Tab}{Enter}')
  expect(await screen.findByRole('heading', { name: 'B/Moon.md' })).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('Chosen moon')
})

test('following a missing target offers an editable path and writes only after explicit Create', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'note_links') return { outgoing: [{ target: 'Missing', heading: null, label: 'Missing', start: 0, end: 11, line: 1, candidates: [] }], backlinks: [], ambiguousBacklinks: [], diagnostics: [] }
    if (command === 'create_note') return { path: args!.path, text: '', revision: 'created', crlf: false, bom: false, missing: false, draft: null }
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', tree: [], drafts: [] }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = '[[Missing]]'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button', { name: 'Split' }))
  await user.click(await screen.findByRole('link', { name: 'Missing' }))
  expect(screen.getByRole('region', { name: 'New note' })).toHaveTextContent('Missing target')
  expect(screen.getByRole('textbox', { name: 'Vault-relative path' })).toHaveValue('Missing.md')
  expect(native.invoke.mock.calls.some(([command]) => command === 'create_note')).toBe(false)
  await user.clear(screen.getByRole('textbox', { name: 'Vault-relative path' }))
  await user.type(screen.getByRole('textbox', { name: 'Vault-relative path' }), 'Reviewed.md')
  await user.click(screen.getByRole('button', { name: 'Create' }))
  expect(await screen.findByRole('heading', { name: 'Reviewed.md' })).toBeVisible()
})

test('the link panel distinguishes confirmed backlinks from ambiguous references and opens source lines', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'note_links') return { outgoing: [], backlinks: [{ path: 'Inbound.md', line: 2, label: 'Confirmed' }], ambiguousBacklinks: [{ path: 'Uncertain.md', line: 4, label: 'Duplicate name' }], diagnostics: [] }
    if (command === 'open_note' && args?.path === 'Inbound.md') return { path: 'Inbound.md', text: '# Source\n[[Ideas/旅行]]\n', revision: 'source', crlf: false, bom: false, missing: false, draft: null }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  await user.click(await screen.findByRole('button', { name: 'Links & backlinks' }))
  expect(await screen.findByRole('heading', { name: 'Backlinks (1)' })).toBeVisible()
  expect(screen.getByRole('heading', { name: 'Ambiguous references (1)' })).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Open Inbound.md:2' }))
  expect(await screen.findByRole('heading', { name: 'Inbound.md' })).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveFocus()
})

test('create a vault-relative note and open it for editing through the keyboard', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'create_note') return { path: args!.path, text: '', revision: 'new', crlf: false, bom: false, missing: false, draft: null }
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', drafts: [], tree: [{ name: 'New.md', path: 'New.md', directory: false, children: [] }] }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'New note…' }))
  expect(screen.getByRole('textbox', { name: 'Vault-relative path' })).toHaveFocus()
  await user.type(screen.getByRole('textbox', { name: 'Vault-relative path' }), 'New.md{Enter}')
  expect(await screen.findByRole('heading', { name: 'New.md' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'New.md' })).toHaveAttribute('aria-current', 'page')
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('')
})

test('moving the selected note saves current edits and selects the resulting path', async () => {
  const original = native.invoke.getMockImplementation()!
  let text = '# café 🌒\n'
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'save_note') { text = args!.text as string; return { path: args!.path, text, revision: 'saved-edits', crlf: false, bom: false, missing: false, draft: null } }
    if (command === 'preview_move') {
      expect(args).toEqual({ path: 'Ideas/旅行.MD', destination: 'Moved.md', revision: 'saved-edits' })
      return { id: 1, plan: { source: 'Ideas/旅行.MD', destination: 'Moved.md', changes: [{ path: 'Inbound.md', before: '[[Ideas/旅行]]', after: '[[/Moved]]' }], ambiguous: [{ path: 'Uncertain.md', line: 2, label: '旅行' }] } }
    }
    if (command === 'apply_move') return { note: { path: 'Moved.md', text, revision: 'saved-edits', crlf: false, bom: false, missing: false, draft: null }, updated: 1, remaining: [], error: null }
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', drafts: [], tree: [{ name: 'Moved.md', path: 'Moved.md', directory: false, children: [] }] }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = 'My unsaved edit'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button', { name: 'Rename or move…' }))
  await user.clear(screen.getByRole('textbox', { name: 'Vault-relative path' }))
  await user.type(screen.getByRole('textbox', { name: 'Vault-relative path' }), 'Moved.md{Enter}')
  expect(await screen.findByRole('region', { name: 'Review move' })).toHaveTextContent('Uncertain.md:2')
  expect(native.invoke.mock.calls.some(([command]) => command === 'apply_move')).toBe(false)
  await user.click(screen.getByText('Inbound.md'))
  expect(screen.getByRole('region', { name: 'Review move' })).toHaveTextContent('[[/Moved]]')
  await user.click(screen.getByRole('button', { name: 'Apply reviewed move' }))
  expect(await screen.findByRole('heading', { name: 'Moved.md' })).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('My unsaved edit')
  expect(screen.getByRole('button', { name: 'Moved.md' })).toHaveAttribute('aria-current', 'page')
})

test.each(['stale', 'partial'])('a reviewed move reports %s outcomes without claiming full success', async outcome => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'preview_move') return { id: 9, plan: { source: 'Ideas/旅行.MD', destination: 'Moved.md', changes: [], ambiguous: [] } }
    if (command === 'apply_move') {
      expect(args).toEqual({ id: 9 })
      if (outcome === 'stale') throw { kind: 'conflict', message: 'The vault changed since this review. No files were changed. Preview the move again.' }
      return { note: { path: 'Moved.md', text: '# café 🌒\n', revision: 'original', crlf: false, bom: false, missing: false, draft: null }, updated: 0, remaining: ['Inbound.md'], error: 'Inbound.md: Access is denied.' }
    }
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', drafts: ['Inbound.md'], tree: [] }
    return original(command, args)
  })
  const user = userEvent.setup(); renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  await user.click(await screen.findByRole('button', { name: 'Rename or move…' }))
  await user.clear(screen.getByRole('textbox', { name: 'Vault-relative path' }))
  await user.type(screen.getByRole('textbox', { name: 'Vault-relative path' }), 'Moved.md{Enter}')
  const apply = await screen.findByRole('button', { name: 'Apply reviewed move' })
  expect(apply).toHaveFocus()
  await user.keyboard('{Enter}')
  expect(await screen.findByRole('alert')).toHaveTextContent(outcome === 'stale' ? 'No files were changed' : 'Unfinished edits have recovery drafts: Inbound.md')
  expect(screen.getByRole('heading', { name: outcome === 'stale' ? 'Ideas/旅行.MD' : 'Moved.md' })).toBeVisible()
  if (outcome === 'stale') {
    expect(screen.getByRole('button', { name: 'Preview move' })).toBeEnabled()
    await user.keyboard('{Enter}')
    expect(await screen.findByRole('region', { name: 'Review move' })).toBeVisible()
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  }
})

test('remove a note, retain a colliding destination, then restore to an editable alternate path', async () => {
  const original = native.invoke.getMockImplementation()!
  let removed = false
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'remove_note') { removed = true; return { id: 'bg-fixture', path: args!.path, revision: 'original', removedAt: 1234 } }
    if (command === 'removed_notes') return removed ? [{ id: 'bg-fixture', path: 'Ideas/旅行.MD', revision: 'original', removedAt: 1234 }] : []
    if (command === 'restore_removed') {
      if (args!.destination === 'Ideas/旅行.MD') throw { kind: 'collision', message: 'A file or folder already exists at the destination. Choose a different path.' }
      removed = false
      return { path: args!.destination, text: '# restored 🌒', revision: 'original', crlf: false, bom: false, missing: false, draft: null }
    }
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', drafts: [], tree: [] }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  await user.click(await screen.findByRole('button', { name: 'Remove note…' }))
  expect(screen.getByRole('region', { name: 'Remove note' })).toHaveTextContent('recoverable')
  await user.click(screen.getByRole('button', { name: 'Move to trash' }))
  expect(await screen.findByRole('heading', { name: 'Room for your thoughts.' })).toBeVisible()
  await user.click(screen.getByText('Vault tools'))
  await user.click(screen.getByRole('button', { name: 'Removed notes…' }))
  const restore = await screen.findByRole('button', { name: /Restore.*旅行/ })
  expect(restore).toHaveFocus()
  await user.keyboard('{Enter}')
  await user.click(screen.getByRole('button', { name: 'Restore note' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('already exists')
  await user.clear(screen.getByRole('textbox', { name: 'Vault-relative path' }))
  await user.type(screen.getByRole('textbox', { name: 'Vault-relative path' }), 'Recovered.md{Enter}')
  expect(await screen.findByRole('heading', { name: 'Recovered.md' })).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('# restored 🌒')
})

test.each(['io', 'conflict'])('a failed shared save (%s) prevents a move and retains current edits', async kind => {
  const original = native.invoke.getMockImplementation()!
  let failed = false
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'save_note') { failed = true; throw { kind, message: kind === 'io' ? 'The file is locked' : 'The disk changed' } }
    if (command === 'open_note' && failed) return { path: 'Ideas/旅行.MD', text: 'External version', revision: 'external', crlf: false, bom: false, missing: false, draft: null }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = 'Keep my edits'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button', { name: 'Rename or move…' }))
  await user.clear(screen.getByRole('textbox', { name: 'Vault-relative path' }))
  await user.type(screen.getByRole('textbox', { name: 'Vault-relative path' }), 'Moved.md{Enter}')
  expect(await screen.findByRole('alert')).toHaveTextContent(kind === 'io' ? 'file is locked' : 'disk changed')
  expect(editor).toHaveTextContent('Keep my edits')
  expect(screen.getByRole('heading', { name: 'Ideas/旅行.MD' })).toBeVisible()
  expect(native.invoke.mock.calls.some(([command]) => command === 'preview_move' || command === 'apply_move')).toBe(false)
  if (kind === 'conflict') expect(screen.getByRole('region', { name: 'Disk conflict' })).toBeVisible()
})

test('an external file event refreshes the recursive note tree', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', drafts: [], tree: [{ name: 'External.md', path: 'External.md', directory: false, children: [] }] }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await screen.findByRole('button', { name: 'Ideas' })
  const changed = native.listen.mock.calls.find(([event]) => event === 'vault-changed')![1]
  act(() => changed({ payload: ['External.md'] }))
  expect(await screen.findByRole('button', { name: 'External.md' })).toBeVisible()
  expect(screen.queryByRole('button', { name: 'Ideas' })).not.toBeInTheDocument()
})

test('current Markdown renders as GFM in split preview and keyboard view controls preserve editing', async () => {
  const user=userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button',{name:/Open vault/}))
  await user.click(await screen.findByRole('button',{name:'Ideas'}))
  await user.click(screen.getByRole('button',{name:'旅行.MD'}))
  const editor=await screen.findByRole('textbox',{name:'Markdown editor'})
  editor.textContent='# Live draft\n\n| Name | Value |\n| --- | --- |\n| moon | 42 |\n\n- [x] Finished\n- [ ] Later\n\n> A quotation\n\n```js\nconst answer = 42\n```\n\n[Web link](https://example.com/)'
  fireEvent.input(editor,{inputType:'insertText'})
  const split=screen.getByRole('button',{name:'Split'})
  split.focus()
  await user.keyboard('{Enter}')
  const preview=screen.getByRole('region',{name:'Markdown preview'})
  expect(preview).toHaveTextContent('Live draft')
  expect(screen.getByRole('table')).toHaveTextContent('moon42')
  expect(within(preview).getAllByRole('checkbox')).toHaveLength(2)
  expect(within(preview).getAllByRole('checkbox')[0]).toBeChecked()
  expect(within(preview).getAllByRole('checkbox')[0]).toBeDisabled()
  expect(preview.querySelector('blockquote')).toHaveTextContent('A quotation')
  expect(preview.querySelector('pre code')).toHaveTextContent('const answer = 42')
  expect(screen.getByRole('link',{name:'Web link'})).toHaveAttribute('href','https://example.com/')
  await user.click(screen.getByRole('button',{name:'Preview'}))
  expect(editor).not.toBeVisible()
  await user.click(screen.getByRole('button',{name:'Edit'}))
  expect(editor).toBeVisible()
  expect(editor).toHaveTextContent('Live draft')
})

test('enable a Codex source explicitly, scan and keyboard-open bounded session evidence without a vault', async () => {
  const hit={ id:'fixture',source:'source',path:'rollout.jsonl',offset:120,length:180,line:2,digest:'hash',session:'sanitized-session',project:'C:/sanitized/project',timestamp:'2026-10-05T10:01:00Z',role:'user',text:'moon evidence' }
  const original=native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async(command:string,args?:Record<string,unknown>)=>{
    if(command==='choose_session_source') return {id:'source',root:'C:/sanitized/sessions'}
    if(command==='session_sources')return native.invoke.mock.calls.some(([c])=>c==='choose_session_source')?[{id:'source',root:'C:/sanitized/sessions'}]:[]
    if(command==='scan_sessions')return {indexed:1,skipped:1,malformed:0,unsupported:0,partial:0,bytes:300,cancelled:false,diagnostics:[],total:1,elapsedMs:30,lastScan:'2026-10-05T10:10:00Z'}
    if(command==='search_sessions')return args?.query==='moon'?[hit]:[]
    if(command==='open_session_context')return {stale:true,warning:'Source record changed; retained excerpt.',messages:[hit]}
    return original(command,args)
  })
  const user=userEvent.setup();renderNotes()
  await user.click(screen.getByRole('button',{name:'Settings'}))
  await user.click(screen.getByRole('button',{name:'Enable Codex source…'}))
  expect(await screen.findByText('C:/sanitized/sessions')).toBeVisible()
  await user.click(screen.getByRole('button',{name:'Scan sessions'}))
  expect(await screen.findByText(/Up to date\. Checked/)).toBeVisible()
  await user.click(screen.getByRole('button',{name:'Sessions'}));await user.click(screen.getByRole('button',{name:'Search passages'}))
  await user.selectOptions(screen.getByRole('combobox',{name:'Search scope'}),'sessions')
  await user.type(screen.getByRole('searchbox',{name:'Search notes and sessions'}),'moon')
  expect(await screen.findByRole('button',{name:/Session.*moon evidence/})).toBeVisible()
  await user.keyboard('{ArrowDown}{Enter}')
  expect(await screen.findByText('Source record changed; retained excerpt.')).toBeVisible()
  expect(screen.getByRole('region',{name:'Session source context'})).toHaveTextContent('rollout.jsonl:2')
  const passage = screen.getByRole('region', { name: 'Selected source passage' })
  expect(passage).toHaveFocus()
  for (const key of ['ArrowDown', 'ArrowUp', 'Home', 'End']) {
    expect(fireEvent.keyDown(passage, { key })).toBe(true)
    expect(passage).toHaveFocus()
  }
  await user.keyboard('{Escape}')
  expect(screen.getByRole('searchbox',{name:'Search notes and sessions'})).toHaveFocus()
  expect(native.invoke.mock.calls.some(([command])=>command==='save_note'||command==='put_draft')).toBe(false)
})

test('enable Claude and inspect its retained parent and sidechain metadata through shared search', async () => {
  const hit={id:'claude',source:'source',path:'claude.jsonl',offset:0,length:100,line:4,digest:'hash',session:'sanitized-claude',project:'C:/sanitized/claude',timestamp:'2026-10-05T12:00:00Z',role:'assistant',text:'amber evidence',identity:{harness:'Claude Code',record:'side',parent:'question',branch:'main',sidechain:true}}
  const original=native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async(command:string,args?:Record<string,unknown>)=>{
    if(command==='session_sources')return []
    if(command==='choose_session_source')return {id:'source',root:'C:/sanitized/claude'}
    if(command==='scan_sessions')return {indexed:1,skipped:1,malformed:0,unsupported:1,partial:0,bytes:100,cancelled:false,diagnostics:['Unknown Claude block retained as unsupported'],total:1}
    if(command==='search_sessions')return args?.query==='amber'?[hit]:[]
    if(command==='open_session_context')return {stale:false,warning:'Selected Claude record only; parent/sidechain metadata retained.',messages:[hit]}
    return original(command,args)
  })
  const user=userEvent.setup();renderNotes()
  await user.click(screen.getByRole('button',{name:'Settings'}))
  await user.click(screen.getByRole('button',{name:'Enable Claude source…'}))
  expect(native.invoke).toHaveBeenCalledWith('choose_session_source',{harness:'claude'})
  await user.click(screen.getByRole('button',{name:'Sessions'}));await user.click(screen.getByRole('button',{name:'Search passages'}))
  await user.type(screen.getByRole('searchbox',{name:'Search notes and sessions'}),'amber')
  expect(await screen.findByRole('button',{name:/Session · Claude Code · assistant/})).toBeVisible()
  await user.keyboard('{ArrowDown}{Enter}')
  const context=await screen.findByRole('region',{name:'Selected source passage'})
  expect(context).toHaveFocus()
  expect(context).toHaveTextContent('parent question')
  expect(context).toHaveTextContent('sidechain')
  await user.keyboard('{Escape}')
  expect(screen.getByRole('searchbox',{name:'Search notes and sessions'})).toHaveFocus()
})

test('enable Pi and keyboard-open a bounded parent chain with the selected branch focused', async () => {
  const hit={id:'pi',source:'source',path:'pi.jsonl',offset:120,length:100,line:8,digest:'hash',session:'sanitized-pi',project:'C:/sanitized/pi',timestamp:'2026-10-05T13:00:00Z',role:'assistant',text:'bronze alternate answer',identity:{harness:'Pi',record:'right-answer',parent:'right',branch:'',sidechain:false}}
  const root={...hit,id:'root-hit',text:'bronze root evidence',identity:{...hit.identity,record:'root',parent:''}}
  const original=native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async(command:string,args?:Record<string,unknown>)=>{
    if(command==='session_sources')return []
    if(command==='choose_session_source')return {id:'source',root:'C:/sanitized/pi'}
    if(command==='search_sessions')return args?.query==='bronze'?[hit]:[]
    if(command==='open_session_context')return {stale:false,warning:'Pi archive parent chain to selected entry; other branches excluded.',messages:[root,hit]}
    return original(command,args)
  })
  const user=userEvent.setup();renderNotes()
  await user.click(screen.getByRole('button',{name:'Settings'}))
  await user.click(screen.getByRole('button',{name:'Enable Pi source…'}))
  expect(native.invoke).toHaveBeenCalledWith('choose_session_source',{harness:'pi'})
  await user.click(screen.getByRole('button',{name:'Sessions'}));await user.click(screen.getByRole('button',{name:'Search passages'}))
  await user.type(screen.getByRole('searchbox',{name:'Search notes and sessions'}),'bronze')
  expect(await screen.findByRole('button',{name:/Session · Pi · assistant/})).toBeVisible()
  await user.keyboard('{ArrowDown}{Enter}')
  expect(await screen.findByRole('region',{name:'Selected source passage'})).toHaveFocus()
  expect(screen.getByRole('region',{name:'Session source context'})).toHaveTextContent('bronze root evidence')
  expect(screen.getByRole('region',{name:'Selected source passage'})).toHaveTextContent('parent right')
  await user.keyboard('{Escape}')
  expect(screen.getByRole('searchbox',{name:'Search notes and sessions'})).toHaveFocus()
})

test('a session scan remains cancellable after closing and reopening its pane while notes stay editable', async () => {
  const original=native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async(command:string,args?:Record<string,unknown>)=>{
    if(command==='session_sources')return [{id:'source',root:'C:/sanitized/sessions'}]
    if(command==='search_sessions')return []
    if(command==='scan_sessions')return new Promise(()=>{})
    if(command==='cancel_session_scan')return
    return original(command,args)
  })
  const user=userEvent.setup();renderNotes()
  await user.click(screen.getByRole('button',{name:/Open vault/}));await user.click(await screen.findByRole('button',{name:'Ideas'}));await user.click(screen.getByRole('button',{name:'旅行.MD'}))
  await user.click(screen.getByRole('button',{name:'Settings'}));await user.click(await screen.findByRole('button',{name:'Scan sessions'}))
  expect(screen.queryByRole('textbox',{name:'Markdown editor'})).not.toBeInTheDocument()
  await user.click(screen.getByRole('button',{name:'Notes'}))
  expect(screen.getByRole('textbox',{name:'Markdown editor'})).toHaveAttribute('contenteditable','true')
  await user.click(screen.getByRole('button',{name:'Settings'}))
  await user.click(screen.getByRole('button',{name:'Cancel session scan'}))
  expect(await screen.findByText(/Cancellation acknowledged/)).toBeVisible()
})

test('cancelling during index rebuild does not start a new scan when rebuild finishes', async () => {
  let finish!: () => void
  const rebuilding = new Promise<void>(resolve => { finish = resolve })
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'session_sources') return [{ id: 'source', root: 'C:/sanitized/sessions' }]
    if (command === 'search_sessions') return []
    if (command === 'rebuild_sessions') return rebuilding
    if (command === 'cancel_session_scan') return
    if (command === 'scan_sessions') return new Promise(() => {})
    return original(command, args)
  })
  const user = userEvent.setup(); renderNotes()
  await user.click(screen.getByRole('button', { name: 'Settings' }))
  await user.click(screen.getByText('Index maintenance'))
  await user.click(await screen.findByRole('button', { name: 'Rebuild session index' }))
  await user.click(screen.getByRole('button', { name: 'Cancel session scan' }))
  await act(async () => finish())
  expect(native.invoke.mock.calls.some(([command]) => command === 'scan_sessions')).toBe(false)
  expect(screen.getByRole('button', { name: 'Scan sessions' })).toBeEnabled()
})

test('combined search refreshes an unchanged query after the note index publishes', async () => {
  let indexed = false
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'index_notes') return { root: 'C:/disposable-vault', count: 1, bytes: 40, folders: [], tags: [], diagnostics: [] }
    if (command === 'search_sessions') return []
    if (command === 'search_notes') return indexed && args?.query === 'moon' ? [{ path: 'Moon.md', title: 'Moon', context: 'Newly indexed note' }] : []
    return original(command, args)
  })
  const user = userEvent.setup(); renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(screen.getByRole('button', { name: 'Settings' }))
  await user.click(screen.getByRole('button', { name: 'Sessions' }));await user.click(screen.getByRole('button', { name: 'Search passages' }))
  await user.type(screen.getByRole('searchbox', { name: 'Search notes and sessions' }), 'moon')
  await waitFor(() => expect(native.invoke.mock.calls.some(([c, a]) => c === 'search_notes' && a.query === 'moon')).toBe(true))
  indexed = true
  const published = native.listen.mock.calls.filter(([event]) => event === 'notes-indexed').map(([, handler]) => handler)
  expect(published.length).toBeGreaterThan(0)
  act(() => published.forEach(handler => handler({ payload: { root: 'C:/disposable-vault' } })))
  expect(await screen.findByRole('button', { name: /Newly indexed note/ })).toBeVisible()
})

test('choose a vault and navigate its recursive tree to a keyboard-accessible Markdown editor', async () => {
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  const folder = await screen.findByRole('button', { name: 'Ideas' })
  expect(folder).toHaveAttribute('aria-expanded', 'false')
  folder.focus()
  await user.keyboard('{Enter}')
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  expect(await screen.findByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('# café 🌒')
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Saved'))
})

test.each(['Notes', 'Sessions'])('%s search leaves composing keys to the input method', async workspace => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'index_notes') return { root: 'C:/disposable-vault', count: 1, bytes: 40, folders: [], tags: [], diagnostics: [] }
    if (command === 'search_notes') return [{ path: 'Ideas/旅行.MD', title: '旅行', context: 'Trip notes', tags: [], diagnostics: [] }]
    if (command === 'search_sessions') return []
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  if (workspace === 'Sessions') await user.click(screen.getByRole('button', { name: 'Sessions' }))
  await user.click(screen.getByRole('button', { name: workspace === 'Sessions' ? 'Search passages' : 'Search notes' }))
  const input = screen.getByRole('searchbox')
  await user.type(input, '旅')
  await screen.findByRole('button', { name: /Trip notes/ })
  for (const key of ['Enter', 'Escape', 'ArrowDown', 'ArrowUp', 'Home', 'End']) {
    expect(fireEvent.keyDown(input, { key, isComposing: true })).toBe(true)
    expect(input).toHaveFocus()
  }
  expect(native.invoke).not.toHaveBeenCalledWith('open_note', expect.anything())
  await user.keyboard('{Enter}')
  expect(await screen.findByRole('heading', { name: 'Ideas/旅行.MD' })).toBeVisible()
})

test('search filters and keyboard results open a note with highlighted context and metadata diagnostics', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'index_notes') return { root: 'C:/disposable-vault', count: 1, bytes: 40, folders: ['Ideas'], tags: ['science'], diagnostics: [] }
    if (command === 'search_notes') return [{ path: 'Ideas/旅行.MD', title: '旅行', context: 'A moon research note', tags: ['science'], created: '2026-10-05', diagnostics: ['Invalid YAML field'] }]
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Search notes' }))
  const input = screen.getByRole('searchbox', { name: 'Search notes' })
  await user.type(input, 'moon')
  await screen.findByRole('button', { name: /旅行.*A moon research note/ })
  await user.selectOptions(screen.getByRole('combobox', { name: 'Folder filter' }), 'Ideas')
  await user.selectOptions(screen.getByRole('combobox', { name: 'Tag filter' }), 'science')
  await waitFor(() => expect(native.invoke).toHaveBeenCalledWith('search_notes', expect.objectContaining({ query: 'moon', folder: 'Ideas', tag: 'science' })))
  expect(screen.getByText('moon', { selector: 'mark' })).toBeVisible()
  expect(screen.getByText('2026-10-05')).toBeVisible()
  expect(screen.getByText('Invalid YAML field')).toBeVisible()
  input.focus()
  await user.keyboard('{ArrowDown}{Enter}')
  expect(await screen.findByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('# café 🌒')
  expect(screen.queryByRole('searchbox')).not.toBeInTheDocument()
})

test('a pending note scan leaves the current editor and durable drafts available', async () => {
  let finish!: (value: unknown) => void
  const pending = new Promise(resolve => { finish = resolve })
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation((command: string, args?: Record<string, unknown>) => {
    if (command === 'index_notes') return pending
    if (command === 'search_notes') return Promise.resolve([])
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  await user.click(screen.getByRole('button', { name: 'Search notes' }))
  expect(screen.getByRole('button', { name: 'Cancel scan' })).toBeEnabled()
  const editor = screen.getByRole('textbox', { name: 'Markdown editor' })
  expect(editor).toHaveAttribute('contenteditable', 'true')
  editor.textContent = 'Editing during a scan'
  fireEvent.input(editor, { inputType: 'insertText' })
  await waitFor(() => expect(native.invoke).toHaveBeenCalledWith('put_draft', expect.objectContaining({ text: 'Editing during a scan' })))
  finish({ root: 'C:/disposable-vault', count: 1, bytes: 40, folders: [], tags: [], diagnostics: [] })
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Cancel scan' })).not.toBeInTheDocument())
})

test('typing a new search cannot open a result from the previous query', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation((command: string, args?: Record<string, unknown>) => {
    if (command === 'index_notes') return Promise.resolve({ root: 'C:/disposable-vault', count: 1, bytes: 40, folders: [], tags: [], diagnostics: [] })
    if (command === 'search_notes') return args?.query === 'moon' ? Promise.resolve([{ path: 'Ideas/旅行.MD', title: 'Moon', context: 'Old result', tags: [], created: null, diagnostics: [] }]) : new Promise(() => {})
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Search notes' }))
  const input = screen.getByRole('searchbox', { name: 'Search notes' })
  await user.type(input, 'moon')
  await screen.findByRole('button', { name: /Old result/ })
  await user.clear(input)
  await user.type(input, 'different{Enter}')
  expect(screen.getByRole('searchbox')).toBeVisible()
  expect(native.invoke.mock.calls.filter(([command]) => command === 'open_note')).toHaveLength(0)
})

test('search results freeze while a note is opening so a second transition cannot bypass draft preservation', async () => {
  let finish!: (value: unknown) => void
  const pending = new Promise(resolve => { finish = resolve })
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation((command: string, args?: Record<string, unknown>) => {
    if (command === 'index_notes') return Promise.resolve({ root: 'C:/disposable-vault', count: 2, bytes: 40, folders: [], tags: [], diagnostics: [] })
    if (command === 'search_notes') return Promise.resolve(['First', 'Second'].map(title => ({ path: `${title}.md`, title, context: 'Navigation note', tags: [], created: null, diagnostics: [] })))
    if (command === 'open_note') return pending
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Search notes' }))
  await user.click(await screen.findByRole('button', { name: /First.*Navigation note/ }))
  expect(screen.getByRole('button', { name: /Second.*Navigation note/ })).toBeDisabled()
  finish({ path: 'First.md', text: 'First note', revision: 'original', crlf: false, bom: false, missing: false, draft: null })
  expect(await screen.findByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('First note')
})

test('cancelling a scan keeps its stopped state visible even when a queued progress event arrives', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation((command: string, args?: Record<string, unknown>) => {
    if (command === 'index_notes') return new Promise(() => {})
    if (command === 'search_notes') return Promise.resolve([])
    if (command === 'cancel_note_scan') return Promise.resolve()
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Search notes' }))
  await user.click(screen.getByRole('button', { name: 'Cancel scan' }))
  const progress = native.listen.mock.calls.find(([event]) => event === 'note-scan-progress')![1]
  act(() => progress({ payload: { root: 'C:/disposable-vault', count: 10, total: 100 } }))
  expect(screen.getByText(/Scan cancelled/)).toBeVisible()
})

test('rapid edits write one recovery draft for the latest text after a pause, not one per keystroke', async () => {
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  for (const text of ['a', 'ab', 'abc']) {
    editor.textContent = text
    fireEvent.input(editor, { inputType: 'insertText' })
    await new Promise(resolve => setTimeout(resolve, 40))
  }
  const drafts = () => native.invoke.mock.calls.filter(([command]) => command === 'put_draft').map(([, args]) => (args as { text: string }).text)
  await waitFor(() => expect(drafts()).toContain('abc'))
  expect(drafts()).toEqual(['abc'])
})

test('closing the window saves current edits before exiting instead of leaving a recovery draft', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'save_note') return { path: args!.path, text: args!.text, revision: 'saved', crlf: false, bom: false, missing: false, draft: null }
    return original(command, args)
  })
  appWindow.destroy.mockClear()
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = 'Closing edit'
  fireEvent.input(editor, { inputType: 'insertText' })
  expect(await screen.findByText('Dirty')).toBeVisible()
  act(() => appWindow.requestClose!({ preventDefault: () => {} }))
  await waitFor(() => expect(appWindow.destroy).toHaveBeenCalled())
  const save = native.invoke.mock.calls.findIndex(([command]) => command === 'save_note')
  expect(native.invoke.mock.calls[save]).toEqual(['save_note', { path: 'Ideas/旅行.MD', text: 'Closing edit', revision: 'original' }])
  expect(native.invoke.mock.invocationCallOrder[save]).toBeLessThan(appWindow.destroy.mock.invocationCallOrder[0])
})

test('explicit Save writes edited text and leaves a visible error with the buffer intact when the native write fails', async () => {
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = '# café 🌒\nEdited 日本語'
  fireEvent.input(editor, { inputType: 'insertText' })
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Dirty'))
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'put_draft') return
    if (command === 'save_note') throw { kind: 'io', message: 'File is locked by another application' }
    throw new Error(`Unexpected command: ${command}`)
  })
  await user.click(screen.getByRole('button', { name: 'Save' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('File is locked')
  expect(editor).toHaveTextContent('Edited 日本語')
  expect(screen.getByRole('status')).toHaveTextContent('Error')
})

test('a recovered draft cannot overwrite an external edit until the owner reviews and chooses to replace it', async () => {
  const disk = { path: 'Ideas/旅行.MD', text: 'External edit\n', revision: 'external', crlf: false, bom: false, missing: false, draft: { path: 'Ideas/旅行.MD', text: 'My recovered draft\n', revision: 'original', crlf: false, bom: false } }
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'open_note') return disk
    if (command === 'save_note') { expect(args?.revision).toBe('external'); return { ...disk, text: args?.text, draft: null, revision: 'saved' } }
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', tree: [], drafts: [] }
    return original(command, args)
  })
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  await screen.findByRole('button', { name: 'Restore draft' })
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveAttribute('contenteditable', 'false')
  await user.click(await screen.findByRole('button', { name: 'Restore draft' }))
  expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('My recovered draft')
  expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()
  await user.click(screen.getByText('Review disk version'))
  expect(screen.getByText('External edit')).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Replace disk with my edits' }))
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Saved'))
})

test('switching vaults freezes editing until the current draft is durable', async () => {
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  let release!: () => void
  const pending = new Promise<void>(resolve => { release = resolve })
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation((command: string, args?: Record<string, unknown>) => command === 'put_draft' ? pending : original(command, args))
  editor.textContent = 'Draft before switching'
  fireEvent.input(editor, { inputType: 'insertText' })
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Dirty'))
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  expect(editor).toHaveAttribute('contenteditable', 'false')
  release()
  await screen.findByText('Choose a Markdown note from the sidebar.')
})

test('typing during a disk refresh retains the newest buffer and presents a conflict', async () => {
  const user = userEvent.setup()
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  let release!: (value: unknown) => void
  const diskRead = new Promise(resolve => { release = resolve })
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'refresh_vault') return { root: 'C:/disposable-vault', tree: [], drafts: [] }
    if (command === 'open_note') return diskRead
    return original(command, args)
  })
  await user.click(screen.getByRole('button', { name: 'Refresh vault' }))
  editor.textContent = 'Typed while disk read was pending'
  fireEvent.input(editor, { inputType: 'insertText' })
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Dirty'))
  release({ path: 'Ideas/旅行.MD', text: 'External change', revision: 'external', crlf: false, bom: false, missing: false, draft: null })
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Conflict'))
  expect(editor).toHaveTextContent('Typed while disk read was pending')
})

test('an encryption attribute change locks editing even when the note text stays the same', async () => {
  const user = userEvent.setup()
  const original = native.invoke.getMockImplementation()!
  let encrypted = true
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'refresh_vault') return original('choose_vault', args)
    if (command === 'open_note') return { ...(await original(command, args)), readOnly: encrypted }
    return original(command, args)
  })
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  expect(editor).toHaveAttribute('contenteditable', 'false')
  expect(screen.getByText(/Windows-encrypted/)).toBeVisible()
  expect(screen.getByRole('button', { name: 'Save' })).toBeDisabled()

  encrypted = false
  await user.click(screen.getByRole('button', { name: 'Refresh vault' }))
  await waitFor(() => expect(editor).toHaveAttribute('contenteditable', 'true'))
  expect(native.invoke.mock.calls.filter(([command]) => command === 'put_draft' || command === 'save_note')).toEqual([])
})

test('closing a conflict keeps the buffer until the recovery draft is durable', async () => {
  const user = userEvent.setup()
  const original = native.invoke.getMockImplementation()!
  let changed = false
  let synced = false
  appWindow.destroy.mockClear()
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'open_note' && changed) return { ...(await original(command, args)), text: 'External version', revision: 'external' }
    if (command === 'save_note') { changed = true; throw { kind: 'conflict', message: 'The note changed.' } }
    if (command === 'put_draft' && !synced) throw { kind: 'io', message: 'Could not sync the draft directory.' }
    return original(command, args)
  })
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  editor.textContent = 'Unsaved local version'
  fireEvent.input(editor, { inputType: 'insertText' })
  await waitFor(() => expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled())
  await user.click(screen.getByRole('button', { name: 'Save' }))
  await screen.findByRole('region', { name: 'Disk conflict' })

  act(() => appWindow.requestClose!({ preventDefault: () => {} }))
  expect(await screen.findByRole('button', { name: 'Close without keeping these edits' })).toBeVisible()
  expect(screen.getByRole('alert')).toHaveTextContent('Could not sync the draft directory')
  expect(editor).toHaveTextContent('Unsaved local version')
  expect(appWindow.destroy).not.toHaveBeenCalled()

  synced = true
  act(() => appWindow.requestClose!({ preventDefault: () => {} }))
  await waitFor(() => expect(appWindow.destroy).toHaveBeenCalledOnce())
})

test('folder recovery shows retained bytes and discards only on the owner action', async () => {
  const user = userEvent.setup()
  const original = native.invoke.getMockImplementation()!
  const storage = { bytes: 8 * 1024 * 1024, revisions: 3, limitBytes: 128 * 1024 * 1024, limitRevisions: 512, canDiscard: true }
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'open_note') return { ...(await original(command, args)), recoveryStorage: storage }
    if (command === 'discard_note_revisions') return { ...storage, bytes: 1024 * 1024, revisions: 1 }
    return original(command, args)
  })
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))

  await user.click(await screen.findByText('Folder recovery storage'))
  expect(screen.getByText(/8 MiB used of 128 MiB/)).toBeVisible()
  expect(native.invoke.mock.calls.filter(([command]) => command === 'discard_note_revisions')).toEqual([])
  await user.click(screen.getByRole('button', { name: 'Discard unchanged recovery revisions' }))
  expect(await screen.findByText(/1 MiB used of 128 MiB/)).toBeVisible()
  expect(native.invoke).toHaveBeenCalledWith('discard_note_revisions', { root: 'C:/disposable-vault', path: 'Ideas/旅行.MD' })
})

test('undo resets on external disk revision refresh while normal saves preserve undo history', async () => {
  const user = userEvent.setup()
  const original = native.invoke.getMockImplementation()!
  const mac = /Mac/.test(navigator.platform)
  const undo = (target: HTMLElement) => fireEvent.keyDown(target, { key: 'z', code: 'KeyZ', ctrlKey: !mac, metaKey: mac })
  let diskText = 'Original private text'
  let diskRev = 'rev-1'
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'refresh_vault') return original('choose_vault', args)
    if (command === 'open_note') return { ...(await original(command, args)), text: diskText, revision: diskRev }
    if (command === 'save_note') { diskText = String(args?.text ?? ''); diskRev = 'rev-saved'; return { ...(await original('open_note', args)), text: diskText, revision: diskRev } }
    return original(command, args)
  })
  renderNotes()
  await user.click(screen.getByRole('button', { name: /Open vault/ }))
  await user.click(await screen.findByRole('button', { name: 'Ideas' }))
  await user.click(screen.getByRole('button', { name: '旅行.MD' }))
  const editor = await screen.findByRole('textbox', { name: 'Markdown editor' })
  await act(async () => {
    const view = EditorView.findFromDOM(editor)!
    view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: 'Edited locally' }, userEvent: 'input.type' })
  })
  await waitFor(() => expect(screen.getByRole('button', { name: 'Save' })).toBeEnabled())
  await user.click(screen.getByRole('button', { name: 'Save' }))
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Saved'))

  // Same-revision save still allows undo.
  undo(editor)
  await waitFor(() => expect(editor).toHaveTextContent('Original private text'))
  await user.click(screen.getByRole('button', { name: 'Save' }))
  await waitFor(() => expect(screen.getByRole('status')).toHaveTextContent('Saved'))

  // External revision change refreshes the buffer and clears stale undo history.
  diskText = 'External replacement.'
  diskRev = 'rev-external'
  await user.click(screen.getByRole('button', { name: 'Refresh vault' }))
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Markdown editor' })).toHaveTextContent('External replacement.'))
  const refreshedEditor = screen.getByRole('textbox', { name: 'Markdown editor' })
  undo(refreshedEditor)
  expect(refreshedEditor).toHaveTextContent('External replacement.')
  expect(screen.getByRole('status')).toHaveTextContent('Saved')
})


test('switching tools and session workspaces preserves the unsaved current note',async()=>{
  const user=userEvent.setup();renderNotes()
  await user.click(screen.getByRole('button',{name:'Open vault…'}))
  await user.click(await screen.findByRole('button',{name:'Ideas'}));await user.click(screen.getByRole('button',{name:'旅行.MD'}))
  const editor = await screen.findByRole('textbox',{name:'Markdown editor'})
  editor.textContent = 'Unsaved note survives browsing sessions'
  fireEvent.input(editor, { inputType: 'insertText' })
  await user.click(screen.getByRole('button',{name:'Sessions'}))
  expect(editor).not.toBeVisible()
  await user.click(screen.getByRole('button',{name:'Settings'}))
  await user.click(screen.getByRole('button',{name:'Sessions'}));await user.click(screen.getByRole('button',{name:'Recent handoffs'}))
  await user.click(screen.getByRole('button',{name:'Notes'}))
  expect(screen.getByRole('textbox',{name:'Markdown editor'})).toBe(editor)
  await user.click(screen.getByRole('button',{name:'Search notes'}));expect(screen.getByRole('region',{name:'Note search'})).toBeVisible()
  await user.click(screen.getByRole('button',{name:'Links & backlinks'}));expect(screen.queryByRole('region',{name:'Note search'})).not.toBeInTheDocument()
  expect(screen.getByRole('textbox',{name:'Markdown editor'})).toHaveTextContent('Unsaved note survives browsing sessions')
})



test('the top bar has five places and Settings, and Sessions stays current while its tools are open', async () => {
  const user = userEvent.setup()
  renderNotes()
  const nav = screen.getByRole('navigation', { name: 'Workspaces' })
  expect(within(nav).getAllByRole('button').map(button => button.textContent)).toEqual(['Today', 'Missions', 'Projects', 'Sessions', 'Notes'])
  await user.click(screen.getByRole('button', { name: 'Settings' }))
  expect(screen.getByRole('heading', { name: 'Settings' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Settings' })).toHaveAttribute('aria-current', 'page')
  await user.click(within(nav).getByRole('button', { name: 'Sessions' }))
  await user.click(screen.getByRole('button', { name: 'Search passages' }))
  expect(within(nav).getByRole('button', { name: 'Sessions' })).toHaveAttribute('aria-current', 'page')
  expect(await screen.findByText(/Up to date|Not checked yet|Checking session files/)).toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Back to Sessions' }))
  expect(screen.getByRole('list', { name: 'Session catalog' })).toBeVisible()
})

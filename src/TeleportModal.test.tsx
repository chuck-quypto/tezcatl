import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import { beforeAll, expect, test, vi } from 'vitest'
import { TeleportModal } from './TeleportModal'
import { App } from './App'

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }))
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: () => ({ onCloseRequested: async () => () => {} }) }))

beforeAll(() => {
  // jsdom does not implement the native dialog top layer.
  HTMLDialogElement.prototype.showModal = function () { this.open = true }
  HTMLDialogElement.prototype.close = function () { this.open = false }
})

test('copies the selected packet and records only its handoff metadata', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined)
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } })
  invoke.mockImplementation(async (command, { request }) => {
    if (command === 'record_session_handoff') throw new Error('History is unavailable')
    return {
      session: { id: 'catalog-fixture', sourceTool: 'Claude Code', project: 'example/demo', turnCount: 3 },
      target: request.target,
      prompt: `Resume in ${request.target} for ${request.targetAccountNote ?? 'this account'}: [REDACTED:email]`,
      launchCommand: `cd '/work/demo' && ${request.target}`,
      git: { branch: 'main', head: 'abc1234', modified: ['app.rs'], untracked: [], truncated: false },
      maskedCount: 1, redactionNotice: 'Masked before copying: email address ×1.',
    }
  })
  const close = vi.fn()
  render(<TeleportModal session={{ id: 'fixture', harness: 'Claude Code' }} onClose={close} />)
  expect(await screen.findByDisplayValue(/Resume in claude/)).toBeVisible()
  expect(screen.getByText(/abc1234/)).toHaveTextContent('main')
  expect(screen.getByText(/email address ×1/)).toBeVisible()
  fireEvent.change(screen.getByLabelText('Destination tool'), { target: { value: 'codex' } })
  fireEvent.change(screen.getByLabelText(/Account label/), { target: { value: 'work' } })
  expect(screen.getByRole('button', { name: 'Copy teleport prompt' })).toBeDisabled()
  const prompt = 'Resume in codex for work: [REDACTED:email]'
  expect(await screen.findByDisplayValue(prompt)).toBeVisible()
  expect(invoke).toHaveBeenLastCalledWith('build_session_teleport', {
    request: { sessionId: 'fixture', target: 'codex', targetAccountNote: 'work' },
  })
  const records = () => invoke.mock.calls.filter(([command]) => command === 'record_session_handoff')
  expect(records()).toHaveLength(0)
  fireEvent.click(screen.getByRole('button', { name: 'Copy teleport prompt' }))
  expect(await screen.findByText(/Teleport prompt copied.*Recent handoffs/)).toBeVisible()
  expect(writeText).toHaveBeenLastCalledWith(prompt)
  fireEvent.click(screen.getByRole('button', { name: 'Copy launch command' }))
  expect(await screen.findByText(/Launch command copied.*Recent handoffs/)).toBeVisible()
  expect(writeText).toHaveBeenLastCalledWith("cd '/work/demo' && codex")
  const request = {
    sourceSessionId: 'catalog-fixture', sourceHarness: 'Claude Code', destinationTarget: 'codex',
    missionRepo: 'example/demo', summaryPreview: '3 user turns · main · 1 modified · 0 untracked',
  }
  expect(records()).toEqual(Array(2).fill(['record_session_handoff', { request }]))

  writeText.mockRejectedValueOnce(new Error('Clipboard is unavailable'))
  fireEvent.click(screen.getByRole('button', { name: 'Copy teleport prompt' }))
  expect(await screen.findByText(/Clipboard unavailable/)).toBeVisible()
  expect(records()).toHaveLength(2)
  fireEvent.click(screen.getByRole('button', { name: 'Close' }))
  expect(close).toHaveBeenCalledOnce()
})

test('discards a superseded preview and can refresh after a workspace read fails', async () => {
  let finishOld!: (packet: unknown) => void
  invoke.mockReset().mockReturnValueOnce(new Promise(resolve => { finishOld = resolve }))
    .mockRejectedValueOnce({ message: 'The session changed.' })
    .mockResolvedValueOnce({ prompt: 'Current Pi packet', launchCommand: 'pi', git: null,
      maskedCount: 0, redactionNotice: 'No sensitive patterns detected.' })
  render(<TeleportModal session={{ id: 'live', harness: 'Antigravity' }} onClose={() => {}} />)
  await waitFor(() => expect(invoke).toHaveBeenCalledTimes(1))
  fireEvent.change(screen.getByLabelText('Destination tool'), { target: { value: 'pi' } })
  expect(await screen.findByRole('alert')).toHaveTextContent('The session changed.')
  finishOld({ prompt: 'Obsolete packet', launchCommand: 'agy', git: null, maskedCount: 0 })
  expect(screen.getByRole('button', { name: 'Copy launch command' })).toBeDisabled()
  fireEvent.click(screen.getByRole('button', { name: 'Refresh preview' }))
  expect(await screen.findByDisplayValue('Current Pi packet')).toBeVisible()
  expect(screen.queryByDisplayValue('Obsolete packet')).toBeNull()
  expect(screen.getByText('Git snapshot unavailable')).toBeVisible()
  expect(screen.getByRole('note')).toHaveTextContent('No sensitive patterns detected.')
})

test('waits for fresh workspace state when returning to a previous destination', async () => {
  invoke.mockReset().mockImplementation(async (_command, { request }) => ({
    prompt: `Workspace snapshot for ${request.target}`, launchCommand: request.target,
    maskedCount: 0, redactionNotice: 'No sensitive patterns detected.', git: null,
  }))
  render(<TeleportModal session={{ id: 'live', harness: 'Codex' }} onClose={() => {}} />)
  expect(await screen.findByDisplayValue('Workspace snapshot for codex')).toBeVisible()
  const destination = screen.getByLabelText('Destination tool')
  fireEvent.change(destination, { target: { value: 'pi' } })
  fireEvent.change(destination, { target: { value: 'codex' } })
  expect(screen.getByRole('button', { name: 'Copy teleport prompt' })).toBeDisabled()
  expect(await screen.findByDisplayValue('Workspace snapshot for codex')).toBeVisible()
  expect(invoke).toHaveBeenCalledTimes(2)
})

test('opens the selected Pi session from Today and from its session overview', async () => {
  localStorage.clear()
  const row = {
    id: 'pi-catalog-id', source: 'fixture', path: 'fixture.jsonl', session: 'pi-native-id',
    harness: 'Pi', kind: 'main', title: 'Review the archive', titleOrigin: 'Opening request',
    project: '/work/archive', started: new Date().toISOString(), lastActive: new Date().toISOString(),
    description: 'Review the archive', latestMessage: 'Ready for review', passages: 2,
  }
  invoke.mockReset().mockImplementation(async (command: string) => {
    switch (command) {
      case 'session_sources': return [{ id: 'fixture', root: '/synthetic' }]
      case 'session_catalog': return { sessions: [row], warnings: [] }
      case 'today_view': return { heading: 'Today', start: 0, end: Date.now(), groups: [{
        key: 'archive', name: 'Archive', path: row.project, lastActive: Date.now(),
        sessions: [row], workers: 0, approvals: 0,
      }] }
      case 'refresh_sessions': return { indexed: 0, skipped: 0, bytes: 0, diagnostics: [] }
      case 'session_conversation': return { messages: [], next: null, warning: '' }
      case 'last_session_scan': return null
      case 'build_session_teleport': return {
        prompt: 'Synthetic Pi continuation', launchCommand: 'pi', git: null,
        maskedCount: 0, redactionNotice: 'No sensitive patterns detected.',
      }
      default: return []
    }
  })
  render(<App />)
  async function openAndClose() {
    fireEvent.click(await screen.findByRole('button', { name: 'Move / Teleport…' }))
    expect(await screen.findByDisplayValue('Synthetic Pi continuation')).toBeVisible()
    expect(invoke).toHaveBeenCalledWith('build_session_teleport', {
      request: { sessionId: row.id, target: 'pi', targetAccountNote: null },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(screen.queryByRole('dialog', { name: 'Move session' })).toBeNull()
  }
  await openAndClose()
  fireEvent.click(screen.getByRole('button', { name: 'Read conversation: Review the archive' }))
  expect(await screen.findByRole('region', { name: 'Session overview' })).toBeVisible()
  await openAndClose()
})

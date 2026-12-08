import { beforeEach, expect, test, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ExtractionPanel } from './ExtractionPanel'
import { GenerateHandoff } from './GenerateHandoff'
import { HandoffPanel } from './HandoffPanel'
import { SessionWorkPanel } from './SessionWorkPanel'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

const maskedText = 'Deploy with [REDACTED:github-token] now.'
const passage = { id: 'quote', source: 's', path: 'main.jsonl', line: 2, session: 'chat', role: 'user', text: maskedText }
const source = { catalogId: 'chat', title: 'Chat', project: 'C:/project', throughLine: 2, throughBytes: 10, prefixHash: 'hash', lastTimestamp: 'today', notices: [], messages: [{ evidence: passage, phase: '' }] }

beforeEach(() => {
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'codex_status') return { version: 'codex-cli 0.153.4', model: 'fixture-model' }
    if (command === 'preview_extraction') return { id: 'preview', excerpts: [passage], characters: 40, masking: 'Masked before sending: GitHub token ×1.' }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [source], masking: 'Masked before sending: GitHub token ×3.' }
    if (command === 'preview_development') return { id: 'frozen', purpose: 'development', brief: 'Use API_KEY=[REDACTED:secret-value]', modelPreferences: '', primaryId: 'chat', requestBytes: 10, version: 'development-v1', prompt: '', sources: [source], masking: 'Masked before sending: GitHub token ×1, secret value ×1.' }
    if (command === 'review_insights' || command === 'work_results' || command === 'review_handoffs') return []
    throw Error(command)
  })
})

test('extraction names the kinds of likely secrets it masked', async () => {
  const user = userEvent.setup()
  render(<ExtractionPanel ids={['quote']} />)
  await user.click(screen.getByRole('button', { name: 'Preview extraction' }))
  expect(await screen.findByText(/Masked before sending: GitHub token ×1\. Masks appear as/)).toBeVisible()
})

test('a handoff preview shows the masks across its chats', async () => {
  const user = userEvent.setup()
  render(<GenerateHandoff ids={['chat']} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByText(/Masked before sending: GitHub token ×3\./)).toBeVisible()
})

test('a development preview shows masks in the plan and its chats', async () => {
  const user = userEvent.setup()
  render(<SessionWorkPanel purpose="development" visible candidates={[{ id: 'chat', title: 'Chat', project: 'C:/project', harness: 'Codex', kind: 'main', lastActive: 'today' } as CatalogSession]} />)
  await user.selectOptions(screen.getByLabelText('Add a session'), 'chat')
  await user.type(screen.getByLabelText('Agreed plan'), 'Use the key')
  await user.click(screen.getByRole('button', { name: 'Review input' }))
  expect(await screen.findByText(/Masked before sending: GitHub token ×1, secret value ×1\./)).toBeVisible()
})

test('a manual handoff says which passages were masked, since the note is pasted into an agent', async () => {
  render(<HandoffPanel ids={['quote']} root={null} />)
  expect(await screen.findByText(/Masked before sending: GitHub token ×1\./)).toBeVisible()
})

test('nothing is said when nothing was masked', async () => {
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'codex_status') return { version: 'codex-cli 0.153.4', model: 'fixture-model' }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [source] }
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<GenerateHandoff ids={['chat']} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByRole('button', { name: 'Generate draft' })).toBeVisible()
  expect(screen.queryByText(/Masked before sending/)).toBeNull()
})

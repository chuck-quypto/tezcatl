import { beforeEach, expect, test, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { SummaryPanel } from './SummaryPanel'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

const chat = { id: 'c1', title: 'Parser work', harness: 'Claude Code', kind: 'main', project: 'C:/work/app', lastActive: '2026-10-09T10:05:00Z' } as CatalogSession
const preview = { id: 'p1', purpose: 'summary', primaryId: 'c1', brief: '', modelPreferences: '', version: 'summary-v1', prompt: 'Summarize one coding-agent session', requestBytes: 1200, masking: 'Masked before sending: secret value ×1.',
  sources: [{ catalogId: 'c1', title: 'Parser work', project: 'C:/work/app', throughLine: 3, lastTimestamp: '2026-10-09T10:05:00Z', coverageGaps: 0, notices: [], messages: [] }] }
const result = { id: 'r1', revision: 1, purpose: 'summary', inputId: 'p1', created: '2026-10-09T10:06:00Z', model: 'opus', runner: 'Claude Code', version: 'summary-v1', summary: 'Grammar remains.', notices: [],
  items: [{ title: 'Parser', state: 'pending', ownerEdited: false, original: { title: 'Parser', sections: [] }, evidence: [{ source: { id: 'e1', role: 'user', path: 'c1.jsonl', line: 2 }, quote: 'Build the parser', sessionTitle: 'Parser work' }],
    sections: [{ key: 'did', text: 'Built the tokenizer.' }, { key: 'state', text: 'The grammar is not written.' }, { key: 'next', text: 'Write the grammar.' }] }] }

beforeEach(() => {
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'preview_summary') return preview
    if (command === 'generate_work') return result
    if (command === 'review_work_item') return { ...result, revision: 2, items: [{ ...result.items[0], state: 'rejected' }] }
    if (command === 'claude_status' || command === 'codex_status') return { ready: true, version: 'test', auth: 'test', model: 'opus', compatibility: 'tested' }
    return null
  })
})

test('summarizing a chat reviews its frozen input, generates through the chosen runner and can be rejected', async () => {
  const user = userEvent.setup(); const onDone = vi.fn()
  render(<SummaryPanel chat={chat} visible onDone={onDone} />)
  await user.click(screen.getByRole('button', { name: 'Review input' }))
  expect(native.invoke).toHaveBeenCalledWith('preview_summary', { id: 'c1' })
  expect(await screen.findByText(/secret value ×1/)).toBeInTheDocument()
  await user.click(await screen.findByRole('button', { name: 'Generate summary' }))
  expect(native.invoke).toHaveBeenCalledWith('generate_work', expect.objectContaining({ inputId: 'p1' }))
  expect(await screen.findByText('The grammar is not written.')).toBeInTheDocument()
  expect(screen.getByText(/Claude Code · opus/)).toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Reject summary' }))
  expect(native.invoke).toHaveBeenCalledWith('review_work_item', { id: 'r1', revision: 1, index: 0, stateValue: 'rejected' })
  await user.click(screen.getByRole('button', { name: 'Back to Today' }))
  expect(onDone).toHaveBeenCalled()
})

test('reopening a summarized chat shows its saved summary, which can be rejected or regenerated', async () => {
  const original = native.invoke.getMockImplementation()!
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'session_summaries') return [{ catalogId: 'c1', resultId: 'r1' }]
    if (command === 'work_result') return result
    return original(command, args)
  })
  const user = userEvent.setup()
  render(<SummaryPanel chat={chat} visible onDone={vi.fn()} />)
  expect(await screen.findByText('The grammar is not written.')).toBeInTheDocument()
  expect(native.invoke).toHaveBeenCalledWith('session_summaries', { ids: ['c1'] })
  await user.click(screen.getByRole('button', { name: 'Reject summary' }))
  expect(native.invoke).toHaveBeenCalledWith('review_work_item', { id: 'r1', revision: 1, index: 0, stateValue: 'rejected' })
  expect(await screen.findByText(/Today no longer shows it/)).toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Summarize again' }))
  expect(native.invoke).toHaveBeenCalledWith('preview_summary', { id: 'c1' })
})

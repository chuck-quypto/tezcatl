import { beforeEach, expect, test, vi } from 'vitest'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ExtractionPanel } from './ExtractionPanel'
import { GenerateHandoff } from './GenerateHandoff'
import { SessionWorkPanel } from './SessionWorkPanel'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

const draft = { id: 'generated', revision: 1, title: 'Continue', sections: [], included: [], excerpts: [], created: 'today', export_id: null, generation: null }
let claudeUntested = false

beforeEach(() => {
  claudeUntested = false
  localStorage.clear()
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'codex_status') return { version: 'codex-cli 0.153.4', model: 'configured-codex', notices: [] }
    if (command === 'claude_status') {
      if (claudeUntested) throw { kind: 'untested-runner', message: "Installed 2.1.200 (Claude Code) has not passed Tezcatl's compatibility check: it is older than the tested minimum 2.1.289." }
      return { version: '2.1.289 (Claude Code)', model: 'opus', notices: [] }
    }
    if (command === 'antigravity_status') return { version: '1.5.16', model: 'gemini-4-neon-high', notices: [] }
    if (command === 'accept_claude_version') { claudeUntested = false; return { version: '2.1.200 (Claude Code)', model: 'opus', notices: ['You accepted 2.1.200 (Claude Code) without Tezcatl’s compatibility check.'] } }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [] }
    if (command === 'preview_extraction') return { id: 'preview', excerpts: [], characters: 0 }
    if (command === 'preview_development') return { id: 'frozen', purpose: 'development', brief: 'Plan', modelPreferences: '', primaryId: 'chat', requestBytes: 10, version: 'development-v1', prompt: '', sources: [] }
    if (command === 'generate_handoff') return draft
    if (command === 'extract_insights' || command === 'review_insights' || command === 'work_results') return []
    if (command === 'generate_work') return { id: 'result', revision: 1, purpose: 'development', inputId: 'frozen', created: 'today', model: 'opus', runner: 'Claude Code', version: 'development-v1', summary: 'Done.', items: [], notices: [] }
    throw Error(command)
  })
})

async function reviewHandoff() {
  const user = userEvent.setup()
  const view = render(<GenerateHandoff ids={['chat']} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  await screen.findByText(/codex-cli 0.153.4/)
  return { user, view }
}

test('a handoff can be generated with Claude Code, which then becomes the remembered choice', async () => {
  const { user, view } = await reviewHandoff()
  expect(screen.getByLabelText('Runner')).toHaveValue('codex')
  expect(screen.getByLabelText('Generation model')).toHaveValue('configured-codex')
  await user.selectOptions(screen.getByLabelText('Runner'), 'claude')
  expect(await screen.findByText(/2.1.289 \(Claude Code\) · Claude subscription sign-in/)).toBeVisible()
  expect(screen.getByLabelText('Generation model')).toHaveValue('opus')
  expect(screen.getByText(/signed-in Claude service/)).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Generate draft' }))
  expect(native.invoke).toHaveBeenCalledWith('generate_handoff', { previewId: 'frozen', model: 'opus', runner: 'claude' })
  view.unmount()
  await reviewHandoffWith('claude')
})

test('a handoff can be generated with Antigravity, which then becomes the remembered choice', async () => {
  const { user, view } = await reviewHandoff()
  await user.selectOptions(screen.getByLabelText('Runner'), 'antigravity')
  expect(await screen.findByText(/1\.5\.16 · Google AI sign-in/)).toBeVisible()
  expect(screen.getByLabelText('Generation model')).toHaveValue('gemini-4-neon-high')
  expect(screen.getByText(/signed-in Antigravity service/)).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Generate draft' }))
  expect(native.invoke).toHaveBeenCalledWith('generate_handoff', { previewId: 'frozen', model: 'gemini-4-neon-high', runner: 'antigravity' })
  view.unmount()
  await reviewHandoffWith('antigravity')
})

async function reviewHandoffWith(runner: string) {
  const user = userEvent.setup()
  render(<GenerateHandoff ids={['chat']} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByLabelText('Runner')).toHaveValue(runner)
}

test('each runner offers the last model that worked with it', async () => {
  localStorage.setItem('tezcatl.generationModel', 'gpt-remembered')
  localStorage.setItem('tezcatl.generationModel.claude', 'sonnet')
  const { user } = await reviewHandoff()
  expect(screen.getByLabelText('Generation model')).toHaveValue('gpt-remembered')
  await user.selectOptions(screen.getByLabelText('Runner'), 'claude')
  await screen.findByText(/Claude subscription sign-in/)
  expect(screen.getByLabelText('Generation model')).toHaveValue('sonnet')
  await user.selectOptions(screen.getByLabelText('Runner'), 'codex')
  await screen.findByText(/saved ChatGPT authentication/)
  expect(screen.getByLabelText('Generation model')).toHaveValue('gpt-remembered')
})

test('an untested Claude Code version can be accepted for that exact check', async () => {
  claudeUntested = true
  const { user } = await reviewHandoff()
  await user.selectOptions(screen.getByLabelText('Runner'), 'claude')
  expect(await screen.findByRole('alert')).toHaveTextContent('older than the tested minimum 2.1.289')
  expect(screen.getByRole('button', { name: 'Generate draft' })).toBeDisabled()
  await user.click(screen.getByRole('button', { name: 'Use this Claude Code version anyway' }))
  expect(native.invoke).toHaveBeenCalledWith('accept_claude_version', { seen: expect.stringContaining('2.1.200') })
  expect(await screen.findByText(/You accepted 2.1.200/)).toBeVisible()
  expect(screen.getByRole('button', { name: 'Generate draft' })).toBeEnabled()
})

test('extraction and development send the chosen runner', async () => {
  localStorage.setItem('tezcatl.generationRunner', 'claude')
  const user = userEvent.setup()
  const extraction = render(<ExtractionPanel ids={['evidence']} />)
  await user.click(screen.getByRole('button', { name: 'Preview extraction' }))
  await screen.findByText(/Claude subscription sign-in/)
  await user.click(screen.getByRole('button', { name: 'Extract selected text' }))
  expect(native.invoke).toHaveBeenCalledWith('extract_insights', { ids: ['evidence'], previewId: 'preview', model: 'opus', runner: 'claude' })
  extraction.unmount()
  render(<SessionWorkPanel purpose="development" visible candidates={[{ id: 'chat', title: 'Chat', project: 'C:/project', harness: 'Codex', kind: 'main', lastActive: 'today' } as CatalogSession]} />)
  await user.selectOptions(screen.getByLabelText('Add a session'), 'chat')
  await user.type(screen.getByLabelText('Agreed plan'), 'Plan')
  await user.click(screen.getByRole('button', { name: 'Review input' }))
  await screen.findByText(/Claude subscription sign-in/)
  await user.click(screen.getByRole('button', { name: 'Generate package' }))
  expect(native.invoke).toHaveBeenCalledWith('generate_work', { inputId: 'frozen', model: 'opus', runner: 'claude' })
  expect(await screen.findByText(/Claude Code · opus/)).toBeVisible()
})

test('a model the owner typed survives accepting an untested version', async () => {
  claudeUntested = true
  const { user } = await reviewHandoff()
  await user.selectOptions(screen.getByLabelText('Runner'), 'claude')
  await screen.findByRole('button', { name: 'Use this Claude Code version anyway' })
  await user.clear(screen.getByLabelText('Generation model'))
  await user.type(screen.getByLabelText('Generation model'), 'claude-typed')
  await user.click(screen.getByRole('button', { name: 'Use this Claude Code version anyway' }))
  await screen.findByText(/You accepted 2.1.200/)
  expect(screen.getByLabelText('Generation model')).toHaveValue('claude-typed')
})

test('generation waits for the runner check after reviewing the input again', async () => {
  const { user } = await reviewHandoff()
  expect(screen.getByRole('button', { name: 'Generate draft' })).toBeEnabled()
  let finish!: (value: unknown) => void
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'codex_status') return new Promise(resolve => { finish = resolve })
    if (command === 'preview_handoff_generation') return { id: 'frozen-2', requestBytes: 10, sources: [] }
    throw Error(command)
  })
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByRole('button', { name: 'Generate draft' })).toBeDisabled()
  finish({ version: 'codex-cli 0.153.4', model: 'configured-codex', notices: [] })
  await waitFor(() => expect(screen.getByRole('button', { name: 'Generate draft' })).toBeEnabled())
})

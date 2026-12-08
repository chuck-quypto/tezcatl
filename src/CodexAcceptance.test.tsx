import { beforeEach, expect, test, vi } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ExtractionPanel } from './ExtractionPanel'
import { GenerateHandoff } from './GenerateHandoff'
import { SessionWorkPanel } from './SessionWorkPanel'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

const untested = { kind: 'untested-runner', message: "Installed codex-cli 0.150.0 has not passed Tezcatl's compatibility check: it is older than the tested minimum 0.153.4." }
const accepted = { version: 'codex-cli 0.150.0', model: 'fixture-model', notices: ["You accepted codex-cli 0.150.0 without Tezcatl's compatibility check."] }
let accept = false

beforeEach(() => {
  accept = false
  localStorage.clear()
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'codex_status') { if (accept) return accepted; throw untested }
    if (command === 'accept_codex_version') { accept = true; return accepted }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [] }
    if (command === 'preview_extraction') return { id: 'preview', excerpts: [], characters: 0 }
    if (command === 'preview_lessons') return { id: 'frozen', purpose: 'lessons', brief: '', requestBytes: 10, version: 'lessons-v1', sources: [] }
    if (command === 'review_insights' || command === 'work_results') return []
    throw Error(command)
  })
})

test('an untested Codex version can be accepted from the handoff screen and its notice stays visible', async () => {
  const user = userEvent.setup()
  render(<GenerateHandoff ids={['chat']} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('older than the tested minimum 0.153.4')
  expect(screen.getByRole('button', { name: 'Generate draft' })).toBeDisabled()
  await user.click(screen.getByRole('button', { name: 'Use this Codex version anyway' }))
  expect(native.invoke).toHaveBeenCalledWith('accept_codex_version', { seen: untested.message })
  expect(await screen.findByText(/You accepted codex-cli 0.150.0/)).toBeVisible()
  expect(screen.queryByRole('alert')).toBeNull()
  expect(screen.queryByRole('button', { name: 'Use this Codex version anyway' })).toBeNull()
  expect(screen.getByRole('button', { name: 'Generate draft' })).toBeEnabled()
})

test('other Codex failures offer no acceptance', async () => {
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'codex_status') throw { kind: 'extraction', message: 'Installed codex-cli 0.160.0 lacks command-line options Tezcatl needs to restrict generation: --ignore-rules.' }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [] }
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<GenerateHandoff ids={['chat']} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('--ignore-rules')
  expect(screen.queryByRole('button', { name: 'Use this Codex version anyway' })).toBeNull()
})

test('a run that meets an untested Codex offers acceptance on every generation screen', async () => {
  // Codex is updated between review and run: the run meets the untested version, and so does the recheck.
  let updated = false
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'codex_status') { if (updated) throw untested; return { version: 'codex-cli 0.153.4', model: 'fixture-model', notices: [] } }
    if (command === 'generate_handoff' || command === 'extract_insights' || command === 'generate_work') { updated = true; throw untested }
    if (command === 'accept_codex_version') return accepted
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [] }
    if (command === 'preview_extraction') return { id: 'preview', excerpts: [], characters: 0 }
    if (command === 'preview_development') return { id: 'frozen', purpose: 'development', brief: 'Plan', modelPreferences: '', primaryId: 'first', requestBytes: 10, version: 'development-v1', prompt: '', sources: [] }
    if (command === 'review_insights' || command === 'work_results') return []
    throw Error(command)
  })
  const user = userEvent.setup()
  const handoff = render(<GenerateHandoff ids={['chat']} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  await user.click(await screen.findByRole('button', { name: 'Generate draft' }))
  await user.click(await screen.findByRole('button', { name: 'Use this Codex version anyway' }))
  expect(native.invoke).toHaveBeenLastCalledWith('accept_codex_version', { seen: untested.message })
  expect(await screen.findByText(/You accepted codex-cli 0.150.0/)).toBeVisible()
  handoff.unmount()
  updated = false

  const extraction = render(<ExtractionPanel ids={['evidence']} />)
  await user.click(screen.getByRole('button', { name: 'Preview extraction' }))
  await user.click(await screen.findByRole('button', { name: 'Extract selected text' }))
  expect(await screen.findByRole('button', { name: 'Use this Codex version anyway' })).toBeVisible()
  extraction.unmount()
  updated = false

  const candidates = [{ id: 'first', title: 'first', project: 'C:/project', harness: 'Codex', kind: 'main', lastActive: '2026-10-07' } as CatalogSession]
  render(<SessionWorkPanel purpose="development" visible candidates={candidates} />)
  await user.selectOptions(screen.getByLabelText('Add a session'), 'first')
  await user.type(screen.getByLabelText('Agreed plan'), 'Plan')
  await user.click(screen.getByRole('button', { name: 'Review input' }))
  await user.click(await screen.findByRole('button', { name: 'Generate package' }))
  expect(await screen.findByRole('button', { name: 'Use this Codex version anyway' })).toBeVisible()
})

test('an untested Codex version can be accepted from extraction', async () => {
  const user = userEvent.setup()
  render(<ExtractionPanel ids={['evidence']} />)
  await user.click(screen.getByRole('button', { name: 'Preview extraction' }))
  await user.click(await screen.findByRole('button', { name: 'Use this Codex version anyway' }))
  expect(await screen.findByText(/You accepted codex-cli 0.150.0/)).toBeVisible()
  expect(screen.getByLabelText('Extraction model')).toHaveValue('fixture-model')
  expect(screen.getByRole('button', { name: 'Extract selected text' })).toBeEnabled()
})

test('an untested Codex version can be accepted from lessons', async () => {
  const user = userEvent.setup()
  const candidates = ['first', 'second'].map(id => ({ id, title: id, project: 'C:/project', harness: 'Codex', kind: 'main', lastActive: '2026-10-07' }) as CatalogSession)
  render(<SessionWorkPanel purpose="lessons" visible candidates={candidates} />)
  await user.selectOptions(screen.getByLabelText('Add a session'), 'first')
  await user.selectOptions(screen.getByLabelText('Add a session'), 'second')
  await user.click(screen.getByRole('button', { name: 'Review input' }))
  await user.click(await screen.findByRole('button', { name: 'Use this Codex version anyway' }))
  expect(await screen.findByText(/You accepted codex-cli 0.150.0/)).toBeVisible()
  expect(screen.getByRole('button', { name: 'Find recurring lessons' })).toBeEnabled()
})

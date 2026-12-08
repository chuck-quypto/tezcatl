import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { SessionWorkPanel } from './SessionWorkPanel'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => native)

test('prepare an agreed slice, review frozen input, edit and approve the exact copied package', async () => {
  const sections = ['outcome', 'scope', 'context', 'prompt', 'model', 'acceptance', 'open'].map(key => ({ key, text: `${key} text` }))
  const input = { id: 'frozen', purpose: 'development', brief: 'Implement lessons', modelPreferences: '', primaryId: 'chat', version: 'development-v1', requestBytes: 100, prompt: 'Exact request', sources: [{ catalogId: 'chat', title: 'Current project chat', project: 'C:/project', throughLine: 3, lastTimestamp: '2026-10-07', notices: [], messages: [{ evidence: { id: 'quote', role: 'user', path: 'main.jsonl', line: 2, text: 'Preserve the editor.' }, phase: '' }] }] }
  let result = { id: 'result', revision: 1, purpose: 'development', inputId: 'frozen', model: 'fixture', version: 'development-v1', created: '2026-10-07', summary: 'One package prepared.', notices: [], items: [{ title: 'Lessons slice', sections, original: { title: 'Lessons slice', sections }, state: 'pending', ownerEdited: false, evidence: [{ sessionTitle: 'Current project chat', source: { role: 'user', path: 'main.jsonl', line: 2 }, quote: 'Preserve the editor.' }] }] }
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'work_results') return []
    if (command === 'preview_development' || command === 'work_input') return input
    if (command === 'codex_status') return { model: 'fixture', version: 'fixture-cli' }
    if (command === 'generate_work') return result
    if (command === 'save_work_item') { result = { ...result, revision: 2, items: [{ ...result.items[0], ...(args?.content as object), ownerEdited: true }] }; return result }
    if (command === 'review_work_item') { result = { ...result, revision: 3, items: [{ ...result.items[0], state: 'approved' }] }; return result }
    if (command === 'work_markdown') return '# Exact approved package\n\nRevised outcome'
    throw Error(command)
  })
  const user = userEvent.setup()
  const clipboard = vi.spyOn(navigator.clipboard, 'writeText')
  render(<SessionWorkPanel purpose="development" visible candidates={[{ id: 'chat', title: 'Current project chat', project: 'C:/project', harness: 'Codex', kind: 'main', lastActive: '2026-10-07' } as CatalogSession]} />)
  await user.selectOptions(screen.getByLabelText('Add a session'), 'chat')
  await user.type(screen.getByLabelText('Agreed plan'), 'Implement lessons')
  await user.click(screen.getByRole('button', { name: 'Review input' }))
  expect(await screen.findByText(/signed-in Codex service/)).toBeVisible()
  expect(native.invoke.mock.calls.some(([name]) => name === 'generate_work')).toBe(false)
  await user.click(screen.getByRole('button', { name: 'Generate package' }))
  const outcome = await screen.findByLabelText('Intended outcome')
  await user.clear(outcome)
  await user.type(outcome, 'Revised outcome')
  expect(screen.getByRole('button', { name: 'Approve wording' })).toBeDisabled()
  expect(screen.getByLabelText('Saved results')).toBeDisabled()
  await user.click(screen.getByRole('button', { name: 'Save edits' }))
  await user.click(screen.getByRole('button', { name: 'Approve wording' }))
  expect(await screen.findByLabelText('Approved Markdown')).toHaveValue('# Exact approved package\n\nRevised outcome')
  await user.click(screen.getByRole('button', { name: 'Copy approved package' }))
  expect(clipboard).toHaveBeenCalledWith('# Exact approved package\n\nRevised outcome')
  expect(screen.getByRole('status')).toHaveTextContent('Copied')
})

test('lessons use selected project chats and preserve independent candidate decisions', async () => {
  const sections = ['pattern', 'scope', 'wording', 'destination', 'conflicts'].map(key => ({ key, text: `${key} text` }))
  let result = { id: 'lessons', revision: 1, purpose: 'lessons', inputId: 'frozen', model: 'fixture', version: 'lessons-v1', created: '2026-10-07', summary: 'Two candidates.', notices: [], items: ['Scoped edits', 'Preserve evidence'].map(title => ({ title, sections, original: { title, sections }, state: 'pending', ownerEdited: false, evidence: [] })) }
  const input = { id: 'frozen', purpose: 'lessons', brief: '', requestBytes: 100, version: 'lessons-v1', sources: [] }
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'work_results') return []
    if (command === 'preview_lessons' || command === 'work_input') return input
    if (command === 'codex_status') return { model: 'fixture', version: 'fixture-cli' }
    if (command === 'generate_work' || command === 'work_result') return result
    if (command === 'review_work_item') { result = { ...result, revision: result.revision + 1, items: result.items.map((item, i) => i === args?.index ? { ...item, state: args.stateValue as string } : item) }; return result }
    if (command === 'work_markdown') return '# Preserve evidence\n\nApproved wording and two source passages.'
    throw Error(command)
  })
  const user = userEvent.setup()
  const clipboard = vi.spyOn(navigator.clipboard, 'writeText')
  const candidates = ['first', 'second'].map(id => ({ id, title: id, project: 'C:/project', harness: 'Codex', kind: 'main', lastActive: '2026-10-07' }) as CatalogSession)
  render(<SessionWorkPanel purpose="lessons" visible candidates={candidates} />)
  await user.selectOptions(screen.getByLabelText('Add a session'), 'first')
  expect(screen.getByRole('button', { name: 'Review input' })).toBeDisabled()
  await user.selectOptions(screen.getByLabelText('Add a session'), 'second')
  await user.click(screen.getByRole('button', { name: 'Review input' }))
  expect(native.invoke).toHaveBeenCalledWith('preview_lessons', { ids: ['first', 'second'], focus: '' })
  await user.click(await screen.findByRole('button', { name: 'Find recurring lessons' }))
  await user.click(await screen.findByRole('button', { name: 'Reject candidate' }))
  await user.selectOptions(screen.getByLabelText('Candidate'), '1')
  expect(screen.getByLabelText('Proposed wording')).toHaveValue('wording text')
  await user.click(screen.getByRole('button', { name: 'Approve wording' }))
  await user.click(await screen.findByRole('button', { name: 'Copy approved lesson' }))
  expect(clipboard).toHaveBeenCalledWith('# Preserve evidence\n\nApproved wording and two source passages.')
  expect(result.items.map(item => item.state)).toEqual(['rejected', 'approved'])
})

test('decisions needed can be answered in the package; answers save with the edits and need approval again', async () => {
  const sections = ['outcome', 'scope', 'context', 'prompt', 'model', 'acceptance', 'open'].map(key => ({ key, text: key === 'open' ? '1. Keep SQLite? Recommended: yes.' : `${key} text` }))
  let result = { id: 'result', revision: 1, purpose: 'development', inputId: 'frozen', model: 'fixture', version: 'development-v2', created: '2026-10-11', summary: 'One package.', notices: [], items: [{ title: 'Slice', sections, original: { title: 'Slice', sections }, state: 'approved', ownerEdited: false, answers: '', evidence: [] }] }
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'work_results') return [result]
    if (command === 'work_result') return result
    if (command === 'work_input') return { id: 'frozen', purpose: 'development', brief: 'Plan', modelPreferences: '', primaryId: 'chat', version: 'development-v2', requestBytes: 10, prompt: '', sources: [] }
    if (command === 'work_markdown') return '# Slice'
    if (command === 'save_work_answers') { result = { ...result, revision: result.revision + 1, items: [{ ...result.items[0], answers: args?.answers as string, state: 'pending', ownerEdited: true }] }; return result }
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<SessionWorkPanel purpose="development" visible candidates={[]} />)
  await user.selectOptions(await screen.findByLabelText('Saved results'), 'result')
  expect(await screen.findByLabelText('Decisions needed')).toHaveValue('1. Keep SQLite? Recommended: yes.')
  expect(screen.getByText(/asks you about the rest/)).toBeVisible()
  await user.type(screen.getByLabelText('Your answers (optional)'), '1. Yes.')
  expect(screen.getByRole('button', { name: 'Approve wording' })).toBeDisabled()
  await user.click(screen.getByRole('button', { name: 'Save edits' }))
  expect(native.invoke).toHaveBeenCalledWith('save_work_answers', { id: 'result', revision: 1, index: 0, answers: '1. Yes.' })
  expect(native.invoke.mock.calls.some(([name]) => name === 'save_work_item')).toBe(false)
  expect(await screen.findByText(/Review state: pending/)).toBeVisible()
})

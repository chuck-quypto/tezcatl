import { expect, test, vi } from 'vitest'
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { HandoffPanel } from './HandoffPanel'
import { GenerateHandoff } from './GenerateHandoff'
import type { CatalogSession } from './sessionCatalog'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => ({ invoke: native.invoke }))

test('related chats require explicit selection and stop at five', async () => {
  const onSelection = vi.fn()
  const candidates = Array.from({ length: 6 }, (_, index) => ({ id: `s${index}`, title: `Chat ${index}`, harness: 'Codex', kind: 'main', lastActive: '2026-10-07' }) as CatalogSession)
  const user = userEvent.setup()
  const view = render(<GenerateHandoff ids={['s0']} candidates={candidates} onSelection={onSelection} onDraft={vi.fn()} onBusy={vi.fn()} />)
  await user.selectOptions(screen.getByLabelText('Add a related session'), 's1')
  expect(onSelection).toHaveBeenCalledWith(['s0', 's1'])
  view.rerender(<GenerateHandoff ids={['s0', 's1', 's2', 's3', 's4']} candidates={candidates} onSelection={onSelection} onDraft={vi.fn()} onBusy={vi.fn()} />)
  expect(screen.getByLabelText('Add a related session')).toBeDisabled()
  await user.click(screen.getByRole('button', { name: 'Remove Chat 3' }))
  expect(onSelection).toHaveBeenLastCalledWith(['s0', 's1', 's2', 's4'])
})

test('changing the visible primary chat invalidates the reviewed input', async () => {
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'preview_handoff_generation') return { id: 'frozen-primary', primaryId: 'current', version: 'handoff-v2', requestBytes: 100, sources: [] }
    if (command === 'codex_status') return { version: 'fixture-cli', model: 'fixture-model' }
    throw Error(command)
  })
  const candidates = [{ id: 'current', title: 'Current chat', harness: 'Codex', kind: 'main' }, { id: 'earlier', title: 'Earlier chat', harness: 'Codex', kind: 'main' }] as CatalogSession[]
  const onSelection = vi.fn()
  const props = { candidates, onSelection, onDraft: vi.fn(), onBusy: vi.fn() }
  const user = userEvent.setup()
  const view = render(<GenerateHandoff {...props} ids={['current', 'earlier']} />)
  expect(screen.getByLabelText('Primary session')).toHaveValue('current')
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByRole('button', { name: 'Generate draft' })).toBeEnabled()
  await user.selectOptions(screen.getByLabelText('Primary session'), 'earlier')
  expect(onSelection).toHaveBeenLastCalledWith(['earlier', 'current'])
  view.rerender(<GenerateHandoff {...props} ids={['earlier', 'current']} />)
  expect(screen.queryByRole('button', { name: 'Generate draft' })).not.toBeInTheDocument()
  expect(screen.getByLabelText('Primary session')).toHaveValue('earlier')
})

test('a selected session is reviewed before generation and opens an editable draft without a vault', async () => {
  const passage = { id: 'quote', path: 'main.jsonl', line: 3, role: 'user', text: 'Keep the editor.' }
  const draft = { id: 'generated', revision: 1, title: 'Continue', sections: ['objective', 'state', 'decisions', 'constraints', 'open', 'next'].map(key => ({ key, text: key === 'objective' ? 'Keep the editor.' : '', included: true })), included: ['quote'], excerpts: [passage], created: 'today', export_id: null, generation: { model: 'fixture-model', input_id: 'frozen', version: 'handoff-v1', elapsed_ms: 10, message_count: 1, source_count: 1, notices: [], sections: [{ key: 'objective', assessment: 'supported', explanation: 'Owner constraint.', evidence: [{ id: 'quote', quote: passage.text }] }] } }
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return []
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 300, sources: [{ catalogId: 'session', title: 'Selected chat', project: 'Tezcatl', throughLine: 3, throughBytes: 100, prefixHash: 'hash', lastTimestamp: 'today', notices: ['Tool bodies excluded.'], messages: [{ evidence: passage, phase: '' }] }] }
    if (command === 'codex_status') return { version: 'fixture-cli', model: 'fixture-model' }
    if (command === 'generate_handoff') return draft
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} sessionIds={['session']} root={null} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  expect(await screen.findByText(/Generation sends this selected text to the signed-in Codex service/)).toBeVisible()
  expect(native.invoke.mock.calls.some(([command]) => command === 'generate_handoff')).toBe(false)
  await user.click(screen.getByRole('button', { name: 'Generate draft' }))
  expect(await screen.findByLabelText('Objective')).toHaveValue('Keep the editor.')
  expect(native.invoke).toHaveBeenCalledWith('generate_handoff', { previewId: 'frozen', model: 'fixture-model', runner: 'codex' })
  expect(screen.getByText(/Supported: Owner constraint/)).toBeVisible()
  await user.type(screen.getByLabelText('Objective'), ' Preserve my edit.')
  expect(screen.getByText(/Owner-edited/)).toBeVisible()
  expect(screen.getByRole('button', { name: 'Start a new handoff' })).toBeDisabled()
})

test('a delayed generation for a previous session is retained without replacing the new selection', async () => {
  let finish!: (value: unknown) => void
  const draft = { id: 'older-result', revision: 1, title: 'Older result', sections: [], included: [], excerpts: [], created: 'today', export_id: null }
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return []
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 100, sources: [] }
    if (command === 'codex_status') return { version: 'fixture-cli', model: 'fixture-model' }
    if (command === 'generate_handoff') return new Promise(resolve => { finish = resolve })
    throw Error(command)
  })
  const user = userEvent.setup()
  const view = render(<HandoffPanel ids={[]} sessionIds={['first']} root={null} />)
  await user.click(screen.getByRole('button', { name: 'Review session input' }))
  await user.click(await screen.findByRole('button', { name: 'Generate draft' }))
  expect(screen.getByLabelText('Saved handoffs')).toBeDisabled()
  view.rerender(<HandoffPanel ids={[]} sessionIds={['second']} root={null} />)
  await act(async () => finish(draft))
  expect(screen.getByRole('heading', { name: '1. Review selected sessions' })).toBeVisible()
  expect(screen.getByRole('option', { name: /Older result/ })).toBeInTheDocument()
  expect(screen.queryByLabelText('Objective')).not.toBeInTheDocument()
})

test('an empty handoff explains the first step and takes the owner to source selection without a fake wait state', async () => {
  native.invoke.mockReset()
  native.invoke.mockResolvedValue([])
  const onSources = vi.fn(), onToday = vi.fn()
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} root={null} onSources={onSources} onToday={onToday} />)
  // The simple paths come first; hand-picking passages is the secondary option.
  expect(screen.getByRole('heading', { name: '1. Choose a chat' })).toBeVisible()
  expect(screen.getByText(/choose Continue in a new session/)).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Go to Today' }))
  expect(onToday).toHaveBeenCalledOnce()
  await user.click(screen.getByRole('button', { name: 'Choose passages in Sessions' }))
  expect(onSources).toHaveBeenCalledOnce()
  expect(native.invoke.mock.calls.some(([command]) => command === 'preview_extraction')).toBe(false)
  expect(screen.queryByRole('button', { name: 'Preview handoff sources' })).not.toBeInTheDocument()
})

test('review selected evidence, edit a local handoff and accept only the exact export preview', async () => {
  const passage = { id: 'source', path: 'log.jsonl', line: 2, session: 'fixture', role: 'user', text: 'Keep Markdown authoritative.' }
  const draft = { id: 'draft', revision: 1, title: 'Session handoff', sections: ['objective', 'state', 'decisions', 'constraints', 'open', 'next'].map(key => ({ key, text: '', included: true })), included: ['source'], excerpts: [passage], created: 'today', export_id: null as string | null }
  let rows: unknown[] = []
  const markdown = '# Session handoff\n\n## Objective\n\nContinue the parser work.\n'
  const onNote = vi.fn()
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'review_handoffs') return rows
    if (command === 'preview_extraction') return { id: 'reviewed-source', excerpts: [passage], characters: 28 }
    if (command === 'create_handoff') return draft
    if (command === 'save_handoff') { Object.assign(draft, args?.input, { revision: 2 }); return draft }
    if (command === 'prepare_handoff') {
      draft.export_id = 'export'; draft.revision = 3
      const review = { draft, proposal: { id: 'export', state: 'pending' }, markdown }
      rows = [review]; return review
    }
    if (command === 'preview_adoption') return { id: 7, plan: { path: 'Handoff.md', before: '', after: markdown, sourceWarnings: [], resume: false } }
    if (command === 'apply_adoption') return { proposal: { id: 'export', state: 'adopted', adoption: { root: 'C:/vault', path: 'Handoff.md' } }, note: { path: 'Handoff.md' } }
    throw Error(command)
  })
  const user = userEvent.setup()
  const copy = vi.spyOn(navigator.clipboard, 'writeText')
  render(<HandoffPanel ids={['source']} root="C:/vault" onNote={onNote} />)
  expect(await screen.findByText('Keep Markdown authoritative.')).toBeVisible()
  expect(native.invoke.mock.calls.some(([command]) => command === 'create_handoff')).toBe(false)
  await user.click(screen.getByRole('button', { name: 'Use these passages' }))
  expect(screen.getByRole('heading', { name: '2. Write the handoff' })).toBeVisible()
  // A section with text is included; there is no per-section checkbox.
  expect(screen.queryByRole('checkbox', { name: /^Include (Objective|Current state|Next action)/ })).toBeNull()
  expect(screen.getByRole('button', { name: 'Review handoff' })).toBeDisabled()
  await user.type(await screen.findByLabelText('Objective'), 'Continue the parser work.')
  expect(screen.getByRole('button', { name: 'Review handoff' })).toBeEnabled()
  await user.click(screen.getByText('Quoted source passages (1 of 1 included)'))
  await user.click(screen.getByRole('checkbox', { name: 'Include source log.jsonl:2' }))
  expect(native.invoke.mock.calls.some(([command]) => command === 'codex_status' || command === 'extract_insights')).toBe(false)
  await user.click(screen.getByRole('button', { name: 'Review handoff' }))
  expect(await screen.findByLabelText('Handoff Markdown')).toHaveValue(markdown)
  expect(native.invoke).toHaveBeenCalledWith('prepare_handoff', { id: 'draft', revision: 2 })
  expect(screen.queryByLabelText('Objective')).not.toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Copy handoff' }))
  expect(copy).toHaveBeenCalledWith(markdown)
  expect(screen.getByRole('status')).toHaveTextContent('Copied')
  await user.click(screen.getByText('Save a Markdown file'))
  await user.type(screen.getByLabelText('Handoff destination'), 'Handoff.md')
  await user.click(screen.getByRole('button', { name: 'Review file' }))
  expect(await screen.findByLabelText('Handoff Markdown')).toHaveValue(markdown)
  expect(native.invoke.mock.calls.some(([command]) => command === 'apply_adoption')).toBe(false)
  await user.click(screen.getByRole('button', { name: 'Create Markdown file' }))
  expect(await screen.findByRole('status')).toHaveTextContent('Saved to Handoff.md')
  expect(onNote).not.toHaveBeenCalled()
  await user.click(screen.getByRole('button', { name: 'Open saved handoff' }))
  expect(onNote).toHaveBeenCalledWith('Handoff.md', 'C:/vault')
})

test('a failed stale save keeps local edits until the owner explicitly reloads the saved handoff', async () => {
  const draft = { id: 'stale', revision: 1, title: 'Original handoff', sections: [{ key: 'objective', text: 'Original goal', included: true }], included: [], excerpts: [], created: 'today', export_id: null }
  let review = { draft, proposal: null, markdown: null }
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return [review]
    if (command === 'save_handoff') {
      review = { ...review, draft: { ...draft, revision: 2, title: 'Saved elsewhere' } }
      throw Error('The handoff changed. Reopen its saved draft before continuing.')
    }
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} root={null} />)
  await user.selectOptions(await screen.findByLabelText('Saved handoffs'), await screen.findByRole('option', { name: /Original handoff/ }))
  await user.clear(screen.getByLabelText('Handoff title'))
  await user.type(screen.getByLabelText('Handoff title'), 'My retained edit')
  await user.click(screen.getByRole('button', { name: 'Review handoff' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('handoff changed')
  expect(native.invoke.mock.calls.some(([command]) => command === 'prepare_handoff')).toBe(false)
  expect(screen.getByLabelText('Handoff title')).toHaveValue('My retained edit')
  await user.click(screen.getByText('Reload saved handoff'))
  await user.click(screen.getByRole('button', { name: 'Discard edits and reload' }))
  expect(screen.getByLabelText('Handoff title')).toHaveValue('Saved elsewhere')
})

test('source review follows the visible selection and ignores a late response for previous passages', async () => {
  const passage = { id: 'second', path: 'second.jsonl', line: 2, session: 'fixture', role: 'user', text: 'Current selected evidence.' }
  let resolveOld!: (value: unknown) => void
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string, args?: { ids: string[] }) => {
    if (command === 'review_handoffs') return []
    if (command === 'preview_extraction' && args?.ids[0] === 'first') return new Promise(resolve => { resolveOld = resolve })
    if (command === 'preview_extraction') return { id: 'new', excerpts: [passage], characters: 26 }
    throw Error(command)
  })
  const view = render(<HandoffPanel ids={['first']} root={null} visible={false} />)
  expect(native.invoke.mock.calls.some(([command]) => command === 'preview_extraction')).toBe(false)
  view.rerender(<HandoffPanel ids={['first']} root={null} />)
  expect(screen.getByRole('button', { name: 'Use these passages' })).toBeDisabled()
  view.rerender(<HandoffPanel ids={['second']} root={null} />)
  expect(await screen.findByText(passage.text)).toBeVisible()
  await act(async () => resolveOld({ id: 'old', excerpts: [{ ...passage, id: 'first', text: 'Previous evidence.' }], characters: 18 }))
  expect(screen.queryByText('Previous evidence.')).not.toBeInTheDocument()
  expect(screen.getByRole('button', { name: 'Use these passages' })).toBeEnabled()
})

test('copy works without a vault, offers a keyboard fallback, and back to edit retains the saved content', async () => {
  const draft = { id: 'copy', revision: 3, title: 'Continue here', sections: [{ key: 'objective', text: 'Retain this objective', included: true }], included: [], excerpts: [], created: 'today', export_id: 'export' }
  const markdown = '# Continue here\n\nRetain this objective\n'
  const chooseVault = vi.fn()
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return [{ draft, proposal: { id: 'export', state: 'pending' }, markdown }]
    if (command === 'release_handoff') return { ...draft, revision: 4, export_id: null }
    throw Error(command)
  })
  const user = userEvent.setup()
  vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValueOnce(Error('unavailable'))
  render(<HandoffPanel ids={[]} root={null} onChooseVault={chooseVault} />)
  await user.selectOptions(await screen.findByLabelText('Saved handoffs'), await screen.findByRole('option', { name: /Continue here/ }))
  await user.click(screen.getByRole('button', { name: 'Copy handoff' }))
  expect(screen.getByRole('alert')).toHaveTextContent('press Ctrl+C')
  const output = screen.getByLabelText('Handoff Markdown') as HTMLTextAreaElement
  expect(output).toHaveFocus()
  expect(output.selectionEnd - output.selectionStart).toBe(markdown.length)
  await user.click(screen.getByText('Save a Markdown file'))
  await user.click(screen.getByRole('button', { name: 'Choose vault…' }))
  expect(chooseVault).toHaveBeenCalledOnce()
  await user.click(screen.getByRole('button', { name: 'Back to edit' }))
  expect(await screen.findByLabelText('Objective')).toHaveValue('Retain this objective')
  expect(screen.getByRole('heading', { name: '2. Write the handoff' })).toHaveFocus()
  expect(native.invoke).toHaveBeenCalledWith('release_handoff', { root: null, id: 'copy', revision: 3 })
  expect(native.invoke.mock.calls.some(([command]) => command === 'apply_adoption')).toBe(false)
})

test('opening retained evidence clears the pending message when source context is ready', async () => {
  const passage = { id: 'source', path: 'log.jsonl', line: 2, session: 'fixture', role: 'user', text: 'Retained evidence.' }
  const draft = { id: 'evidence', revision: 1, title: 'Evidence handoff', sections: [], included: ['source'], excerpts: [passage], created: 'today', export_id: null }
  let resolveContext!: (value: unknown) => void
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return [{ draft, proposal: null, markdown: null }]
    if (command === 'open_handoff_evidence') return new Promise(resolve => { resolveContext = resolve })
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} root={null} />)
  await user.selectOptions(await screen.findByLabelText('Saved handoffs'), await screen.findByRole('option', { name: /Evidence handoff/ }))
  await user.click(screen.getByText('Quoted source passages (1 of 1 included)'))
  await user.click(screen.getByRole('button', { name: 'Open handoff evidence 1' }))
  expect(screen.getByRole('status')).toHaveTextContent('Loading source context…')
  await act(async () => resolveContext({ messages: [passage], warning: null }))
  expect(screen.getByRole('region', { name: 'Handoff source context' })).toBeVisible()
  expect(screen.getByRole('status')).toHaveTextContent('Source context loaded.')
  expect(screen.getByRole('region', { name: 'Reviewed handoffs' })).toHaveAttribute('aria-busy', 'false')
})

test('an exported handoff still opens retained evidence for an omitted quote', async () => {
  const passage = { id: 'omitted', path: 'archive.jsonl', line: 9, session: 'fixture', role: 'user', text: 'Omitted quote retained for inspection.' }
  const draft = { id: 'exported', revision: 3, title: 'Exported handoff', sections: [], included: [], excerpts: [passage], created: 'today', export_id: 'export' }
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return [{ draft, proposal: { id: 'export', state: 'adopted', adoption: { root: 'C:/vault', path: 'Handoff.md' } }, markdown: '# Exported handoff\n1 omitted excerpt.\n' }]
    if (command === 'open_handoff_evidence') return { messages: [passage], warning: 'Source changed; retained evidence shown.' }
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} root={null} />)
  await user.selectOptions(await screen.findByLabelText('Saved handoffs'), await screen.findByRole('option', { name: /Exported handoff/ }))
  expect(screen.queryByRole('button', { name: 'Back to edit' })).not.toBeInTheDocument()
  await user.click(screen.getByText('Retained source passages (1)'))
  expect(screen.getByText('Quote omitted from this handoff.')).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Open handoff evidence 1' }))
  expect(await screen.findByText(passage.text)).toBeVisible()
  expect(screen.getByText('Source changed; retained evidence shown.')).toBeVisible()
  expect(screen.getByLabelText('Handoff Markdown')).not.toHaveValue(expect.stringContaining(passage.text))
  expect(native.invoke).toHaveBeenCalledWith('open_handoff_evidence', { id: 'exported', index: 0 })
})

test('a destination change invalidates acceptance and a completed write error refreshes its exported state', async () => {
  const draft = { id: 'retained', revision: 4, title: 'Saved context', sections: [], included: [], excerpts: [], created: 'today', export_id: 'export' }
  let review = { draft, proposal: { id: 'export', state: 'pending', adoption: null as { root: string; path: string } | null }, markdown: '# Saved context\n' }
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'review_handoffs') return [review]
    if (command === 'preview_adoption') return { id: 8, plan: { path: args?.path, before: '', after: review.markdown, sourceWarnings: ['Source changed; review the retained evidence.'], resume: false } }
    if (command === 'apply_adoption') {
      review = { ...review, proposal: { ...review.proposal, state: 'adopted', adoption: { root: 'C:/vault', path: 'Second.md' } } }
      throw Error('The note write completed before the connection failed.')
    }
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} root="C:/vault" />)
  await user.selectOptions(await screen.findByLabelText('Saved handoffs'), await screen.findByRole('option', { name: /Saved context/ }))
  await user.click(screen.getByText('Save a Markdown file'))
  await user.type(screen.getByLabelText('Handoff destination'), 'First.md')
  await user.click(screen.getByRole('button', { name: 'Review file' }))
  expect(await screen.findByText('Source changed; review the retained evidence.')).toBeVisible()
  await user.clear(screen.getByLabelText('Handoff destination'))
  await user.type(screen.getByLabelText('Handoff destination'), 'Second.md')
  expect(screen.queryByRole('button', { name: 'Create Markdown file' })).not.toBeInTheDocument()
  await user.click(screen.getByRole('button', { name: 'Review file' }))
  await user.click(await screen.findByRole('button', { name: 'Create Markdown file' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('note write completed')
  expect(await screen.findByRole('button', { name: 'Open saved handoff' })).toBeVisible()
  expect(screen.queryByRole('button', { name: 'Review file' })).not.toBeInTheDocument()
})

test('a late vault refresh keeps the newly prepared continuation visible and frozen', async () => {
  const draft = { id: 'saved', revision: 2, title: 'Saved handoff', sections: [{ key: 'objective', text: 'Keep this objective', included: true }], included: [], excerpts: [], created: 'today', export_id: null }
  const old = { draft, proposal: null, markdown: null }
  let reads = 0
  let resolveRefresh!: (rows: unknown[]) => void
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') {
      if (++reads === 1) return [old]
      return new Promise(resolve => { resolveRefresh = resolve })
    }
    if (command === 'prepare_handoff') return { draft: { ...draft, revision: 3, export_id: 'export' }, proposal: { id: 'export', state: 'pending' }, markdown: '# Approved snapshot\n' }
    throw Error(command)
  })
  const user = userEvent.setup()
  const view = render(<HandoffPanel ids={[]} root="C:/first" />)
  await user.selectOptions(await screen.findByLabelText('Saved handoffs'), await screen.findByRole('option', { name: /Saved handoff/ }))
  view.rerender(<HandoffPanel ids={[]} root="C:/second" />)
  await user.click(screen.getByRole('button', { name: 'Review handoff' }))
  expect(await screen.findByLabelText('Handoff Markdown')).toHaveValue('# Approved snapshot\n')
  await act(async () => resolveRefresh([old]))
  expect(screen.getByLabelText('Handoff Markdown')).toHaveValue('# Approved snapshot\n')
  expect(screen.queryByLabelText('Objective')).not.toBeInTheDocument()
  expect(screen.getByRole('option', { name: /Saved handoff · prepared/ })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Back to edit' })).toBeVisible()
})

test('an explicit reload discards local edits even if the vault changes while it is pending', async () => {
  const draft = { id: 'saved', revision: 1, title: 'Saved title', sections: [], included: [], excerpts: [], created: 'today', export_id: null }
  const rows = [{ draft, proposal: null, markdown: null }]
  let reads = 0
  let resolveReload!: (rows: unknown[]) => void
  native.invoke.mockImplementation(async (command: string) => {
    if (command !== 'review_handoffs') throw Error(command)
    if (++reads === 2) return new Promise(resolve => { resolveReload = resolve })
    return rows
  })
  const user = userEvent.setup()
  const view = render(<HandoffPanel ids={[]} root="C:/first" />)
  await user.selectOptions(await screen.findByLabelText('Saved handoffs'), await screen.findByRole('option', { name: /Saved title/ }))
  await user.clear(screen.getByLabelText('Handoff title'))
  await user.type(screen.getByLabelText('Handoff title'), 'Discard me')
  await user.click(screen.getByText('Reload saved handoff'))
  await user.click(screen.getByRole('button', { name: 'Discard edits and reload' }))
  view.rerender(<HandoffPanel ids={[]} root="C:/second" />)
  await act(async () => resolveReload(rows))
  expect(screen.getByLabelText('Handoff title')).toHaveValue('Saved title')
  expect(screen.getByRole('status')).toHaveTextContent('Saved handoff reloaded. Unsaved local edits were discarded.')
})

test('continue in a new session writes and prepares a handoff in one step with the last runner and model', async () => {
  localStorage.setItem('tezcatl.generationRunner', 'claude')
  localStorage.setItem('tezcatl.generationModel.claude', 'opus')
  const draft = { id: 'quick', revision: 1, title: 'Continue the parser', sections: [{ key: 'objective', text: 'Finish the parser.', included: true }], included: [], excerpts: [], created: 'today', export_id: null }
  const markdown = '# Continue the parser\n\n## Next action\n\nWrite the grammar.\n'
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'review_handoffs') return []
    if (command === 'claude_status') return { version: '2.1.289', model: 'sonnet' }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [] }
    if (command === 'generate_handoff') return draft
    if (command === 'prepare_handoff') return { draft: { ...draft, revision: 2, export_id: 'export' }, proposal: { id: 'export', state: 'pending' }, markdown }
    throw Error(`${command} ${JSON.stringify(args)}`)
  })
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} sessionIds={['session']} root={null} />)
  expect(screen.getByText(/Claude Code writes a handoff/)).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Continue in a new session' }))
  expect(await screen.findByRole('heading', { name: '3. Review and use' })).toBeVisible()
  expect(screen.getByLabelText('Handoff Markdown')).toHaveValue(markdown)
  expect(native.invoke).toHaveBeenCalledWith('generate_handoff', { previewId: 'frozen', model: 'opus', runner: 'claude' })
  expect(native.invoke).toHaveBeenCalledWith('prepare_handoff', { id: 'quick', revision: 1 })
  expect(screen.getByRole('button', { name: 'Copy handoff' })).toBeEnabled()
  localStorage.clear()
})

test('one-step continue without a remembered or configured model asks for one instead of sending', async () => {
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return []
    if (command === 'codex_status') return { version: 'fixture', model: '' }
    throw Error(command)
  })
  const user = userEvent.setup()
  render(<HandoffPanel ids={[]} sessionIds={['session']} root={null} />)
  await user.click(screen.getByRole('button', { name: 'Continue in a new session' }))
  expect(await screen.findByRole('alert')).toHaveTextContent(/choose a model/i)
  expect(native.invoke.mock.calls.some(([command]) => command === 'preview_handoff_generation')).toBe(false)
})

test('a second continue request while a handoff is being written is not lost silently', async () => {
  let finish!: (value: unknown) => void
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return []
    if (command === 'codex_status') return { version: 'fixture', model: 'gpt-fixture' }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [] }
    if (command === 'generate_handoff') return new Promise(resolve => { finish = resolve })
    if (command === 'prepare_handoff') return { draft: { id: 'first', revision: 2, title: 'First', sections: [], included: [], excerpts: [], created: 'today', export_id: 'export' }, proposal: { id: 'export', state: 'pending' }, markdown: '# First\n' }
    throw Error(command)
  })
  const view = render(<HandoffPanel ids={[]} sessionIds={['first']} root={null} quick={1} />)
  await screen.findByText(/Writing the handoff/)
  view.rerender(<HandoffPanel ids={[]} sessionIds={['second']} root={null} quick={2} />)
  expect(await screen.findByText(/Still writing the last handoff/)).toBeVisible()
  await act(async () => { finish({ id: 'first', revision: 1, title: 'First', sections: [], included: [], excerpts: [], created: 'today', export_id: null }) })
  // The first chat's handoff still arrives, ready to copy.
  expect(await screen.findByLabelText('Handoff Markdown')).toHaveValue('# First\n')
})

test('a continue request from Today starts the one-step handoff on arrival, once', async () => {
  native.invoke.mockReset()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'review_handoffs') return []
    if (command === 'codex_status') return { version: 'fixture', model: 'gpt-fixture' }
    if (command === 'preview_handoff_generation') return { id: 'frozen', requestBytes: 10, sources: [] }
    if (command === 'generate_handoff') return { id: 'quick', revision: 1, title: 'Next', sections: [], included: [], excerpts: [], created: 'today', export_id: null }
    if (command === 'prepare_handoff') return { draft: { id: 'quick', revision: 2, title: 'Next', sections: [], included: [], excerpts: [], created: 'today', export_id: 'export' }, proposal: { id: 'export', state: 'pending' }, markdown: '# Next\n' }
    throw Error(command)
  })
  const view = render(<HandoffPanel ids={[]} sessionIds={['session']} root={null} quick={1} />)
  expect(await screen.findByRole('heading', { name: '3. Review and use' })).toBeVisible()
  expect(screen.queryByText(/choose Start a new handoff/)).toBeNull()
  view.rerender(<HandoffPanel ids={[]} sessionIds={['session']} root={null} quick={1} />)
  await act(async () => { await Promise.resolve() })
  expect(native.invoke.mock.calls.filter(([command]) => command === 'generate_handoff')).toHaveLength(1)
})

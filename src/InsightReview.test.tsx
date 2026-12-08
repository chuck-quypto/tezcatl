import { expect, test, vi, beforeEach } from 'vitest'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ExtractionPanel } from './ExtractionPanel'

const invoke = vi.hoisted(() => vi.fn())
vi.mock('@tauri-apps/api/core', () => ({ invoke }))

beforeEach(() => { invoke.mockReset() })

test('preview a new-note adoption, inspect exact Markdown, and write only on explicit acceptance', async () => {
  const proposal = { id: 'fixture', title: 'Keep notes portable', body: 'Markdown remains authoritative.', category: 'decision', state: 'pending', model: 'fixture-model', run: 'fixture-run', created: '2026-10-05', evidence: [{ quote: 'Markdown files remain authoritative', source: { id: 'source', path: 'sanitized.jsonl', line: 1, session: 'sanitized-session', role: 'user', text: 'Markdown files remain authoritative' } }] }
  invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'review_insights') return [proposal]
    if (command === 'preview_adoption') {
      expect(args).toEqual({ root: 'C:/fixture-vault', id: 'fixture', path: 'Portable.md', append: false })
      return { id: 12, plan: { proposalId: 'fixture', path: 'Portable.md', append: false, before: '', after: '# Keep notes portable\n\nMarkdown remains authoritative.\n', sourceWarnings: [], resume: false } }
    }
    if (command === 'apply_adoption') return { proposal: { ...proposal, state: 'adopted', adoption: { root: 'C:/fixture-vault', path: 'Portable.md' } }, note: { path: 'Portable.md', text: '# Keep notes portable\n', revision: 'written', bom: false, crlf: false, missing: false, draft: null } }
    throw new Error(`Unexpected command: ${command}`)
  })
  const opened = vi.fn(); const user = userEvent.setup()
  render(<ExtractionPanel ids={[]} root="C:/fixture-vault" onNote={opened} />)
  await user.type(await screen.findByRole('textbox', { name: 'Adoption destination' }), 'Portable.md')
  await user.click(screen.getByRole('button', { name: 'Preview adoption' }))
  expect(await screen.findByRole('region', { name: 'Adoption preview' })).toHaveTextContent('# Keep notes portable')
  expect(invoke.mock.calls.some(([command]) => command === 'apply_adoption')).toBe(false)
  expect(screen.getByRole('button', { name: 'Accept into note' })).toHaveFocus()
  await user.keyboard('{Enter}')
  expect(opened).toHaveBeenCalledWith('Portable.md', 'C:/fixture-vault')
  expect(screen.getByRole('textbox', { name: 'Proposal title' })).toBeDisabled()
})

test('edit and reject a retained proposal, then inspect its stale source evidence', async () => {
  let proposal = { id: 'fixture', title: 'Keep notes portable', body: 'Markdown remains authoritative.', category: 'decision', state: 'pending', model: 'fixture-model', run: 'fixture-run', created: '2026-10-05', evidence: [{ quote: 'Markdown files remain authoritative', source: { id: 'source', path: 'sanitized.jsonl', line: 1, session: 'sanitized-session', role: 'user', text: 'Markdown files remain authoritative' } }] }
  invoke.mockImplementation(async (command: string, args?: Record<string, unknown>) => {
    if (command === 'review_insights') return [proposal]
    if (command === 'edit_insight') { proposal = { ...proposal, title: args!.title as string, body: args!.body as string }; return proposal }
    if (command === 'reject_insight') { proposal = { ...proposal, state: 'rejected' }; return proposal }
    if (command === 'open_proposal_evidence') return { stale: true, warning: 'Source changed; retained excerpt.', messages: [{ id: 'source', path: 'sanitized.jsonl', line: 1, role: 'user', text: 'Markdown files remain authoritative' }] }
    throw new Error(`Unexpected command: ${command}`)
  })
  const user = userEvent.setup(); render(<ExtractionPanel ids={[]} />)
  const title = await screen.findByRole('textbox', { name: 'Proposal title' })
  await user.clear(title); await user.type(title, 'Portable Markdown')
  await user.clear(screen.getByRole('textbox', { name: 'Proposal body' }))
  await user.type(screen.getByRole('textbox', { name: 'Proposal body' }), 'Keep local notes authoritative.')
  await user.click(screen.getByRole('button', { name: 'Save proposal edits' }))
  expect(proposal.title).toBe('Portable Markdown')
  expect(proposal.body).toBe('Keep local notes authoritative.')
  await user.click(screen.getByRole('button', { name: 'Reject proposal' }))
  expect(await screen.findByText('Proposal rejected. No note was written.')).toBeVisible()
  expect(screen.getByRole('textbox', { name: 'Proposal title' })).toHaveValue('Portable Markdown')
  expect(screen.getByRole('textbox', { name: 'Proposal title' })).toBeDisabled()
  await user.click(screen.getByRole('button', { name: 'Open evidence sanitized.jsonl:1' }))
  expect(await screen.findByRole('region', { name: 'Proposal source context' })).toHaveTextContent('Source changed; retained excerpt.')
  expect(screen.getByRole('region', { name: 'Proposal source context' })).toHaveFocus()
  expect(screen.getByRole('region', { name: 'Proposal source context' })).toHaveTextContent('Markdown files remain authoritative')
  expect(invoke.mock.calls.some(([command]) => command === 'save_note' || command === 'extract_insights')).toBe(false)
})

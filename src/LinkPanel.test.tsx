import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { LinkPanel } from './LinkPanel'
import type { LinkContext, WikiLink } from './links'

const atlas = { path: 'Maps/Atlas.md', line: null, headingMissing: false }
const link = (label: string, start: number, candidates: WikiLink['candidates']): WikiLink => ({
  label, target: label, heading: null, start, end: start + label.length + 4, line: 1, candidates,
})
const context: LinkContext = {
  outgoing: [
    link('Atlas', 0, [atlas]), link('Unwritten', 12, []),
    link('Map', 30, [atlas, { ...atlas, path: 'Archive/Atlas.md' }]),
    { ...link('Index', 42, [{ ...atlas, headingMissing: true }]), target: 'Atlas', heading: 'Index' },
  ],
  backlinks: [{ path: 'Trip.md', line: 5, label: 'Atlas' }],
  ambiguousBacklinks: [{ path: 'Ideas.md', line: 9, label: 'Map' }],
  diagnostics: ['Skipped a malformed reference'],
}

test('outgoing links explain their resolution and incoming references open the source line', async () => {
  const user = userEvent.setup()
  const props = { context, busy: false, error: '', onLink: vi.fn(), onOpen: vi.fn() }
  const { rerender } = render(<LinkPanel {...props} />)
  expect(screen.getByRole('button', { name: 'Atlas · Maps/Atlas.md' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Unwritten · missing' })).toBeVisible()
  expect(screen.getByRole('button', { name: 'Index · heading not found' })).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Map · ambiguous' }))
  expect(props.onLink).toHaveBeenCalledWith(context.outgoing[2])
  await user.click(screen.getByRole('button', { name: 'Open Trip.md:5' }))
  await user.click(screen.getByRole('button', { name: 'Ideas.md:9 · Map' }))
  expect(props.onOpen.mock.calls).toEqual([['Trip.md', 5], ['Ideas.md', 9]])
  expect(screen.getByText('Skipped a malformed reference')).toBeVisible()
  rerender(<LinkPanel {...props} busy />)
  for (const button of screen.getAllByRole('button')) expect(button).toBeDisabled()
})

test('loading and error states keep stale link actions out of reach', () => {
  const props = { busy: false, onLink: vi.fn(), onOpen: vi.fn() }
  const { rerender } = render(<LinkPanel {...props} context={null} error="" />)
  expect(screen.getByText('Loading links…')).toBeVisible()
  rerender(<LinkPanel {...props} context={context} error="Could not read links" />)
  expect(screen.getByText('Could not read links')).toBeVisible()
  expect(screen.queryByRole('button')).not.toBeInTheDocument()
})

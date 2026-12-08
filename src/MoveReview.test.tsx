import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { MoveReview } from './MoveReview'
import type { ReviewedMove } from './vault'

const review: ReviewedMove = { id: 8, plan: {
  source: 'Old.md', destination: 'Maps/New.md',
  changes: [{ path: 'Guide.md', before: 'See [[Old]]', after: 'See [[Maps/New]]' }],
  ambiguous: [{ path: 'Index.md', line: 12, label: 'Old' }],
} }

test('expanding a change shows the exact edit without applying it', async () => {
  const user = userEvent.setup()
  const props = { review, busy: false, onApply: vi.fn(), onBack: vi.fn(), onClose: vi.fn() }
  render(<MoveReview {...props} />)
  expect(screen.getByText('Old.md → Maps/New.md')).toBeVisible()
  expect(screen.getByText('Index.md:12 · Old')).toBeVisible()
  expect(screen.queryByText('See [[Old]]')).not.toBeInTheDocument()
  await user.click(screen.getByText('Guide.md'))
  expect(await screen.findByText('See [[Old]]')).toBeVisible()
  expect(screen.getByText('See [[Maps/New]]')).toBeVisible()
  expect(props.onApply).not.toHaveBeenCalled()
  await user.click(screen.getByRole('button', { name: 'Apply reviewed move' }))
  expect(props.onApply).toHaveBeenCalledTimes(1)
})

test('a move in progress blocks repeat applies, destination changes and dismissal', async () => {
  const user = userEvent.setup()
  const props = { review, onApply: vi.fn(), onBack: vi.fn(), onClose: vi.fn() }
  const { rerender } = render(<MoveReview {...props} busy />)
  for (const button of screen.getAllByRole('button')) expect(button).toBeDisabled()
  const panel = screen.getByRole('region', { name: 'Review move' })
  fireEvent.keyDown(panel, { key: 'Escape' })
  expect(props.onClose).not.toHaveBeenCalled()
  rerender(<MoveReview {...props} busy={false} />)
  await user.click(screen.getByRole('button', { name: 'Change destination' }))
  expect(props.onBack).toHaveBeenCalledTimes(1)
  await user.keyboard('{Escape}')
  expect(props.onClose).toHaveBeenCalledTimes(1)
  expect(props.onApply).not.toHaveBeenCalled()
})

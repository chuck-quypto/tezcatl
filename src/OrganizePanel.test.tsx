import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { OrganizePanel } from './OrganizePanel'

function controls() {
  return { initialPath: 'Atlas.md', removed: [], busy: false, onSubmit: vi.fn(), onRestore: vi.fn(), onClose: vi.fn() }
}

test('previewing a move requires a destination and sends the edited vault-relative path', async () => {
  const user = userEvent.setup()
  const props = controls()
  render(<OrganizePanel {...props} operation="Rename or move" />)
  const input = screen.getByRole('textbox', { name: 'Vault-relative path' })
  expect(input).toHaveFocus()
  expect(input).toHaveValue('Atlas.md')
  await user.clear(input)
  await user.click(screen.getByRole('button', { name: 'Preview move' }))
  expect(props.onSubmit).not.toHaveBeenCalled()
  await user.type(input, 'Maps/Atlas.md{Enter}')
  expect(props.onSubmit.mock.calls).toEqual([['Maps/Atlas.md']])
})

test('cancelling removal leaves the note alone and confirming targets the original path', async () => {
  const user = userEvent.setup()
  const props = controls()
  render(<OrganizePanel {...props} operation="Remove note" />)
  expect(screen.getByText(/Move Atlas\.md to recoverable vault trash/)).toBeVisible()
  await user.click(screen.getByRole('button', { name: 'Cancel' }))
  expect(props.onClose).toHaveBeenCalledTimes(1)
  expect(props.onSubmit).not.toHaveBeenCalled()
  await user.click(screen.getByRole('button', { name: 'Move to trash' }))
  expect(props.onSubmit.mock.calls).toEqual([['Atlas.md']])
})

test('removed notes distinguish loading from empty and restore the selected revision', async () => {
  const user = userEvent.setup()
  const props = controls()
  const { rerender } = render(<OrganizePanel {...props} operation="Removed notes" busy />)
  expect(screen.getByText('Loading removed notes…')).toBeVisible()
  rerender(<OrganizePanel {...props} operation="Removed notes" />)
  expect(screen.getByText('No removed notes.')).toBeVisible()
  const older = { id: 'first', path: 'Atlas.md', removedAt: 1000, revision: 'r1' }
  const newer = { ...older, id: 'second', removedAt: 9000, revision: 'r2' }
  rerender(<OrganizePanel {...props} operation="Removed notes" removed={[older, newer]} />)
  await user.click(screen.getByRole('button', { name: `Restore Atlas.md · ${new Date(newer.removedAt).toLocaleString()}` }))
  expect(props.onRestore.mock.calls).toEqual([[newer]])
  expect(props.onSubmit).not.toHaveBeenCalled()
})

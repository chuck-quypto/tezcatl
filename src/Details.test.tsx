import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test } from 'vitest'
import { Details, Info } from './Details'

test('technical details stay collapsed until their summary is opened', async () => {
  const user = userEvent.setup()
  const { rerender } = render(<Details>Notes/Sketch.md</Details>)
  const path = screen.getByText('Notes/Sketch.md')
  expect(path).not.toBeVisible()
  await user.click(screen.getByText('Details'))
  expect(path).toBeVisible()
  rerender(<Details summary="Source">Notes/Sketch.md</Details>)
  await user.click(screen.getByText('Source'))
  expect(path).not.toBeVisible()
})

test('the info hint is reachable by keyboard and names its explanation', async () => {
  const user = userEvent.setup()
  render(<Info text="The last scan was interrupted." />)
  await user.tab()
  const hint = screen.getByRole('img', { name: 'The last scan was interrupted.' })
  expect(hint).toHaveFocus()
  expect(hint).toHaveAttribute('title', 'The last scan was interrupted.')
})

import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { ProjectBoard } from './ProjectBoard'
import type { BoardRow, Project } from './projectData'
import { plan } from './test/projectFixtures'

const project = (name: string): Project => ({
  name, url: '', description: '', private: false, archived: false, fork: false, pushedAt: '',
  decision: 'tracked', decided: 1, missing: false,
})
const rows: BoardRow[] = [
  { project: project('sample/atlas'), entry: plan('sample/atlas', 'focus') },
  { project: project('sample/grid'), entry: plan('sample/grid', 'maintain') },
  { project: project('sample/draft'), entry: plan('sample/draft', 'focus', true) },
  { project: project('sample/unplanned') },
]

test('drafts and projects without entries share the unplanned group, even with a suggested tier', async () => {
  const user = userEvent.setup()
  const onOpen = vi.fn()
  const { rerender } = render(<ProjectBoard rows={rows} filter="all" selected="SAMPLE/DRAFT" onOpen={onOpen} />)
  const unplanned = screen.getByRole('group', { name: 'No plan yet' })
  expect(unplanned).toHaveAttribute('open')
  expect(within(unplanned).getAllByRole('button')).toHaveLength(2)
  await user.click(within(unplanned).getByRole('button', { pressed: true }))
  expect(onOpen).toHaveBeenCalledWith('sample/draft', expect.any(HTMLButtonElement))
  expect(screen.getByRole('group', { name: 'Maintain' })).not.toHaveAttribute('open')
  rerender(<ProjectBoard rows={rows} filter="focus" selected="sample/atlas" onOpen={onOpen} />)
  expect(screen.queryByRole('group', { name: 'No plan yet' })).not.toBeInTheDocument()
  const cards = within(screen.getByRole('region', { name: 'Focus' })).getAllByRole('button')
  expect(cards).toHaveLength(1)
  expect(cards[0]).toHaveTextContent('sample/atlas')
  expect(cards[0]).toHaveAttribute('aria-pressed', 'true')
})

test('filtering to a quiet tier expands it even when the selected project is elsewhere', async () => {
  const user = userEvent.setup()
  const onOpen = vi.fn()
  render(<ProjectBoard rows={rows} filter="maintain" selected="sample/atlas" onOpen={onOpen} />)
  const group = screen.getByRole('group', { name: 'Maintain' })
  expect(group).toHaveAttribute('open')
  const line = within(group).getByRole('button', { pressed: false })
  expect(line).toHaveTextContent('No changes found')
  await user.click(line)
  expect(onOpen).toHaveBeenCalledWith('sample/grid', expect.any(HTMLButtonElement))
})

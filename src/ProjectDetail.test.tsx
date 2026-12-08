import { useState } from 'react'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { ProjectDetail } from './ProjectDetail'
import { useProjectData, type DetailTab } from './projectData'
import { emptyOverview, plan } from './test/projectFixtures'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => native)

const repo = 'sample/atlas'
const overview = { ...emptyOverview, entries: [plan(repo, 'active')] }

function Detail({ initialTab }: { initialTab: DetailTab }) {
  const [tab, onTab] = useState(initialTab)
  const data = useProjectData(false)
  return <ProjectDetail repo={repo} tab={tab} data={{ ...data, overview }} onTab={onTab} onClose={vi.fn()} />
}

test('arrow keys wrap between detail tabs and Home returns to the overview', async () => {
  const user = userEvent.setup()
  render(<Detail initialTab="overview" />)
  await user.click(screen.getByRole('tab', { name: 'Overview' }))
  await user.keyboard('{ArrowLeft}')
  expect(screen.getByRole('tab', { name: 'Activity', selected: true })).toHaveFocus()
  expect(screen.getByRole('tabpanel', { name: 'Activity' })).toHaveTextContent('No sessions on this project yet.')
  await user.keyboard('{Home}')
  expect(screen.getByRole('tab', { name: 'Overview', selected: true })).toHaveFocus()
  expect(screen.getByRole('tabpanel', { name: 'Overview' })).toHaveTextContent('Publish a map')
})

test('a failed plan save keeps the decision for retry and only sends edited fields', async () => {
  const user = userEvent.setup()
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'set_charters') return null
    if (command === 'project_portfolio') return { tracked: [], ignored: [], new: [], lastScan: null, lastSuccess: null }
    throw Error(command)
  }).mockRejectedValueOnce(new Error('Save failed'))
  render(<Detail initialTab="plan" />)
  const save = screen.getByRole('button', { name: 'Save plan' })
  expect(save).toBeDisabled()
  const decision = screen.getByRole('textbox', { name: 'Record a decision' })
  await user.type(decision, 'Start at the coast')
  await user.type(screen.getByRole('textbox', { name: 'Open questions (one per line)' }), ' North? {Enter}{Enter}South?')
  await user.click(save)
  expect(decision).toHaveValue('Start at the coast')
  expect(save).toBeEnabled()
  await user.click(save)
  await waitFor(() => expect(decision).toHaveValue(''))
  expect(save).toBeDisabled()
  const expected = ['set_charters', { changes: [[repo, { decision: 'Start at the coast', questions: ['North?', 'South?'] }]] }]
  expect(native.invoke.mock.calls.filter(([command]) => command === 'set_charters')).toEqual([expected, expected])
})

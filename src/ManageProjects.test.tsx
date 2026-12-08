import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, expect, test, vi } from 'vitest'
import { ManageProjects } from './ManageProjects'
import { useProjectData, type Entry } from './projectData'
import { emptyOverview, plan } from './test/projectFixtures'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => native)

beforeEach(() => {
  native.invoke.mockReset().mockImplementation(async (command: string) => {
    if (command === 'project_portfolio') return { tracked: [], ignored: [], new: [], lastScan: null, lastSuccess: null }
    if (command === 'set_charters' || command === 'add_project') return null
    throw Error(command)
  })
})

function Manage({ entries = [] }: { entries?: Entry[] }) {
  const data = useProjectData(false)
  return <ManageProjects data={{ ...data, overview: { ...emptyOverview, entries } }} onBack={vi.fn()} />
}

test('confirm all sends the edited draft tiers and omits a blank goal', async () => {
  const user = userEvent.setup()
  render(<Manage entries={[plan('sample/atlas', 'active', true), plan('sample/grid', 'parked', true), plan('sample/kept', 'focus')]} />)
  await user.selectOptions(screen.getByLabelText('Tier for sample/atlas'), 'maintain')
  await user.clear(screen.getByLabelText('Goal for sample/grid'))
  expect(native.invoke).not.toHaveBeenCalled()
  await user.click(screen.getByRole('button', { name: 'Confirm all 2' }))
  expect(native.invoke).toHaveBeenCalledWith('set_charters', { changes: [
    ['sample/atlas', { tier: 'maintain', goal: 'Publish a map' }],
    ['sample/grid', { tier: 'parked' }],
  ] })
})

test('a failed add keeps the repository name for retry and a successful add clears it', async () => {
  const user = userEvent.setup()
  native.invoke.mockRejectedValueOnce(new Error('Repository unavailable'))
  render(<Manage />)
  const input = screen.getByRole('textbox', { name: 'Track another repository' })
  const add = screen.getByRole('button', { name: 'Add' })
  await user.type(input, '   ')
  expect(add).toBeDisabled()
  await user.type(input, 'sample/atlas ')
  await user.click(add)
  expect(input).toHaveValue('   sample/atlas ')
  expect(add).toBeEnabled()
  await user.click(add)
  await waitFor(() => expect(input).toHaveValue(''))
  expect(native.invoke.mock.calls.filter(([name]) => name === 'add_project')).toEqual([
    ['add_project', { name: 'sample/atlas' }], ['add_project', { name: 'sample/atlas' }],
  ])
})

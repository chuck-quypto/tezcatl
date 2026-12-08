import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { NeedsYou } from './NeedsYou'
import { useProjectData, type ProjectData } from './projectData'
import { emptyOverview } from './test/projectFixtures'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => native)

function Queue({ state, onOpen = vi.fn() }: { state: Partial<ProjectData>; onOpen?: (repo: string) => void }) {
  const data = useProjectData(false)
  return <NeedsYou data={{ ...data, ...state }} onOpen={onOpen} onManage={vi.fn()} />
}

test('the empty queue distinguishes checking, a failed check, and confirmed no work', () => {
  const { rerender } = render(<Queue state={{}} />)
  expect(screen.getByText('Checking what needs you…')).toBeVisible()
  rerender(<Queue state={{ error: 'Could not read plans' }} />)
  expect(screen.getByText('What needs you could not be checked.')).toBeVisible()
  expect(screen.queryByText('Nothing needs you right now.')).not.toBeInTheDocument()
  rerender(<Queue state={{ overview: emptyOverview }} />)
  expect(screen.getByText('Nothing needs you right now.')).toBeVisible()
})

test('a proposal appears only once and can be reviewed while a decision is busy', async () => {
  const user = userEvent.setup()
  const onOpen = vi.fn()
  const repo = 'sample/atlas'
  const overview = { ...emptyOverview,
    asks: [{ repo, kind: 'proposal', question: 'Adopt this goal?', options: [], recommended: '', why: '', proposal: 7, planRevisions: {} }],
    proposals: [{ id: 7, repo, change: { goal: 'Map the coast' }, reason: 'New survey', quote: 'the coast first', created: 1 }],
  }
  native.invoke.mockImplementation(async (command: string) => {
    if (command === 'decide_charter_proposal') return null
    if (command === 'project_portfolio') return { tracked: [], new: [], ignored: [], lastScan: null, lastSuccess: null }
    throw Error(command)
  })
  const { rerender } = render(<Queue state={{ overview, busy: true }} onOpen={onOpen} />)
  expect(screen.getAllByRole('listitem')).toHaveLength(1)
  expect(screen.getByText(/goal → Map the coast/)).toBeVisible()
  const reject = screen.getByRole('button', { name: 'Reject' })
  expect(reject).toBeDisabled()
  expect(screen.getByRole('button', { name: 'Accept' })).toBeDisabled()
  await user.click(screen.getByTitle(repo))
  expect(onOpen).toHaveBeenCalledWith(repo, expect.any(HTMLButtonElement))
  expect(native.invoke).not.toHaveBeenCalled()
  rerender(<Queue state={{ overview }} onOpen={onOpen} />)
  await user.click(reject)
  expect(native.invoke).toHaveBeenCalledWith('decide_charter_proposal', { id: 7, accept: false })
})

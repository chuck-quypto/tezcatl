import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { expect, test, vi } from 'vitest'
import { MoreMenu } from './MoreMenu'

test('Escape dismisses the menu and returns focus to its trigger', async () => {
  const user = userEvent.setup()
  const choose = vi.fn()
  render(<MoreMenu label="Note actions"><button onClick={choose}>Rename</button></MoreMenu>)
  const trigger = screen.getByRole('button', { name: 'Note actions', expanded: false })
  await user.tab()
  await user.keyboard('{Enter}{Tab}')
  expect(screen.getByRole('button', { name: 'Rename' })).toHaveFocus()
  await user.keyboard('{Escape}')
  expect(screen.queryByRole('group', { name: 'Note actions' })).not.toBeInTheDocument()
  expect(trigger).toHaveFocus()
  expect(choose).not.toHaveBeenCalled()
})

test('outside clicks dismiss without choosing and nested button content activates the choice', async () => {
  const user = userEvent.setup()
  const choose = vi.fn()
  render(<><MoreMenu label="Note actions"><button onClick={choose}><span>Rename</span></button></MoreMenu><button>Outside</button></>)
  const trigger = screen.getByRole('button', { name: 'Note actions' })
  await user.click(trigger)
  await user.click(screen.getByRole('button', { name: 'Outside' }))
  expect(trigger).toHaveAttribute('aria-expanded', 'false')
  expect(choose).not.toHaveBeenCalled()
  await user.click(trigger)
  await user.click(screen.getByText('Rename'))
  expect(choose).toHaveBeenCalledTimes(1)
  expect(screen.queryByRole('group')).not.toBeInTheDocument()
})

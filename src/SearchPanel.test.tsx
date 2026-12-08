import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, expect, test, vi } from 'vitest'
import { SearchPanel } from './SearchPanel'

const native = vi.hoisted(() => ({ invoke: vi.fn() }))
vi.mock('@tauri-apps/api/core', () => native)
vi.mock('@tauri-apps/api/event', () => ({ listen: async () => () => {} }))

const root = 'C:/fixture-vault'
const report = { root, count: 2, bytes: 80, folders: ['Maps'], tags: ['survey'], diagnostics: [] }
const coast = { path: 'Maps/Coast.md', title: 'Coast', context: 'Scale 1.5', tags: ['survey'], created: null, diagnostics: [] }
const props = { root, visible: true, busy: false, buffer: null, onOpen: vi.fn(), onClose: vi.fn() }

beforeEach(() => {
  vi.clearAllMocks()
  native.invoke.mockReset().mockImplementation(async (command: string) => {
    if (command === 'index_notes') return report
    if (command === 'search_notes') return []
    throw Error(command)
  })
})

test('search sends the current buffer and filters, and highlights punctuation literally', async () => {
  const user = userEvent.setup()
  const buffer = { path: coast.path, text: 'Scale 1.5 or 1x5?' }
  native.invoke.mockImplementation(async (command: string, args) => {
    if (command === 'index_notes') return report
    if (command === 'search_notes') return args.query === '1.5' && args.folder === 'Maps' && args.tag === 'survey'
      ? [{ ...coast, context: buffer.text }] : []
    throw Error(command)
  })
  render(<SearchPanel {...props} buffer={buffer} />)
  const input = screen.getByRole('searchbox', { name: 'Search notes' })
  expect(input).toHaveFocus()
  await user.type(input, '1.5')
  await user.selectOptions(screen.getByLabelText('Folder filter'), 'Maps')
  await user.selectOptions(screen.getByLabelText('Tag filter'), 'survey')
  await screen.findByRole('button', { name: /Maps\/Coast.md/ })
  expect(native.invoke).toHaveBeenCalledWith('search_notes', { root, query: '1.5', folder: 'Maps', tag: 'survey', buffer })
  expect(screen.getByText('1.5', { selector: 'mark' })).toBeVisible()
  expect(screen.queryByText('1x5', { selector: 'mark' })).not.toBeInTheDocument()
  await user.click(input)
  await user.keyboard('{Enter}{Escape}')
  expect(props.onOpen.mock.calls).toEqual([[coast.path]])
  expect(props.onClose).toHaveBeenCalledTimes(1)
})

test('an older search finishing last cannot replace or open over the current result', async () => {
  const user = userEvent.setup()
  let finish!: (hits: typeof coast[]) => void
  const pending = new Promise<typeof coast[]>(resolve => { finish = resolve })
  native.invoke.mockImplementation(async (command: string, args) => {
    if (command === 'index_notes') return report
    if (command === 'search_notes') {
      if (args.query === 'ridge') return pending
      return args.query === 'coast' ? [coast] : []
    }
    throw Error(command)
  })
  render(<SearchPanel {...props} />)
  const input = screen.getByRole('searchbox', { name: 'Search notes' })
  await user.type(input, 'ridge')
  await waitFor(() => expect(native.invoke).toHaveBeenCalledWith('search_notes', expect.objectContaining({ query: 'ridge' })))
  await user.clear(input)
  await user.type(input, 'coast')
  const current = await screen.findByRole('button', { name: /Maps\/Coast.md/ })
  await act(async () => finish([{ ...coast, title: 'Ridge', path: 'Ridge.md' }]))
  expect(current).toBeVisible()
  expect(screen.queryByText('Ridge.md')).not.toBeInTheDocument()
  await user.keyboard('{Enter}')
  expect(props.onOpen.mock.calls).toEqual([[coast.path]])
})

test('rescan recovers from an index failure and reports the empty search result', async () => {
  const user = userEvent.setup()
  native.invoke.mockRejectedValueOnce(new Error('Index unavailable'))
  render(<SearchPanel {...props} />)
  expect(await screen.findByRole('alert')).toHaveTextContent('Index unavailable')
  await user.click(screen.getByRole('button', { name: 'Rescan notes' }))
  expect(await screen.findByText(/2 notes indexed/)).toBeVisible()
  expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  expect(await screen.findByText(/No matching notes/)).toBeVisible()
})

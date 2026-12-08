import { expect, test } from 'vitest'
import { canGenerate, harnessName, hasActivity, sourceGroups, type CatalogSession } from './sessionCatalog'

test('Codex day folders under one sessions folder show as one source', () => {
  const groups = sourceGroups([
    { id: 'a', root: '\\\\?\\C:\\Users\\me\\.codex\\sessions\\2026\\10\\01' },
    { id: 'b', root: 'C:\\Users\\me\\.claude\\projects' },
    { id: 'c', root: 'C:\\Users\\me\\.codex\\sessions\\2026\\10\\02' },
  ])
  expect(groups).toEqual([
    { label: 'Codex · C:\\Users\\me\\.codex\\sessions · new days added automatically', ids: ['a', 'c'], days: 2 },
    { label: 'C:\\Users\\me\\.claude\\projects', ids: ['b'], days: 0 },
  ])
})

test('Antigravity main chats support activity, generation input, and friendly source names', () => {
  const main = { harness: 'Antigravity', kind: 'main' } as CatalogSession
  const worker = { harness: 'Antigravity', kind: 'worker' } as CatalogSession
  expect(hasActivity(main)).toBe(true)
  expect(canGenerate(main)).toBe(true)
  expect(hasActivity(worker)).toBe(false)
  expect(canGenerate(worker)).toBe(false)
  expect(harnessName('antigravity')).toBe('Antigravity')
  expect(harnessName('antigravity-app')).toBe('Antigravity App')
  expect(harnessName('antigravity-ide')).toBe('Antigravity IDE')
})

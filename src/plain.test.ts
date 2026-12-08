import { expect, test } from 'vitest'
import { daysAgo, friendlyError, label, rememberOwner, repoLabel, shortTask, when } from './plain'

const now = new Date(2026, 9, 15, 15, 10)
const at = (day: number, hour: number, minute = 0) => new Date(2026, 9, day, hour, minute)

test('times read as people say them, never as ISO or UTC stamps', () => {
  expect(when(new Date(now.getTime() - 20_000), now)).toBe('just now')
  expect(when(new Date(now.getTime() - 5 * 60_000), now)).toBe('5 min ago')
  expect(when(at(15, 9, 5), now)).toMatch(/^9:05\sAM$/)
  expect(when(at(14, 9, 49), now)).toMatch(/^yesterday 9:49\sAM$/)
  expect(when(at(12, 9, 49), now)).toMatch(/^Mon 9:49\sAM$/)
  expect(when(at(2, 9, 49), now)).toBe('Oct 2')
  expect(when('2026-10-15T19:10:21+00:00', now)).not.toMatch(/T|\+00/)
  expect(when('', now)).toBe('')
  expect(daysAgo(at(12, 9), now)).toBe('3 days ago')
  expect(daysAgo(at(15, 1), now)).toBe('today')
})

test('names, labels and errors are plain words', () => {
  rememberOwner(['me/tezcatl', 'me/notes', 'someone/tool'])
  expect(repoLabel('me/tezcatl')).toBe('tezcatl')
  expect(repoLabel('Me/notes')).toBe('notes')
  expect(repoLabel('someone/tool')).toBe('someone/tool')
  expect(label('only-when-blocked')).toBe('only when blocked')
  expect(label('CHANGES_REQUESTED')).toBe('Changes requested')
  expect(label('worker')).toBe('Background run')
  expect(friendlyError({ message: 'locking protocol' })).toMatch(/^Tezcatl couldn't read its database because another Tezcatl process was using it/)
  expect(friendlyError('GitHub is rate limited')).toBe('GitHub is rate limited')
  expect(shortTask('The importer (step 5 of the plan) is built. Steps 0 to 4 are merged and installed, and the owner confirmed all 20 records.')).toBe('The importer (step 5 of the plan) is built.')
})

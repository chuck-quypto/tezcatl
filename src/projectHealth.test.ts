import { expect, test } from 'vitest'
import { groupHealth } from './projectHealth'

const unfoldered = { name: 'other/atlas', folders: [], health: { word: 'Parked', tone: 'grey' as const } }
const tracked = { name: 'team/Atlas', folders: ['c:/work/atlas'], health: { word: 'Moving', tone: 'green' as const } }

test('a matching folder wins over an earlier project with the same name', () => {
  expect(groupHealth([unfoldered, tracked], { name: 'Atlas', path: 'C:\\Work\\Atlas\\' }))
    .toEqual({ project: 'team/Atlas', word: 'Moving', tone: 'green' })
})

test('a project without known folders can match the group name regardless of case', () => {
  expect(groupHealth([unfoldered], { name: 'ATLAS', path: '' }))
    .toEqual({ project: 'other/atlas', word: 'Parked', tone: 'grey' })
})

test('a matching name cannot assign health when the known project folder differs', () => {
  expect(groupHealth([tracked], { name: 'Atlas', path: 'D:/forks/atlas' })).toBeNull()
})

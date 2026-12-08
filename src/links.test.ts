import { expect, test } from 'vitest'
import { rebaseLinks, type WikiLink } from './links'

const link = (start: number, end: number): WikiLink => ({ target: 'Moon', heading: null, label: 'Moon', start, end, line: 1, candidates: [] })

test.each([
  ['an edit before a link shifts it', 'A [[Moon]] B', 'AA [[Moon]] B', [[3, 11]]],
  ['an edit after a link keeps its offsets', 'A [[Moon]] B', 'A [[Moon]] BB', [[2, 10]]],
  ['an edit inside a link drops it until the next lookup', 'A [[Moon]] B', 'A [[Moo]] B', []],
  ['an unchanged buffer keeps every link', 'A [[Moon]] B', 'A [[Moon]] B', [[2, 10]]],
])('%s', (_name, basis, text, expected) => {
  expect(rebaseLinks([link(2, 10)], basis, text).map(value => [value.start, value.end])).toEqual(expected)
})

test('inserting an emoji between adjacent links preserves both targets at their new offsets', () => {
  const left = link(0, 8)
  const right = { ...link(8, 15), target: 'Sun', label: 'Sun', candidates: [{ path: 'Sun.md', line: null, headingMissing: false }] }
  expect(rebaseLinks([left, right], '[[Moon]][[Sun]]', '[[Moon]]🌙[[Sun]]')).toEqual([
    left, { ...right, start: 10, end: 17 },
  ])
})

test('deleting a whole link retains links on both sides and shifts the later link back', () => {
  const basis = '[[A]] before [[B]] after [[C]]'
  const text = '[[A]] before  after [[C]]'
  const links = ['A', 'B', 'C'].map(target => {
    const start = basis.indexOf(`[[${target}]]`)
    return { ...link(start, start + 5), target, label: target }
  })
  expect(rebaseLinks(links, basis, text)).toEqual([
    links[0], { ...links[2], start: text.indexOf('[[C]]'), end: text.length },
  ])
})

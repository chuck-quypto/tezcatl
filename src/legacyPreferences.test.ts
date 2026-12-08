import { beforeEach, expect, test } from 'vitest'
import { copyLegacyPreferences } from './legacyPreferences'

beforeEach(() => localStorage.clear())

test('copies Blackglass preferences without overwriting newer ones', () => {
  localStorage.setItem('blackglass.generationRunner', 'claude')
  localStorage.setItem('blackglass.autoRefresh', 'paused')
  localStorage.setItem('tezcatl.autoRefresh', 'enabled')
  localStorage.setItem('other', 'kept')
  copyLegacyPreferences(localStorage)
  expect(localStorage.getItem('tezcatl.generationRunner')).toBe('claude')
  expect(localStorage.getItem('tezcatl.autoRefresh')).toBe('enabled')
  expect(localStorage.getItem('blackglass.generationRunner')).toBe('claude')
  expect(localStorage.getItem('other')).toBe('kept')
})

import type { Entry, Overview } from '../projectData'

export const emptyOverview: Overview = { entries: [], proposals: [], focusLimit: 3, notices: [], sync: null }

export function plan(repo: string, tier: string, draft = false): Entry {
  return {
    repo, draft, questions: [],
    charter: {
      repo, tier, rank: null, goal: 'Publish a map', doneWhen: [],
      milestone: { name: '', done_when: [], target: '' }, attention: '', autonomy: 'suggest',
      standing: [], harness: '', budget: { runs_per_day: 0 }, updated: '', notes: '', decisions: [], questions: [],
    },
  }
}

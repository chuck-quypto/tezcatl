import type { CatalogSession } from './sessionCatalog'
import { timeSpan } from './plain'

// Today's grouping, windows and work log live in Rust (src-tauri/src/digest.rs), shared with the
// command line and MCP; these helpers only format what it returns.
export type TodaySession = CatalogSession & { active: boolean; newSinceLastLook: boolean }
export type ProjectActivity = { key: string; name: string; path: string; lastActive: number; sessions: TodaySession[]; workers: number; approvals: number }
export type TodayDigest = { heading: string; start: number; end: number; groups: ProjectActivity[] }
export type ActivityTotal = { tokens: number | null; toolCalls: number }
export type ActivityTotals = Record<string, ActivityTotal>

export const plural = (count: number, noun: string) => `${count} ${noun}${count === 1 ? '' : 's'}`

export function otherLogs(group: Pick<ProjectActivity, 'workers' | 'approvals'>): string {
  return [group.workers && plural(group.workers, 'background run'), group.approvals && plural(group.approvals, 'approval check')].filter(Boolean).join(' and ')
}

// Projects with chats are listed; those with only worker or approval logs (automation folders,
// review sandboxes) fold into one line.
export const listedProjects = (groups: ProjectActivity[]) => groups.filter(group => group.sessions.length > 0)
export function quietLogs(groups: ProjectActivity[]): string {
  const quiet = groups.filter(group => group.sessions.length === 0)
  if (!quiet.length) return ''
  const totals = quiet.reduce((sum, group) => ({ workers: sum.workers + group.workers, approvals: sum.approvals + group.approvals }), { workers: 0, approvals: 0 })
  return `${otherLogs(totals)} in ${plural(quiet.length, 'other project')}`
}

// A session spanning local days shows both days.
export function timeRange(row: CatalogSession, now: Date = new Date()): string {
  return timeSpan(row.started || row.lastActive, row.lastActive, now)
}

export function compactCount(value: number): string {
  if (value < 1000) return String(value)
  return value < 1_000_000 ? `${(value / 1000).toFixed(1)}k` : `${(value / 1_000_000).toFixed(1)}M`
}

export function countsText(total: ActivityTotal): string {
  const calls = plural(total.toolCalls, 'tool call')
  return total.tokens === null ? calls : `${compactCount(total.tokens)} tokens · ${calls}`
}

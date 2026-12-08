// Plain words on screen: times as people say them, repository names without the shared owner,
// internal values as labels and errors as sentences. The same rules live in Rust (plain.rs) for
// the command line and MCP.

const asDate = (value: string | number | Date) => value instanceof Date ? value : new Date(value)
const valid = (date: Date) => !Number.isNaN(date.getTime())
const startOfDay = (date: Date) => new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime()
const daysBetween = (earlier: Date, later: Date) => Math.round((startOfDay(later) - startOfDay(earlier)) / 86_400_000)
const clock = (date: Date) => date.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })
const monthDay = (date: Date, now: Date) => date.toLocaleDateString(undefined, date.getFullYear() === now.getFullYear() ? { month: 'short', day: 'numeric' } : { month: 'short', day: 'numeric', year: 'numeric' })
const weekday = (date: Date) => date.toLocaleDateString(undefined, { weekday: 'short' })

// The full local date and time, for hover text.
export function fullTime(value: string | number | Date): string {
  const date = asDate(value)
  return valid(date) ? date.toLocaleString(undefined, { weekday: 'short', month: 'short', day: 'numeric', year: 'numeric', hour: 'numeric', minute: '2-digit' }) : ''
}

// "today 3:10 PM", "yesterday 9:49 AM", "Mon 9:49 AM", otherwise "Oct 2, 9:49 AM".
export function dayClock(value: string | number | Date, now: Date = new Date()): string {
  const date = asDate(value)
  if (!valid(date)) return ''
  const days = daysBetween(date, now)
  if (days === 0) return `today ${clock(date)}`
  if (days === 1) return `yesterday ${clock(date)}`
  if (days > 1 && days < 7) return `${weekday(date)} ${clock(date)}`
  return `${monthDay(date, now)}, ${clock(date)}`
}

// "just now", "5 min ago", "3:10 PM", "yesterday 9:49 AM", "Mon 9:49 AM", "Oct 2".
export function when(value: string | number | Date | null | undefined, now: Date = new Date()): string {
  if (value === null || value === undefined || value === '') return ''
  const date = asDate(value)
  if (!valid(date)) return ''
  const age = now.getTime() - date.getTime()
  if (age >= 0 && age < 60_000) return 'just now'
  if (age >= 60_000 && age < 3_600_000) return `${Math.floor(age / 60_000)} min ago`
  const days = daysBetween(date, now)
  if (days === 0) return clock(date)
  if (days > 0 && days < 7) return dayClock(date, now)
  return monthDay(date, now)
}

// For "last change" lines: "today", "yesterday", "3 days ago", "Oct 2".
export function daysAgo(value: string | number | Date | null | undefined, now: Date = new Date()): string {
  if (value === null || value === undefined || value === '') return ''
  const date = asDate(value)
  if (!valid(date)) return ''
  const days = daysBetween(date, now)
  if (days <= 0) return 'today'
  if (days === 1) return 'yesterday'
  if (days < 14) return `${days} days ago`
  return monthDay(date, now)
}

// "9:49–11:58 AM" within a day, else "yesterday 9:49 AM to today 11:58 AM".
export function timeSpan(start: string | number | Date, end: string | number | Date, now: Date = new Date()): string {
  const from = asDate(start), to = asDate(end)
  if (!valid(from) || !valid(to)) return ''
  if (startOfDay(from) === startOfDay(to)) {
    const a = clock(from), b = clock(to)
    if (a === b) return a
    const [aTime, aHalf = ''] = a.split(/\s(?=\S+$)/), [bTime, bHalf = ''] = b.split(/\s(?=\S+$)/)
    return aHalf && aHalf === bHalf ? `${aTime}–${bTime} ${bHalf}` : `${a}–${b}`
  }
  return `${dayClock(from, now)} to ${dayClock(to, now)}`
}

let homeOwner = ''

// Remembers whose repositories are the owner's own: the account most listed repositories belong to.
export function rememberOwner(names: string[]) {
  const counts = new Map<string, number>()
  for (const name of names) {
    const owner = name.split('/')[0].toLowerCase()
    if (name.includes('/')) counts.set(owner, (counts.get(owner) ?? 0) + 1)
  }
  homeOwner = [...counts].sort((a, b) => b[1] - a[1])[0]?.[0] ?? ''
}

// "tezcatl" for the owner's own repositories, "someone/tool" for others'.
export function repoLabel(name: string, owner = homeOwner): string {
  const [first, ...rest] = name.split('/')
  return rest.length && first.toLowerCase() === owner.toLowerCase() ? rest.join('/') : name
}

const labels: Record<string, string> = {
  'only-when-blocked': 'only when blocked',
  'no-milestone': 'No milestone',
  'at-risk': 'At risk',
  moving: 'Moving',
  stalled: 'Stalled',
  quiet: 'Quiet',
  met: 'Milestone met',
  'approve-each': 'approve each run',
  CONFLICTING: 'Conflict',
  MERGEABLE: 'Ready to merge',
  CHANGES_REQUESTED: 'Changes requested',
  APPROVED: 'Approved',
  REVIEW_REQUIRED: 'Review needed',
  main: 'Chat',
  worker: 'Background run',
  approval: 'Approval check',
  unknown: 'Unclassified',
  proposed: 'Waiting for approval',
  approved: 'Approved',
  started: 'Running',
  finished: 'Done',
  rejected: 'Rejected',
}

// One label for each internal value that reaches the screen.
export function label(value: string): string {
  return labels[value] ?? value.replace(/[-_]+/g, ' ').replace(/^\w/, c => c.toUpperCase())
}

const LOCKED = "Tezcatl couldn't read its database because another Tezcatl process was using it. It will try again on the next refresh."

// An error as a sentence: lock contention reads as what happened and what happens next.
export function friendlyError(reason: unknown): string {
  const text = typeof reason === 'object' && reason !== null && 'message' in reason ? String((reason as { message: unknown }).message) : String(reason)
  return /locking protocol|database is locked|database table is locked|SQLITE_BUSY/i.test(text) ? LOCKED : text
}

// The first sentence of a long task, for its one-line title; the full text stays in Details.
export function shortTask(task: string): string {
  if (task.length <= 90) return task
  const sentence = task.match(/^.{20,140}?[.!?](?=\s|$)/)?.[0]
  return sentence ?? `${task.slice(0, 90).replace(/\s+\S*$/, '')}…`
}

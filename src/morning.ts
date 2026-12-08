import { repoLabel } from './plain'

export type MorningDigest = { decisions: string[]; moreDecisions: number; blocked: string[]; next: string[]; moved: string[]; dispatched?: string }

// The report as the app shows it: the CLI commands it carries for terminal readers are dropped,
// and the internal words read as the app's own ("plan", "task").
export function reportForApp(markdown: string): string {
  return markdown
    .replace(/ Answer: `[^`]*`\.?/g, '')
    .replace(/: `tezcatl-cli projects decisions`/g, ', in Projects')
    .replace(/, or `tezcatl-cli [^`]*`/g, '')
    .replace(/ ?`tezcatl-cli [^`]*`/g, '')
    .replace(/work orders wait/g, 'tasks wait').replace(/work order waits/g, 'task waits').replace(/work orders?/g, match => match.endsWith('s') ? 'tasks' : 'task')
    .replace(/Allowance \(m-dash\)/g, 'Allowance left')
    .replace(/\bcharters\b/g, 'plans').replace(/\bcharter\b/g, 'plan')
}

// Plain text of one report line: list marker, bold, code and links dropped, owner names shortened.
function plainLine(line: string): string {
  return line.replace(/^\s*(?:[-*]|\d+\.)\s+/, '').replace(/\*\*([^*]+)\*\*/g, '$1').replace(/`([^`]+)`/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1').replace(/[\w.-]+\/[\w.-]+/g, name => repoLabel(name)).trim()
}

// The morning report's sections, reduced to what the Today card shows: the decisions waiting
// (each question without its options; "N more" folded into a count), what is blocked, the
// suggested next tasks and which projects moved.
export function morningDigest(markdown: string): MorningDigest {
  const sections: Record<string, string[]> = {}
  let current = ''
  for (const line of reportForApp(markdown).split('\n')) {
    const heading = /^## (.+)$/.exec(line)
    if (heading) { current = heading[1].trim().toLowerCase(); sections[current] = []; continue }
    if (current) (sections[current] ??= []).push(line)
  }
  const items = (name: string) => (sections[name] ?? []).filter(line => /^\s*(?:[-*]|\d+\.)\s+/.test(line)).map(plainLine)
  let moreDecisions = 0
  const decisions = items('decisions needed').filter(line => {
    const more = /^(\d+) more decisions?\b/.exec(line)
    if (more) moreDecisions += Number(more[1])
    return !more
  }).map(line => line.replace(/ Recommended: .*$/, ''))
  const moved = (sections['what moved'] ?? []).filter(line => line.startsWith('### ')).map(line => repoLabel(line.slice(4).trim()))
  const dispatched = sections['dispatched prs']?.find(line => line.trim())
  return { decisions, moreDecisions, blocked: items('blocked'), next: items('next'), moved, dispatched }
}

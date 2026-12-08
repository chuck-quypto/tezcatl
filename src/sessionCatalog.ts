import type { Identity } from './InsightReview'
import { when } from './plain'

export type SessionView = 'today' | 'browse' | 'sources' | 'evidence' | 'handoffs' | 'insights' | 'development' | 'lessons' | 'summary' | 'projects' | 'missions'
// Places reached from Sessions rather than from the top bar.
export type SessionTool = 'evidence' | 'handoffs' | 'development' | 'lessons'
export type SessionHit = { identity?: Identity | null; id: string; source: string; path: string; offset: number; length: number; line: number; digest: string; session: string; project: string; timestamp: string; role: string; text: string }
export type CatalogSession = {
  id: string; source: string; path: string; session: string; parentSession: string | null
  harness: string; kind: string; title: string; titleOrigin: string; project: string
  started: string; lastActive: string; description: string; latestMessage: string
  openingEvidence: string | null; latestEvidence: string | null; passages: number
  fingerprint?: string
}
export type Catalog = { sessions: CatalogSession[]; warnings: string[] }
export type ConversationPage = { messages: SessionHit[]; next: number | null; warning: string }

// The session browser reopens on the remembered conversation, with filters that include its kind.
export function rememberConversation(row: CatalogSession) {
  localStorage.setItem('tezcatl.lastConversation', row.id)
  localStorage.setItem('tezcatl.lastConversationKind', row.kind)
}
export function rememberedConversation() {
  return { id: localStorage.getItem('tezcatl.lastConversation'), kind: localStorage.getItem('tezcatl.lastConversationKind') }
}

// Windows project folders compare case-insensitively, with either separator.
export const projectKey = (project: string) => project.trim().replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase()
export const projectName = (project: string) => project.split(/[\\/]/).filter(Boolean).pop() || 'Project unavailable'
// Activity, generated handoffs, packages and lessons all read Codex, Claude Code and Antigravity main chats.
export const hasActivity = (row: CatalogSession) => (row.harness === 'Codex' || row.harness === 'Claude Code' || row.harness === 'Antigravity') && row.kind === 'main'
export const canGenerate = (row: CatalogSession) => (row.harness === 'Codex' || row.harness === 'Claude Code' || row.harness === 'Antigravity') && row.kind === 'main'

export function localDay(value: string | Date): string {
  const date = typeof value === 'string' ? new Date(value) : value
  if (Number.isNaN(date.getTime())) return ''
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, '0')}-${String(date.getDate()).padStart(2, '0')}`
}
// Times read as people say them ("3:10 PM", "yesterday 9:49 AM", "Oct 2"); see plain.ts.
export function localTime(value: string): string {
  return when(value) || 'Time unavailable'
}

// Codex day folders (`…\sessions\2026\10\01`) under one sessions folder show as one source,
// since later days are followed automatically.
export function sourceGroups(sources: { id: string; root: string }[]): { label: string; ids: string[]; days: number }[] {
  const groups: { label: string; ids: string[]; days: number }[] = []
  const codex = new Map<string, { label: string; ids: string[]; days: number }>()
  for (const source of sources) {
    const root = source.root.replace(/^\\\\\?\\/, '')
    const day = root.match(/^(.*[\\/]sessions)[\\/]\d{4}[\\/]\d{2}[\\/]\d{2}[\\/]?$/i)
    if (!day) { groups.push({ label: root, ids: [source.id], days: 0 }); continue }
    const key = day[1].toLowerCase()
    let group = codex.get(key)
    if (!group) { group = { label: `Codex · ${day[1]} · new days added automatically`, ids: [], days: 0 }; codex.set(key, group); groups.push(group) }
    group.ids.push(source.id); group.days += 1
  }
  return groups
}

// A harness's own session folder found on this computer and not yet a source.
export type FoundSource = { harness: string; root: string }
export const harnessName = (harness: string) => ({ claude: 'Claude Code', codex: 'Codex', pi: 'Pi', antigravity: 'Antigravity', 'antigravity-app': 'Antigravity App', 'antigravity-ide': 'Antigravity IDE' } as Record<string, string>)[harness] ?? harness
export const teleportTools = ['claude', 'codex', 'antigravity', 'pi'] as const
export const teleportTarget = (harness: string) => teleportTools.find(tool => harnessName(tool) === harness)

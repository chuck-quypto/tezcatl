import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { health, key, rememberPortfolio, type Health, type Overview, type Portfolio, type ProjectStatus } from './projectData'

type Known = { name: string; folders: string[]; health: Health }
const folder = (path: string) => path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase()

// The tracked projects' health as Projects shows it, read from what Tezcatl already knows
// (no GitHub check), so Today can put the same dot beside each project.
export function useProjectHealth(): Known[] {
  const [known, setKnown] = useState<Known[]>([])
  useEffect(() => {
    let live = true
    void (async () => {
      const portfolio = await invoke<Portfolio | null>('project_portfolio')
      rememberPortfolio(portfolio)
      if (!portfolio?.tracked?.length) return
      const [statuses, overview] = await Promise.all([
        invoke<ProjectStatus[] | null>('project_status', { refresh: false }),
        invoke<Overview | null>('project_charters', { sync: false }).catch(() => null),
      ])
      if (!live) return
      setKnown(portfolio.tracked.map(project => {
        const status = statuses?.find(item => key(item.name) === key(project.name))
        const entry = overview?.entries.find(item => key(item.repo) === key(project.name))
        return { name: project.name, folders: (status?.sessions.folders ?? []).map(folder), health: health(entry, status) }
      }))
    })().catch(() => {})
    return () => { live = false }
  }, [])
  return known
}

// The tracked project a Today group belongs to, by the folder its chats ran in. A same-named
// folder counts only for a project with no known folders, since Projects refuses a folder whose
// GitHub origin is another repository.
export function groupHealth(known: Known[], group: { name: string; path: string }): (Health & { project: string }) | null {
  const path = group.path ? folder(group.path) : ''
  const match = (path && known.find(item => item.folders.includes(path)))
    || known.find(item => !item.folders.length && item.name.split('/').pop()!.toLowerCase() === group.name.toLowerCase())
  return match ? { ...match.health, project: match.name } : null
}

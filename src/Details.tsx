import type { ReactNode } from 'react'
import type { CatalogSession } from './sessionCatalog'

export function TeleportButton({ session, onTeleport }: {
  session: CatalogSession; onTeleport?: (session: CatalogSession) => void
}) {
  if (!onTeleport || !['Claude Code', 'Codex', 'Pi', 'Antigravity'].includes(session.harness)) return null
  return <button aria-description={session.title} onClick={() => onTeleport(session)}>Move / Teleport…</button>
}

// Technical detail (paths, ids, line numbers, byte counts, index statistics) stays behind this
// disclosure, out of the main view.
export function Details({ summary = 'Details', children }: { summary?: string; children: ReactNode }) {
  return <details className="tech-details"><summary>{summary}</summary><div>{children}</div></details>
}

// A one-line note as an ⓘ with hover text, in place of a disclaimer paragraph. Keyboard focus
// shows the same text, since a title tooltip only appears for the mouse.
export function Info({ text }: { text: string }) {
  return <span className="info-tip" role="img" aria-label={text} title={text} data-tip={text} tabIndex={0}>ⓘ</span>
}

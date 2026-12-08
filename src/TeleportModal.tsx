import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { harnessName, teleportTarget, teleportTools, type CatalogSession } from './sessionCatalog'
import { errorMessage } from './vault'

type Tool = typeof teleportTools[number]
export type TeleportSource = Pick<CatalogSession, 'id' | 'harness'> & { target?: Tool; missionRepo?: string | null; previewOnly?: boolean }
type Packet = {
  session: { id: string; sourceTool: string; project: string; turnCount: number }
  target: Tool
  prompt: string
  launchCommand: string
  git: { branch: string; head: string; modified: string[]; untracked: string[]; truncated: boolean } | null
  maskedCount: number
  redactionNotice: string
}

export function TeleportModal({ session, onClose, onHandoffRecorded }: {
  session: TeleportSource
  onClose: () => void
  onHandoffRecorded?: () => void
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const [target, setTarget] = useState<Tool>(() => session.target ?? teleportTarget(session.harness) ?? 'codex')
  const [account, setAccount] = useState('')
  const [revision, setRevision] = useState(0)
  const [preview, setPreview] = useState<{ key: string; packet?: Packet; error?: string }>()
  const [copied, setCopied] = useState<{ key: string; message: string }>()
  const label = account.trim()
  const key = JSON.stringify([session.id, target, label, revision, !!session.previewOnly])
  const current = preview?.key === key ? preview : undefined
  const packet = current?.packet

  useEffect(() => {
    const element = dialog.current!
    element.showModal()
    return () => element.close()
  }, [])

  useEffect(() => {
    let live = true
    // Typing an account label should issue one workspace read once typing settles.
    const timer = setTimeout(() => {
      void invoke<Packet>(session.previewOnly ? 'preview_session_teleport' : 'build_session_teleport', {
        request: { sessionId: session.id, target, targetAccountNote: label || null },
      }).then(packet => {
        if (live) setPreview({ key, packet })
      }).catch(reason => {
        if (live) setPreview({ key, error: errorMessage(reason) })
      })
    }, 180)
    return () => { live = false; clearTimeout(timer) }
  }, [session.id, session.previewOnly, target, label, key])

  function refresh() { setRevision(value => value + 1) }

  async function copy(kind: 'prompt' | 'launchCommand') {
    if (!packet) return
    try {
      await navigator.clipboard.writeText(packet[kind])
    } catch {
      setCopied({ key, message: 'Clipboard unavailable. Select the preview to copy it manually.' })
      return
    }
    const status = { key, message: kind === 'prompt' ? 'Teleport prompt copied.' : 'Launch command copied.' }
    setCopied(status)
    if (session.previewOnly) return
    try {
      const { id, sourceTool, project, turnCount } = packet.session
      const snapshot = packet.git
      const summaryPreview = [
        `${turnCount} ${turnCount === 1 ? 'user turn' : 'user turns'}`,
        snapshot?.branch,
        snapshot && `${snapshot.modified.length} modified · ${snapshot.untracked.length} untracked`,
      ].filter(Boolean).join(' · ')
      await invoke('record_session_handoff', {
        request: {
          sourceSessionId: id, sourceHarness: sourceTool, destinationTarget: packet.target,
          missionRepo: session.missionRepo ?? (project === 'Project unavailable' ? null : project),
          summaryPreview,
        },
      })
      onHandoffRecorded?.()
    } catch {
      setCopied(latest => latest === status ? { key, message: `${status.message} Recent handoffs couldn't be updated.` } : latest)
    }
  }

  const git = packet?.git
  return <dialog className="teleport-modal" ref={dialog} aria-labelledby="teleport-title"
    onCancel={event => { event.preventDefault(); onClose() }} onKeyDown={event => event.stopPropagation()}>
    <header><h2 id="teleport-title">{session.previewOnly ? 'Teleport preview' : 'Move session'}</h2><button onClick={onClose}>Close</button></header>
    <div className="teleport-fields">
      <label>Destination tool<select value={target} onChange={event => { setTarget(event.target.value as Tool); refresh() }}>
        {teleportTools.map(tool => <option key={tool} value={tool}>{harnessName(tool)}</option>)}
      </select></label>
      <label>Account label (optional)<input value={account} maxLength={120} placeholder="work or personal" onChange={event => { setAccount(event.target.value); refresh() }} /></label>
    </div>
    <div aria-busy={!current}>
      {!current && <p role="status">Preparing the redacted prompt…</p>}
      {current?.error && <p role="alert">{current.error}</p>}
      {packet && <>
        {!session.previewOnly && <p className="teleport-git">{git ? `${git.branch} · ${git.head || 'No commits'} · ${git.modified.length} modified · ${git.untracked.length} untracked${git.truncated ? ' (list limited)' : ''}` : 'Git snapshot unavailable'}</p>}
        <p role="note">{packet.maskedCount > 0 && <strong>{packet.maskedCount} masked. </strong>}{packet.redactionNotice}</p>
        <label>Teleport prompt<textarea readOnly value={packet.prompt} rows={12} spellCheck={false} /></label>
        <label>Launch command (preview only)<input readOnly value={packet.launchCommand} spellCheck={false} /></label>
      </>}
    </div>
    <footer>
      <button className="handoff-primary" disabled={!packet} onClick={() => void copy('prompt')}>Copy teleport prompt</button>
      <button disabled={!packet} onClick={() => void copy('launchCommand')}>Copy launch command</button>
      <button disabled={!current} onClick={refresh}>Refresh preview</button>
      {copied?.key === key && <span role="status">{copied.message}</span>}
    </footer>
  </dialog>
}

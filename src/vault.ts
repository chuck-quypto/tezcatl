import { friendlyError } from './plain'
import { invoke } from '@tauri-apps/api/core'

type NoteText = { path: string; text: string; revision: string; crlf: boolean; bom: boolean }
export type Draft = NoteText & { fingerprint: string }
export type RecoveryStorage = { bytes: number; revisions: number; limitBytes: number; limitRevisions: number; canDiscard: boolean }
export type Note = NoteText & { missing: boolean; draft: Draft | null; readOnly?: boolean; recoveryStorage?: RecoveryStorage }
export type Entry = { path: string; name: string; directory: boolean; children: Entry[] }
export type Vault = { root: string; tree: Entry[]; drafts: string[] }
export type NativeError = { kind: string; message: string }
export type RemovedNote = { id: string; path: string; revision: string; removedAt: number }
export type ReviewedMove = { id: number; plan: { source: string; destination: string; changes: { path: string; before: string; after: string }[]; ambiguous: { path: string; line: number; label: string }[] } }
export type MoveOutcome = { note: Note; updated: number; remaining: string[]; error: string | null }

export const vaultApi = {
  recent: () => invoke<string[]>('recent_vaults'),
  choose: () => invoke<Vault | null>('choose_vault'),
  reopen: (index: number) => invoke<Vault>('reopen_vault', { index }),
  refresh: () => invoke<Vault>('refresh_vault'),
  open: (path: string) => invoke<Note>('open_note', { path }),
  createNote: (path: string) => invoke<Note>('create_note', { path }),
  createFolder: (path: string) => invoke<void>('create_folder', { path }),
  previewMove: (path: string, destination: string, revision: string) => invoke<ReviewedMove>('preview_move', { path, destination, revision }),
  applyMove: (id: number) => invoke<MoveOutcome>('apply_move', { id }),
  remove: (path: string, revision: string) => invoke<RemovedNote>('remove_note', { path, revision }),
  removed: () => invoke<RemovedNote[]>('removed_notes'),
  restoreRemoved: (id: string, destination: string) => invoke<Note>('restore_removed', { id, destination }),
  draft: (path: string, text: string, base: Note) => invoke<void>('put_draft', { path, text, base }),
  save: (path: string, text: string, revision: string) => invoke<Note>('save_note', { path, text, revision }),
  discard: (root: string, path: string, revision: string, draftFingerprint: string | null) => invoke<Note>('discard_draft', { root, path, revision, draftFingerprint }),
  discardRevisions: (root: string, path: string) => invoke<RecoveryStorage>('discard_note_revisions', { root, path }),
  restore: (path: string, text: string) => invoke<Note>('restore_deleted', { path, text }),
  image: (root:string,note:string,reference:string)=>invoke<string>('read_vault_image',{root,note,reference}),
  web: (url:string)=>invoke<void>('open_web_link',{url}),
}

export function errorMessage(error: unknown): string {
  return friendlyError(error)
}

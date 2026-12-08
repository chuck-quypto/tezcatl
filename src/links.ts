import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { errorMessage } from './vault'

export type Candidate = { path: string; line: number | null; headingMissing: boolean }
export type WikiLink = { target: string; heading: string | null; label: string; start: number; end: number; line: number; candidates: Candidate[] }
export type Backlink = { path: string; line: number; label: string }
export type LinkContext = { outgoing: WikiLink[]; backlinks: Backlink[]; ambiguousBacklinks: Backlink[]; diagnostics: string[] }

export function useNoteLinks(root: string | null, path: string | undefined, text: string | undefined, enabled = true) {
  return useRelationships<LinkContext>('note_links', root, path, text, enabled)
}

// Moves link offsets computed for `basis` onto `text`. Links touching the edited span wait for the next lookup.
export function rebaseLinks(links: WikiLink[], basis: string, text: string): WikiLink[] {
  if (basis === text) return links
  let prefix = 0
  while (prefix < basis.length && prefix < text.length && basis[prefix] === text[prefix]) prefix++
  let suffix = 0
  while (suffix < basis.length - prefix && suffix < text.length - prefix && basis[basis.length - 1 - suffix] === text[text.length - 1 - suffix]) suffix++
  const shift = text.length - basis.length
  return links.flatMap(link => link.end <= prefix ? [link] : link.start >= basis.length - suffix ? [{ ...link, start: link.start + shift, end: link.end + shift }] : [])
}

function useRelationships<T>(command: string, root: string | null, path: string | undefined, text: string | undefined, enabled: boolean) {
  const [epoch, setEpoch] = useState(0)
  const [result, setResult] = useState<{ key: string; scope: string; text: string; value: T | null; error: string }>({ key: '', scope: '', text: '', value: null, error: '' })
  const scope = JSON.stringify([root, path, enabled])
  const key = JSON.stringify([root, path, text, epoch, enabled])
  useEffect(() => {
    if (!root || path === undefined) return
    const subscription = listen<{ root: string }>('notes-indexed', event => { if (event.payload.root === root) setEpoch(value => value + 1) })
    return () => { void subscription.then(unlisten => unlisten()) }
  }, [root, path])
  useEffect(() => {
    if (!enabled || !root || path === undefined || text === undefined) return
    let active = true
    const timer = setTimeout(() => {
      void invoke<T>(command, { root, path, text }).then(value => { if (active) setResult({ key, scope, text, value, error: '' }) })
        .catch(error => { if (active) setResult({ key, scope, text, value: null, error: errorMessage(error) }) })
    }, 50)
    return () => { active = false; clearTimeout(timer) }
  }, [command, root, path, text, key, scope, enabled])
  if (result.key === key) return result
  // While a newer lookup runs, keep the last answer for this note; `text` is the buffer it describes.
  return result.scope === scope && result.value ? { ...result, key } : { key, scope, text: text ?? '', value: null, error: '' }
}

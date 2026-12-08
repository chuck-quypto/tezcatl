// Disposable, sanitized acceptance fixture: exactly 10,000 notes / 100 MiB.
import { mkdir, readdir, writeFile } from 'node:fs/promises'
import { resolve, join } from 'node:path'
import { argv, stdout } from 'node:process'
import { Buffer } from 'node:buffer'
const target = resolve(argv[2] ?? 'output/search-vault')
await mkdir(target, { recursive: true })
if ((await readdir(target)).length) throw new Error('Choose an empty fixture directory; existing data is never overwritten.')
const count = 10_000
const bytes = 100 * 1024 * 1024
const vocabulary = ['crystalline', 'archives', 'navigation', 'lunar', 'gardens', 'syntax', 'decisions', 'reports', 'observations', 'journal', 'projects', 'design', 'research', 'metadata', 'copper', 'violet', 'windows', 'drafts', 'evidence', 'recovery']
for (let i = 0; i < count; i++) {
  const folder = `Topic${String(i % 100).padStart(2, '0')}`
  await mkdir(join(target, folder), { recursive: true })
  const size = Math.floor(bytes / count) + Number(i < bytes % count)
  const head = `---\ntags: [topic${i % 20}, fixture]\ncreated: 2026-10-05\nunknown: preserved\n---\n# Note ${String(i).padStart(5, '0')}\nSanitized ${vocabulary[i % vocabulary.length]} notes about topic${i % 20}.\n`
  const tail = `\nEvidence token${String(i).padStart(5, '0')} near 日本語 hills.\n`
  const padding = 'Ordinary local Markdown text for a disposable acceptance fixture.\n'
  const remaining = size - Buffer.byteLength(head + tail)
  const content = Buffer.concat([Buffer.from(head), Buffer.from(padding.repeat(Math.ceil(remaining / padding.length)).slice(0, remaining)), Buffer.from(tail)])
  await writeFile(join(target, folder, `Note ${String(i).padStart(5, '0')}.md`), content, { flag: 'wx' })
}
stdout.write(`${JSON.stringify({ target, count, bytes, queries: vocabulary }, null, 2)}\n`)

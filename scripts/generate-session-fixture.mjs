import { mkdir, readdir, open, writeFile } from 'node:fs/promises'
import { resolve, join } from 'node:path'
import { createHash } from 'node:crypto'
import process from 'node:process'
import { Buffer } from 'node:buffer'

const root=resolve(process.argv[2] ?? 'output/session-vault')
await mkdir(root,{recursive:true})
if((await readdir(root)).length) throw new Error(`Refusing to overwrite nonempty fixture directory: ${root}`)
const themes=['crystalline','archives','navigation','lunar','syntax','design','research','metadata','violet','recovery','orchard','copper','harbor','lantern','meadow','atlas','river','amber','quiet','日本語']
const size=65536
function record(value) {
  const base=JSON.stringify(value)
  // JSON whitespace padding gives exact file size without changing record meaning.
  const padding=size-Buffer.byteLength(base)-1
  if(padding<0)throw new Error('Fixture record too large')
  return Buffer.from(base+' '.repeat(padding)+'\n')
}
const manifest=[]
for(let file=0;file<96;file++) {
  const name=`rollout-${String(file).padStart(3,'0')}.jsonl`
  const handle=await open(join(root,name),'wx')
  const hash=createHash('sha256')
  try {
    for(let line=0;line<512;line++) {
      const id=`fixture-session-${file}`
      const value=line===0?{timestamp:'2026-10-05T10:00:00Z',type:'session_meta',payload:{id,session_id:id,cwd:`C:/sanitized/project${file%8}`,originator:'codex_cli_rs'}}:{timestamp:'2026-10-05T10:01:00Z',type:'response_item',payload:{type:'message',role:line%2?'user':'assistant',content:[{type:line%2?'input_text':'output_text',text:`${themes[(file+line)%themes.length]} evidence token${file}_${line}. `+'Local source context for a disposable archive. '.repeat(1000)}]}}
      const bytes=record(value)
      await handle.writeFile(bytes);hash.update(bytes)
    }
  } finally {await handle.close()}
  manifest.push({name,bytes:33554432,sha256:hash.digest('hex')})
  if((file+1)%8===0)process.stdout.write(`${file+1}/96 files generated\n`)
}
await writeFile(join(root,'fixture-manifest.json'),JSON.stringify({bytes:3221225472,files:manifest},null,2)+'\n')
process.stdout.write(`Generated 96 JSONL files / exactly 3 GiB in ${root}\n`)

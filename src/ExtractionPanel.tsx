import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { errorMessage } from './vault'
import { MaskedNotice } from './MaskedNotice'
import { RunnerChoice } from './RunnerChoice'
import { runnerInfo, useRunnerChoice } from './runner'
import { InsightReview, type Passage, type Proposal, type Context, type SourceRequest } from './InsightReview'

type Preview={id:string;excerpts:Passage[];characters:number;masking?:string|null}
export function ExtractionPanel({ids,root=null,onNote,sourceRequest,onSourceClose}:{ids:string[];root?:string|null;onNote?:(path:string,expectedRoot?:string)=>void;sourceRequest?:SourceRequest|null;onSourceClose?:()=>void}) {
  const [preview,setPreview]=useState<{key:string;value:Preview}|null>(null)
  const [pending,setPending]=useState<Proposal[]>([])
  const choice=useRunnerChoice()
  const [error,setError]=useState('')
  const [loading,setLoading]=useState(false)
  const [running,setRunning]=useState(false)
  const [status,setStatus]=useState('')
  const [linkedResult,setLinkedResult]=useState<{key:string;context:Context|null;error:string}|null>(null)
  const linkedElement=useRef<HTMLElement>(null)
  const serial=useRef(0)
  const key=JSON.stringify(ids)
  const sourceKey=JSON.stringify(sourceRequest??null)
  const linkedContext=linkedResult?.key===sourceKey?linkedResult.context:null
  const linkedError=linkedResult?.key===sourceKey?linkedResult.error:''
  const closeEvidence=()=>{setLinkedResult({key:sourceKey,context:null,error:''});onSourceClose?.()}
  const current=preview?.key===key?preview.value:null
  useEffect(()=>{let active=true;void invoke<Proposal[]>('review_insights').then(value=>{if(active)setPending(value)}).catch(e=>{if(active)setError(errorMessage(e))});return()=>{active=false}},[root])
  useEffect(()=>{
    if(!sourceRequest)return
    let active=true
    void invoke<Context>('open_proposal_evidence',{id:sourceRequest.id,index:sourceRequest.index}).then(value=>{if(active)setLinkedResult({key:sourceKey,context:value,error:''})}).catch(e=>{if(active)setLinkedResult({key:sourceKey,context:null,error:errorMessage(e)})})
    return()=>{active=false}
  },[sourceRequest,sourceKey])
  useEffect(()=>{if(linkedContext){linkedElement.current?.focus();linkedElement.current?.scrollIntoView?.({block:'nearest'})}},[linkedContext])
  async function prepare() {
    const request=++serial.current;setLoading(true);setPreview(null);setError('');setStatus('');choice.reset()
    try {
      const value=await invoke<Preview>('preview_extraction',{ids})
      if(request!==serial.current)return
      setPreview({key,value})
    } catch(e){setError(errorMessage(e))} finally {setLoading(false)}
  }
  async function extract() {
    if(!current)return
    setRunning(true);setError('');setStatus('Extracting selected text…')
    try {
      const proposals=await invoke<Proposal[]>('extract_insights',{ids,previewId:current.id,model:choice.model,runner:choice.runner})
      choice.remember()
      setPending(await invoke<Proposal[]>('review_insights'))
      setStatus(proposals.length?'Extraction complete. Proposals remain pending owner review. No note was written.':'Extraction complete. No grounded proposals were found in the selected text. No note was written.')
    }
    catch(e){if(!choice.untested(e))setError(errorMessage(e));setStatus('')}
    finally {setRunning(false)}
  }
  async function cancel() {try {await invoke('cancel_extraction');setStatus('Cancellation requested; waiting for the process to stop.')}catch(e){setError(errorMessage(e))}}
  return <section className="extraction-panel" aria-label="Insight extraction">
    {linkedContext&&<section ref={linkedElement} tabIndex={-1} className="source-context" aria-label="Retained source evidence" onKeyDown={event=>{if(event.key==='Escape'){event.preventDefault();event.stopPropagation();closeEvidence()}}}><h3>Retained source evidence</h3><button onClick={closeEvidence}>Close retained evidence</button>{linkedContext.warning&&<p role="status">{linkedContext.warning}</p>}{linkedContext.messages.map(passage=><article key={passage.id}><small>{passage.identity?.harness ?? 'Codex'} · {passage.role} · {passage.path}:{passage.line}</small><pre>{passage.text}</pre></article>)}</section>}
    {linkedError&&<p role="alert">{linkedError}</p>}
    <h3>Mine selected evidence</h3>
    <p className="muted">Select up to eight passages from source context. Preview bounded excerpts before sending them. Pending proposals persist on this computer outside the vault and session index.</p>
    <button disabled={!ids.length||loading||running} onClick={()=>void prepare()}>Preview extraction</button>
    {current&&<section aria-label="Extraction preview">
      <p>{current.excerpts.length} excerpts · {current.characters.toLocaleString()} characters. Preview shows the first 4,096 characters of each selected indexed passage; a long passage may omit the later search match. Adjacent records, unselected passages, images, reasoning and unsupported records are excluded. This covers selected evidence, not a full archive audit.</p><MaskedNotice notice={current.masking}/>
      {current.excerpts.map(passage=><article key={passage.id}><small>{passage.identity?.harness ?? 'Codex'} · {passage.role} · {passage.path}:{passage.line} · {passage.session}</small><pre>{passage.text}</pre></article>)}
      <p>Extraction sends the selected text to the {runnerInfo(choice.runner).service} and consumes subscription allowance. Generated proposals need owner review before adoption.</p>
      <RunnerChoice {...choice.props} modelLabel="Extraction model" disabled={running}/>
      <button disabled={running||loading||!choice.ready||!choice.model.trim()} onClick={()=>void extract()}>Extract selected text</button>
    </section>}
    {running&&<button onClick={()=>void cancel()}>Cancel extraction</button>}
    {status&&<p role="status">{status}</p>}{error&&<p role="alert">{error}</p>}
    <h3>Insight proposals ({pending.filter(proposal => proposal.state === 'pending').length} pending)</h3>
    {pending.map(proposal=><InsightReview key={proposal.id} root={root} onNote={onNote} proposal={proposal} onChange={next => setPending(items => items.map(item => item.id === next.id ? next : item))} />)}
  </section>
}

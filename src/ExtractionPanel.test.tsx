import { expect, test, vi } from 'vitest'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { ExtractionPanel } from './ExtractionPanel'
const native=vi.hoisted(()=>({invoke:vi.fn()}))
vi.mock('@tauri-apps/api/core',()=>({invoke:native.invoke}))
test('preview selected cloud text, explicitly extract and inspect pending grounded proposals',async()=>{
  const hit={id:'evidence',source:'source',path:'rollout.jsonl',line:2,session:'fixture',role:'user',text:'The moon is useful evidence.'}
  let reviews:unknown[]=[]
  native.invoke.mockImplementation(async(command:string)=>{
    if(command==='review_insights')return reviews
    if(command==='preview_extraction')return {id:'preview',excerpts:[hit],characters:28}
    if(command==='codex_status')return {version:'codex-cli 0.153.4',model:'configured-model'}
    if(command==='extract_insights'){reviews=[{id:'proposal',category:'observation',title:'Moon evidence',body:'A generated interpretation.',state:'pending',model:'configured-model',run:'run',created:'today',evidence:[{source:hit,quote:'moon'}]}];return reviews}
    throw Error(command)
  })
  const user=userEvent.setup()
  render(<ExtractionPanel ids={['evidence']} />)
  await user.click(screen.getByRole('button',{name:'Preview extraction'}))
  expect(await screen.findByText('The moon is useful evidence.')).toBeVisible()
  expect(screen.getByText(/sends the selected text.*subscription allowance/)).toBeVisible()
  expect(native.invoke.mock.calls.some(([c])=>c==='extract_insights')).toBe(false)
  await user.click(screen.getByRole('button',{name:'Extract selected text'}))
  expect(await screen.findByText('Moon evidence')).toBeVisible()
  expect(screen.getByText(/Generated interpretation/)).toBeVisible()
  expect(screen.getByText('moon')).toBeVisible()
  await waitFor(()=>expect(native.invoke).toHaveBeenCalledWith('extract_insights',{ids:['evidence'],previewId:'preview',model:'configured-model',runner:'codex'}))
})

test('an in-flight extraction retains its cancel control when its panel is hidden and shown',async()=>{
  let rejectJob:(e:Error)=>void=()=>{}
  native.invoke.mockImplementation(async(command:string)=>{
    if(command==='review_insights')return []
    if(command==='preview_extraction')return {id:'preview',excerpts:[{id:'evidence',path:'rollout.jsonl',line:2,session:'fixture',role:'user',text:'moon'}],characters:4}
    if(command==='codex_status')return {version:'codex-cli 0.153.4',model:'configured-model'}
    if(command==='extract_insights')return new Promise((_,reject)=>{rejectJob=reject})
    if(command==='cancel_extraction'){rejectJob(Error('Extraction cancelled; no proposals saved.'));return}
    throw Error(command)
  })
  const user=userEvent.setup()
  const ui=render(<div hidden={false}><ExtractionPanel ids={['evidence']}/></div>)
  await user.click(screen.getByRole('button',{name:'Preview extraction'}))
  await user.click(await screen.findByRole('button',{name:'Extract selected text'}))
  expect(await screen.findByRole('button',{name:'Cancel extraction'})).toBeVisible()
  ui.rerender(<div hidden><ExtractionPanel ids={['evidence']}/></div>)
  ui.rerender(<div hidden={false}><ExtractionPanel ids={['evidence']}/></div>)
  await user.click(screen.getByRole('button',{name:'Cancel extraction'}))
  expect(await screen.findByRole('alert')).toHaveTextContent('Extraction cancelled')
  expect(screen.queryByRole('button',{name:'Cancel extraction'})).not.toBeInTheDocument()
})

test('the last model that completed a run is offered instead of the configured default',async()=>{
  localStorage.clear()
  native.invoke.mockImplementation(async(command:string,args?:{model?:string})=>{
    if(command==='review_insights')return []
    if(command==='extract_insights'){if(args?.model==='unavailable-model')throw {message:'The selected model is not supported.'};return []}
    if(command==='preview_extraction')return {id:'preview',excerpts:[{id:'evidence',path:'rollout.jsonl',line:2,session:'fixture',role:'user',text:'moon'}],characters:4}
    if(command==='codex_status')return {version:'codex-cli 0.153.4',model:'configured-model'}
    throw Error(command)
  })
  const user=userEvent.setup()
  const extractWith=async(value:string)=>{
    const model=screen.getByRole('textbox',{name:'Extraction model'})
    await user.clear(model);await user.type(model,value)
    await user.click(screen.getByRole('button',{name:'Extract selected text'}))
  }
  const first=render(<ExtractionPanel ids={['evidence']}/>)
  await user.click(screen.getByRole('button',{name:'Preview extraction'}))
  expect(await screen.findByRole('textbox',{name:'Extraction model'})).toHaveValue('configured-model')
  await extractWith('unavailable-model')
  expect(await screen.findByRole('alert')).toHaveTextContent('not supported')
  await extractWith('working-model')
  expect(await screen.findByRole('status')).toHaveTextContent('Extraction complete')
  first.unmount()
  render(<ExtractionPanel ids={['evidence']}/>)
  await user.click(screen.getByRole('button',{name:'Preview extraction'}))
  expect(await screen.findByRole('textbox',{name:'Extraction model'})).toHaveValue('working-model')
})

test('an empty extraction clearly reports no proposals and keeps the pending list empty',async()=>{
  native.invoke.mockImplementation(async(command:string)=>{
    if(command==='review_insights'||command==='extract_insights')return []
    if(command==='preview_extraction')return {id:'preview',excerpts:[{id:'evidence',path:'rollout.jsonl',line:2,session:'fixture',role:'user',text:'Repetitive fixture context.'}],characters:27}
    if(command==='codex_status')return {version:'codex-cli 0.153.4',model:'gpt-6-astra'}
    throw Error(command)
  })
  const user=userEvent.setup()
  render(<ExtractionPanel ids={['evidence']}/>)
  await user.click(screen.getByRole('button',{name:'Preview extraction'}))
  await user.click(await screen.findByRole('button',{name:'Extract selected text'}))
  expect(await screen.findByRole('status')).toHaveTextContent('No grounded proposals were found in the selected text. No note was written.')
  expect(screen.getByRole('heading',{name:'Insight proposals (0 pending)'})).toBeVisible()
})

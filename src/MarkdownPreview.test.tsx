import {expect,test,vi} from 'vitest'
import {fireEvent,render,screen,waitFor} from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import {MarkdownPreview} from './MarkdownPreview'
const native=vi.hoisted(()=>({invoke:vi.fn(),listen:vi.fn()}))
vi.mock('@tauri-apps/api/core',()=>({invoke:native.invoke}))
vi.mock('@tauri-apps/api/event',()=>({listen:native.listen}))

test('a stored source link opens retained proposal evidence inside Tezcatl', async () => {
  const id = 'a'.repeat(64)
  const opened = vi.fn()
  render(<MarkdownPreview root="C:/vault" path="Adopted.md" text={`[Open retained evidence](tezcatl://insight/${id}/0)`} onSource={opened} />)
  const user = userEvent.setup()
  await user.click(screen.getByRole('link', { name: 'Open retained evidence' }))
  expect(opened).toHaveBeenCalledWith(id, 0)
})

test('YAML frontmatter shows as collapsed properties instead of a heading',()=>{
  const {container,rerender}=render(<MarkdownPreview root="C:/vault" path="Note.md" text={'---\ntags: [project]\ncreated: 2026-10-05\n---\n# Title\n\nBody'}/>)
  expect(screen.getByRole('heading',{level:1,name:'Title'})).toBeVisible()
  expect(screen.queryByRole('heading',{name:/tags:/})).not.toBeInTheDocument()
  expect(container.querySelector('hr')).toBeNull()
  expect(screen.getByText('Properties')).toBeVisible()
  expect(container.querySelector('.frontmatter pre')).toHaveTextContent('tags: [project] created: 2026-10-05')
  rerender(<MarkdownPreview root="C:/vault" path="Note.md" text={'---\nno closing delimiter\n\nBody'}/>)
  expect(screen.queryByText('Properties')).not.toBeInTheDocument()
  // A blank line after the opening rule is not frontmatter to the native parser, so its links count.
  const text='---\n\nSee [[Plan]]\n\n---\nBody'
  const link={target:'Plan',heading:null,label:'Plan',start:9,end:17,line:3,candidates:[{path:'Plan.md',line:null,headingMissing:false}]}
  rerender(<MarkdownPreview root="C:/vault" path="Note.md" text={text} links={[link]} onWiki={()=>{}}/>)
  expect(screen.queryByText('Properties')).not.toBeInTheDocument()
  expect(screen.getByRole('link',{name:'Plan'})).toBeVisible()
  expect(screen.getByText('Body')).toBeVisible()
})

test('preview loads vault images through scoped commands and opens only web links externally',async()=>{
  native.invoke.mockReset()
  native.invoke.mockImplementation(async(command:string,args?:Record<string,unknown>)=>{
    if(command==='read_vault_image') {
      if(args?.reference==='../moon.png')return 'data:image/png;base64,fixture'
      throw {message:'Image path escapes the selected vault.'}
    }
    if(command==='open_web_link')return
    throw Error(command)
  })
  const text='![Moon](../moon.png)\n\n![Escape](../../outside.png)\n\n[Web](https://example.com/)\n\n[Unsafe](javascript:alert%281%29)\n\n<script>window.PWNED=true</script>\n\n```dataviewjs\nwindow.PWNED=true\n```'
  const {container}=render(<MarkdownPreview root="C:/vault" path="ideas/note.md" text={text}/>)
  expect(await screen.findByRole('img',{name:'Moon'})).toHaveAttribute('src','data:image/png;base64,fixture')
  expect(await screen.findByText(/Image path escapes/)).toBeVisible()
  expect(container.querySelector('script')).toBeNull()
  expect(screen.getByText(/HTML and executable plugin content/)).toBeVisible()
  expect(screen.queryByRole('link',{name:'Unsafe'})).not.toBeInTheDocument()
  const user=userEvent.setup()
  await user.click(screen.getByRole('link',{name:'Web'}))
  await waitFor(()=>expect(native.invoke).toHaveBeenCalledWith('open_web_link',{url:'https://example.com/'}))
  const auxiliary=new MouseEvent('auxclick',{bubbles:true,cancelable:true,button:1})
  fireEvent(screen.getByRole('link',{name:'Web'}),auxiliary)
  expect(auxiliary.defaultPrevented).toBe(true)
  expect(native.invoke.mock.calls.filter(([command])=>command==='open_web_link')).toHaveLength(2)
  expect(native.invoke).toHaveBeenCalledWith('read_vault_image',{root:'C:/vault',note:'ideas/note.md',reference:'../moon.png'})
  expect(text).toContain('<script>window.PWNED=true</script>')
})

test('a dataview block stays literal code and runs no query',()=>{
  native.invoke.mockReset()
  const {container}=render(<MarkdownPreview root="C:/vault" path="Query.md" text={'```dataview\nLIST\n```'}/>)
  expect(container.querySelector('pre code')).toHaveTextContent('LIST')
  expect(native.invoke).not.toHaveBeenCalled()
})


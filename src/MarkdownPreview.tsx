import {useEffect,useLayoutEffect,useMemo,useRef,useState} from 'react'
import Markdown, { defaultUrlTransform, type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import {errorMessage,vaultApi} from './vault'
import type { WikiLink } from './links'
import type { Jump } from './Editor'
const sourceLink = /^(?:tezcatl|blackglass):\/\/insight\/([a-f0-9]{64})\/([0-7])$/

// As in the native Markdown parser: `---` on the first line, a nonblank next line, closed by `---` or `...`.
function frontmatter(text:string) {
  const lines=text.split('\n')
  if(lines[0]!=='---'||!lines[1]?.trim())return null
  const end=lines.findIndex((line,index)=>index>0&&(line==='---'||line==='...'))
  return end<0?null:{yaml:lines.slice(1,end).join('\n'),length:lines.slice(0,end+1).join('\n').length,newlines:end}
}

function VaultImage({root,note,reference,alt}:{root:string;note:string;reference:string;alt:string}) {
  const [image,setImage]=useState('')
  const [error,setError]=useState('')
  useEffect(()=>{
    let active=true
    void vaultApi.image(root,note,reference).then(value=>{if(active)setImage(value)}).catch(e=>{if(active)setError(errorMessage(e))})
    return ()=>{active=false}
  },[root,note,reference])
  if(error)return <span className="metadata-warning">Image unavailable ({alt}): {error}</span>
  return image?<img src={image} alt={alt} onError={()=>setError('The image could not be decoded.')}/>:<span>Loading image: {alt}…</span>
}

type Tree={type:string;position?:{start:{line:number}};properties?:Record<string,unknown>;children?:Tree[]}
// Marks rendered elements with their source line so navigation can scroll to them.
const sourceLines=()=>(tree:Tree)=>{
  const mark=(node:Tree)=>{if(node.type==='element'&&node.position&&node.properties)node.properties.dataLine=node.position.start.line;node.children?.forEach(mark)}
  mark(tree)
}

export function MarkdownPreview({text,root,path,links=[],jump,onWiki,onSource}:{text:string;root:string;path:string;links?:WikiLink[];jump?:Jump|null;onWiki?:(link:WikiLink)=>void;onSource?:(id:string,index:number)=>void}) {
  const [error,setError]=useState('')
  const section=useRef<HTMLElement>(null)
  useEffect(()=>{
    const view=section.current
    if(!jump||!view)return
    const blocks=[...view.querySelectorAll<HTMLElement>('[data-line]')].filter(block=>Number(block.dataset.line)<=jump.line)
    blocks.at(-1)?.scrollIntoView?.({block:'start'})
    if(document.activeElement===document.body)view.focus({preventScroll:true})
  },[jump])
  const navigation=useRef({links,onWiki,onSource})
  useLayoutEffect(()=>{navigation.current={links,onWiki,onSource}},[links,onWiki,onSource])
  const components=useMemo<Components>(()=>{
    const open=(href:string)=>{setError('');void vaultApi.web(href).catch(failure=>setError(errorMessage(failure)))}
    const follow=(href:string)=>{
      const wiki=navigation.current.links.find(link=>String(link.start)===href.slice('#tezcatl-wiki-'.length))
      if(wiki)navigation.current.onWiki?.(wiki)
    }
    return {
    pre:({node,children})=>{
      const code=node?.children[0]
      const classes=code?.type==='element'?code.properties.className:undefined
      if(Array.isArray(classes)&&classes.includes('language-dataviewjs'))return <div><p className="metadata-warning">DataviewJS is disabled. Original code is preserved; no script is executed.</p><pre>{children}</pre></div>
      return <pre>{children}</pre>
    },
    code:({className,children})=><>{!className&&/^\s*\$?=/.test(String(children))&&<span className="metadata-warning">Inline queries and scripts are unsupported; shown literally. </span>}<code className={className}>{children}</code></>,
    img:({src,alt}:{src?:string;alt?:string})=><VaultImage key={`${root}/${path}/${src}`} root={root} note={path} reference={src??''} alt={alt??''}/>,
    a:({href,children}:{href?:string;children?:React.ReactNode})=>{
      const source = href?.match(sourceLink)
      if(source)return <a href={href} onClick={e=>{e.preventDefault();navigation.current.onSource?.(source[1],Number(source[2]))}} onAuxClick={e=>{e.preventDefault();if(e.button===1)navigation.current.onSource?.(source[1],Number(source[2]))}}>{children}</a>
      if(href?.startsWith('#tezcatl-wiki-'))return <a href={href} onClick={e=>{e.preventDefault();follow(href)}} onAuxClick={e=>{e.preventDefault();if(e.button===1)follow(href)}}>{children}</a>
      return href&&/^https?:\/\//i.test(href)?<a href={href} onClick={e=>{e.preventDefault();open(href)}} onAuxClick={e=>{e.preventDefault();if(e.button===1)open(href)}}>{children}</a>:<span title="This link is unavailable in preview.">{children}</span>
    },
    }
  },[root,path])
  let rendered=text
  if(onWiki)for(const link of [...links].reverse()) {
    const label=link.label.replace(/[\\`*_[\]<>]/g,'\\$&')
    rendered=rendered.slice(0,link.start)+`[${label}](#tezcatl-wiki-${link.start})`+rendered.slice(link.end)
  }
  // Blank lines keep source line numbers. A link inside means the native parser read the block as Markdown.
  const found=frontmatter(text)
  const meta=found&&!(onWiki&&links.some(link=>link.start<found.length))?found:null
  if(meta)rendered='\n'.repeat(meta.newlines)+rendered.slice(meta.length)
  const unsupported=/<!--|<\/?[a-z][a-z0-9-]*(?:\s[^<>]*|)>|^```(?:dataviewjs|templater|mermaid)\b/im.test(text.replace(/<!-- (?:tezcatl|blackglass)-adoption(?:-end)?:[a-f0-9]{64} -->/g,''))
  return <section ref={section} className="markdown-preview" aria-label="Markdown preview" tabIndex={0}>
    {unsupported&&<p className="metadata-warning">HTML and executable plugin content are not rendered. The original Markdown is preserved.</p>}
    {meta&&<details className="frontmatter"><summary>Properties</summary><pre>{meta.yaml}</pre></details>}
    <Markdown remarkPlugins={[remarkGfm]} rehypePlugins={[sourceLines]} skipHtml urlTransform={url=>sourceLink.test(url)?url:defaultUrlTransform(url)} components={components}>{rendered}</Markdown>
    {error&&<p role="alert">{error}</p>}
  </section>
}

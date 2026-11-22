import { lazy, Suspense, useEffect, useRef, useState } from 'react'
import { ChevronRight, FileText, MessageSquare, SquarePen } from 'lucide-react'
import WindowBar from './WindowBar'
import ConversationSearch from './ConversationSearch'
import { labels, question, request, source, title, type Command, type Snapshot } from './client'
import Composer from './Composer'
import { Conversation, type Actions } from './Conversation'
import type { DocumentData } from './DocumentView'
import { useWorkspace } from './useWorkspace'

const DocumentView = lazy(() => import('./DocumentView'))
const normalize = (value: string) => value.trim().replace(/[，。！？、？\s,.!?]/gu, '')

export default function App() {
  const work = useWorkspace()
  const task = work.selected
  const openInput = task?.state === 'waiting' ? task.input_requests?.find(r => r.state === 'pending') : undefined
  const [rail, setRail] = useState(() => window.innerWidth >= 720)
  const [searching, setSearching] = useState(false)
  const [notice, setNotice] = useState('')
  const [busy, setBusy] = useState(false)
  const [doc, setDoc] = useState<DocumentData | null>(null)
  const thread = useRef<HTMLDivElement>(null)
  const follow = useRef(true)
  const mutating = useRef(false)
  const retry = useRef({ key: '', id: '' })
  const activeId = useRef(work.id)
  activeId.current = work.id
  useEffect(() => {
    function shortcut(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k' && !event.isComposing && !doc && !busy) {
        event.preventDefault(); setSearching(open => !open)
      }
    }
    window.addEventListener('keydown', shortcut)
    return () => window.removeEventListener('keydown', shortcut)
  }, [doc, busy])

  useEffect(() => {
    if (follow.current && thread.current) thread.current.scrollTop = thread.current.scrollHeight
  }, [task?.id, task?.cursor])
  useEffect(() => {
    if (doc?.approval && task && (task.version !== doc.approval.version ||
      task.delivery?.id !== doc.approval.id || task.delivery.state !== 'pending')) setDoc(null)
  }, [task, doc])
  function choose(id: string | null) {
    setDoc(null); setNotice(''); follow.current = true
    work.select(id)
    if (window.innerWidth < 720) setRail(false)
  }
  async function mutate(key: string, make: (id: string) => Command, submitted = false) {
    if (mutating.current) return false
    mutating.current = true
    setBusy(true); setNotice('')
    if (retry.current.key !== key) retry.current = { key, id: crypto.randomUUID() }
    try {
      const result = await request<{ task: string }>(make(retry.current.id))
      retry.current = { key: '', id: '' }
      setDoc(null); follow.current = true
      if (submitted) choose(result.task)
      work.reload()
      return true
    } catch (e) { setNotice(String(e)); setDoc(null); work.reload(); return false }
    finally { mutating.current = false; setBusy(false) }
  }
  async function send(text: string) {
    if (!text.trim() || !work.info || busy) return false
    if (openInput) {
      return mutate(key('reply/' + openInput.id + '/' + text),
        id => ({ Reply: { target: target(id), request: openInput.id, text } }))
    }
    if (task && normalize(text) === normalize(question)) return mutate(key('explain'), id => ({ Explain: target(id) }))
    const template = work.info.templates.find(t => [t.prompt, t.title].some(s => normalize(s) === normalize(text)))
    if (!template) {
      setNotice('当前使用本地固定模型。请选择下方委托，或在已有比较稿中追问乙方案的离线依据。')
      return false
    }
    return mutate('submit:' + template.goal, id => ({ Submit: { command_id: id, goal: template.goal } }), true)
  }
  const target = (id: string) => ({ task: task!.id, version: task!.version, command_id: id })
  const key = (action: string) => [task?.id, task?.version, action].join('/')
  async function showSource(name: string) {
    if (!task) return
    try {
      const origin = task.delivery && task.delivery.task !== task.id
        ? await request<Snapshot>({ Show: { task: task.delivery.task } }) : task
      if (activeId.current !== task.id) return
      const document = source(origin, name)
      if (!document) throw Error('当前委托没有读取这份材料。')
      setDoc({ title: name === 'A' ? '甲方案 · 来源材料' : '乙方案 · 来源材料', path: document.path, body: document.content })
    } catch (e) { setDoc(null); setNotice(String(e)) }
  }
  const actions: Actions = {
    async read(shared) {
      if (!task) return
      const id = task.id
      try {
        const body = await request<string>({ ReadDraft: { task: id, shared } })
        if (activeId.current === id) setDoc({ title: shared ? '共享副本' : '私有草稿', body,
          path: (shared ? task.delivery?.result : task.observations.find(o => o.action.tool === 'draft.save')?.output) ?? '' })
      } catch (e) { setNotice(String(e)) }
    },
    evidence: showSource, select: choose,
    preview() {
      const d = task?.delivery
      if (task && d) setDoc({ title: '核对共享副本', path: work.info!.workspace + '/shared/' + d.id + '.md',
        body: d.action.input, approval: { task: task.id, version: task.version, id: d.id } })
    },
    decline: () => void mutate(key('decline'), id => ({ Decide: { target: target(id), request: task!.delivery!.id, choice: 'Decline' } })),
    revise: () => void mutate(key('private'), id => ({ Revise: { target: target(id), goal: 'Full' } })),
    cancel: () => void mutate(key('cancel'), id => ({ Cancel: target(id) })),
    release: () => void mutate(key('release'), id => ({ Release: target(id) })),
    explain: () => void mutate(key('explain'), id => ({ Explain: target(id) })),
    recheck: operation => void mutate(key(operation), () => ({ Recheck: { task: task!.id, operation } })),
  }
  function approve() {
    const p = doc?.approval
    if (p) void mutate([p.task, p.version, p.id].join('/'), id => ({ Decide: {
      target: { task: p.task, version: p.version, command_id: id }, request: p.id, choice: 'Approve',
    } }))
  }
  return <div className="workbench">
    <WindowBar rail={rail} toggleRail={() => setRail(!rail)} search={() => { if (!busy) setSearching(true) }} error={setNotice}/>
    <div className={'shell' + (rail ? ' rail-open' : '')}>
    {rail && <><button className="scrim" aria-label="收起侧栏" onClick={() => setRail(false)}/>
      <aside aria-label="会话侧栏">
        <button className="new" aria-label="新对话" disabled={busy} onClick={() => choose(null)}><SquarePen size={16}/> 新对话</button>
        <h2 className="rail-label">最近对话</h2>
        <nav aria-label="最近对话">{work.tasks.length === 0 ? <small className="no-history">还没有委托</small> : work.tasks.map(t =>
          <button key={t.id} className={'history' + (work.id === t.id ? ' selected' : '')} aria-current={work.id === t.id ? 'page' : undefined}
            onClick={() => choose(t.id)} disabled={busy}><MessageSquare size={15}/><span>{title(t.goal)}</span>
              {t.state === 'waiting' && <i className="waiting-dot" title="等待回应"/>}</button>)}</nav>
        <div className="connection" title={work.info?.workspace}><i className={work.connection === '已连接' ? 'online' : ''}/>
          本地执行器<span>{work.connection}</span></div>
      </aside></>}
    <main><header className="top"><span className="crumb">对话</span><ChevronRight size={13}/>
      <h1>{task ? title(task.goal) : work.id ? '读取委托中' : '新对话'}</h1>
      {task && <span className={'task-state state-' + task.state}>{openInput ? '等你补充' : labels[task.state]}</span>}</header>
      <div className="thread" ref={thread} onScroll={e => { const t = e.currentTarget; follow.current = t.scrollHeight - t.scrollTop - t.clientHeight < 64 }}>
        {task ? <Conversation task={task} actions={actions} busy={busy}/> : !work.id && <section className="welcome">
          <i className="moon welcome-moon"/><h2>从一份比较稿开始</h2>
          <p>我可以帮你读甲、乙两份本地材料，比较费用和离线能力，并留下每条判断的出处。</p>
          <div className="welcome-files"><span><FileText size={14}/>甲方案.md</span><span><FileText size={14}/>乙方案.md</span></div></section>}</div>
      <Composer key={openInput?.id ?? work.id ?? 'new'} templates={work.info?.templates ?? []} busy={busy || Boolean(work.id && !task)}
        notice={notice} problem={work.problem} awaitingReply={Boolean(openInput)} inConversation={Boolean(task)} onSend={send} clearNotice={() => setNotice('')}/>
    </main></div>
    {searching && <ConversationSearch tasks={work.tasks} choose={choose} close={() => setSearching(false)}/>}
    {doc && <Suspense fallback={<div className="loading" role="status">正在打开文档…</div>}>
      <DocumentView doc={doc} close={() => setDoc(null)} openSource={showSource} confirm={approve} busy={busy}/></Suspense>}
  </div>
}

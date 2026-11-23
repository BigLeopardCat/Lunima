import { lazy, Suspense, useEffect, useMemo, useRef, useState } from 'react'
import { Bell, ChevronRight, MessageSquare, MessagesSquare, Settings, SquarePen } from 'lucide-react'
import WindowBar from './WindowBar'
import ConversationSearch from './ConversationSearch'
import { chatRoom, labels, modelForTurn, question, request, source, title, type Command, type Snapshot, type SteeringMode, type SteeringReceipt, type Summary } from './client'
import Composer from './Composer'
import { Conversation, type Actions } from './Conversation'
import type { DocumentData } from './DocumentView'
import { useWorkspace } from './useWorkspace'
import ChatConversation from './ChatConversation'
import WorkspaceFilesPanel from './WorkspaceFilesPanel'
import { integrate, type Connections, type ModelProfile, type SettingsTab } from './integrationClient'
import { emptyDraft, stageChatAttachment, withAttachments, type Draft } from './chatAttachments'

const DocumentView = lazy(() => import('./DocumentView'))
const ConnectionSettings = lazy(() => import('./ConnectionSettings'))
const ActivityCenter = lazy(() => import('./ActivityCenter'))
const normalize = (value: string) => value.trim().replace(/[，。！？、？\s,.!?]/gu, '')

export default function App() {
  const work = useWorkspace()
  const task = work.selected
  const openInput = task?.state === 'waiting' ? task.input_requests?.find(r => r.state === 'pending') : undefined
  const [rail, setRail] = useState(() => window.innerWidth >= 720)
  const [searching, setSearching] = useState(false)
  const [settings, setSettings] = useState<SettingsTab | null>(null)
  const [activity, setActivity] = useState(false)
  const [profiles, setProfiles] = useState<ModelProfile[]>([])
  const [preferences, setPreferences] = useState<Record<string, string>>({})
  const [notice, setNotice] = useState('')
  const [busy, setBusy] = useState(false)
  const [doc, setDoc] = useState<DocumentData | null>(null)
  const [drafts, setDrafts] = useState(() => new Map<string, Draft>())
  const [acknowledged, setAcknowledged] = useState<Record<string, SteeringReceipt[]>>({})
  const thread = useRef<HTMLDivElement>(null)
  const follow = useRef(true)
  const mutating = useRef(false)
  const retries = useRef(new Map<string, { key: string; id: string; command?: Command }>())
  const staged = useRef(new WeakMap<File, { conversation: string; id: string }>())
  const activeId = useRef(work.id)
  activeId.current = work.id
  const room = chatRoom(task)
  const waitingForPeers = task?.state === 'waiting' && task.delegates?.some(d => ['accepted', 'running', 'waiting'].includes(d.state))
  const generating = Boolean(room && (task?.state === 'accepted' || task?.state === 'running' || waitingForPeers))
  const supportsSteering = Boolean(work.info?.supports_steering)
  const appending = supportsSteering && generating && !openInput
  const store = work.info ? 'models:' + work.info.workspace : null
  const scope = room ?? chatRoom(work.tasks.find(row => row.id === work.id)) ?? work.id ?? 'new'
  const draft = drafts.get(scope) ?? emptyDraft
  const expiredInstruction = Boolean(draft.steeringTask && (!appending || draft.steeringTask !== task?.id))
  const taskVersion = task ? Math.max(task.version, acknowledged[task.id]?.at(-1)?.version ?? 0) : 0
  const loading = Boolean(work.id && !task)
  const previousModel = modelForTurn(work.turns.at(-1))
  const preference = preferences[scope] ?? (previousModel && JSON.stringify([previousModel.profile, previousModel.model])) ?? 'fixed'
  const activeProfile = work.info?.supports_chat
    ? profiles.find(p => p.models.some(m => JSON.stringify([p.id, m]) === preference)) : undefined
  const selectedModel = activeProfile ? preference : 'fixed'
  const modelId = activeProfile?.models.find(m => JSON.stringify([activeProfile.id, m]) === preference)
  const rooms = useMemo(() => {
    const entries = new Map<string, Summary>()
    for (const row of work.tasks) {
      const key = chatRoom(row) ?? row.id
      const latest = entries.get(key)
      if (latest) latest.goal = row.goal
      else entries.set(key, { ...row })
    }
    return [...entries.values()]
  }, [work.tasks])
  const roomTitle = room ? rooms.find(r => chatRoom(r) === room)?.goal : undefined
  const turns = useMemo(() => work.turns.map(turn => {
    const local = acknowledged[turn.id]?.filter(receipt => !turn.steering?.some(saved => saved.version === receipt.version))
    if (!local?.length) return turn
    const steering = [...(turn.steering ?? []), ...local].sort((a, b) => a.version - b.version)
    return { ...turn, steering }
  }), [work.turns, acknowledged])

  useEffect(() => {
    setAcknowledged(current => {
      const saved = work.turns.filter(turn => current[turn.id] && turn.steering?.length)
      if (!saved.length) return current
      const next = { ...current }
      for (const turn of saved) {
        const outstanding = current[turn.id].filter(receipt => !turn.steering!.some(durable => durable.version === receipt.version))
        if (outstanding.length) next[turn.id] = outstanding
        else delete next[turn.id]
      }
      return next
    })
  }, [work.turns])
  useEffect(() => {
    if (!store) return
    let alive = true
    try { setPreferences(JSON.parse(localStorage.getItem(store) ?? '{}') ?? {}) } catch { setPreferences({}) }
    integrate<Connections>({ action: 'status' }).then(next => { if (alive) setProfiles(next.models) })
      .catch(e => { if (alive) setNotice(String(e)) })
    return () => { alive = false }
  }, [store])
  function chooseModel(value: string) {
    setNotice('')
    const next = { ...preferences, [scope]: value, new: value }
    setPreferences(next)
    if (store) localStorage.setItem(store, JSON.stringify(next))
  }
  useEffect(() => {
    function shortcut(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k' && !event.isComposing && !doc && !settings && !activity && !busy) {
        event.preventDefault(); setSearching(open => !open)
      }
    }
    window.addEventListener('keydown', shortcut)
    return () => window.removeEventListener('keydown', shortcut)
  }, [doc, settings, activity, busy])

  useEffect(() => {
    if (follow.current && thread.current) thread.current.scrollTop = thread.current.scrollHeight
  }, [task?.id, task?.cursor, acknowledged])
  useEffect(() => {
    if (doc?.approval && task && (task.version !== doc.approval.version ||
      task.delivery?.id !== doc.approval.id || task.delivery.state !== 'pending')) setDoc(null)
  }, [task, doc])
  function choose(id: string | null) {
    setDoc(null); setNotice(''); follow.current = true
    work.select(id)
    if (window.innerWidth < 720) setRail(false)
  }
  async function mutate<Result extends { task: string }>(key: string, make: (id: string) => Command | Promise<Command>,
    submitted = false, received?: (result: Result) => void) {
    if (mutating.current) return false
    mutating.current = true
    setBusy(true); setNotice('')
    const selectedAtStart = work.id
    const failed = retries.current.get(scope)
    const retry = failed?.key === key ? failed : { key, id: crypto.randomUUID(), command: undefined }
    retries.current.set(scope, retry)
    try {
      retry.command ??= await make(retry.id)
      const result = await request<Result>(retry.command)
      retries.current.delete(scope)
      if (activeId.current === selectedAtStart) {
        setDoc(null); follow.current = true
        if (submitted) choose(result.task)
      }
      received?.(result)
      work.reload()
      return true
    } catch (e) {
      if (typeof retry.command === 'object' && 'Steer' in retry.command && String(e).startsWith('version conflict:')) retries.current.delete(scope)
      if (activeId.current === selectedAtStart) { setNotice(String(e)); setDoc(null) }
      work.reload()
      return false
    }
    finally { mutating.current = false; setBusy(false) }
  }
  function updateDraft(change: (current: Draft) => Draft) {
    setDrafts(current => new Map(current).set(scope, change(current.get(scope) ?? emptyDraft)))
  }
  function writeDraft(text: string) {
    updateDraft(current => ({ ...current, text,
      steeringTask: text.trim() ? current.steeringTask ?? (appending ? task?.id : undefined) : undefined }))
  }
  function steer(mode: SteeringMode, text: string) {
    const turn = task!
    return mutate<{ task: string; steering: SteeringReceipt }>(JSON.stringify(['steer', turn.id, mode, text]),
      id => ({ Steer: { target: target(id), mode, text } }), false,
      result => setAcknowledged(current => ({ ...current,
        [result.task]: [...(current[result.task] ?? []).filter(receipt => receipt.version !== result.steering.version), result.steering] })))
  }
  function attachFiles(files: File[]) {
    if (!files.length) return
    const additions = files.map(file => ({ id: crypto.randomUUID(), file }))
    updateDraft(current => withAttachments(current, additions))
  }
  async function attachWorkspaceFile(read: () => Promise<File | null>) {
    updateDraft(current => ({ ...current, pendingFiles: current.pendingFiles + 1 }))
    try {
      const file = await read()
      if (file) {
        attachFiles([file])
        if (activeId.current === work.id && window.innerWidth < 720) setRail(false)
      }
    } finally {
      updateDraft(current => ({ ...current, pendingFiles: current.pendingFiles - 1 }))
    }
  }
  async function submitDraft(text: string, coordinated:boolean, peer:string[], allowFollowUp:boolean) {
    if (!work.info || busy || loading || expiredInstruction) return false
    if (appending) return text.trim() ? steer('append', text) : false
    if ((generating && !openInput) || (!text.trim() && !draft.attachments.length) || draft.pendingFiles) return false
    if (draft.attachments.length && (!work.info.supports_attachments || openInput || !activeProfile || !modelId || coordinated || peer.length || allowFollowUp)) return false
    if (openInput) {
      return mutate(key('reply/' + openInput.id + '/' + text),
        id => ({ Reply: { target: target(id), request: openInput.id, text } }))
    }
    if (activeProfile && modelId) {
      const key = JSON.stringify(['chat', room, task?.id, activeProfile.id, modelId, text, coordinated, peer, allowFollowUp,
        draft.attachments.map(a => a.id)])
      return mutate(key, async id => {
        const conversation = room ?? id
        const attachmentIds = []
        for (const { file } of draft.attachments) {
          const cached = staged.current.get(file)
          if (cached?.conversation === conversation) attachmentIds.push(cached.id)
          else {
            const saved = await stageChatAttachment(conversation, file)
            staged.current.set(file, { conversation, id: saved.id })
            attachmentIds.push(saved.id)
          }
        }
        return { Chat: { command_id: id, conversation, profile: activeProfile.id, model: modelId, text,
          anchor: room ? task?.id : undefined, coordinated, peer, allow_follow_up: allowFollowUp,
          attachment_ids: attachmentIds.length ? attachmentIds : undefined } }
      }, true)
    }
    if (task && !room && normalize(text) === normalize(question)) return mutate(key('explain'), id => ({ Explain: target(id) }))
    const template = work.info.templates.find(t => [t.prompt, t.title].some(s => normalize(s) === normalize(text)))
    if (!template) {
      setNotice(profiles.some(p => p.models.length) ? '当前使用本地示例模型。自由对话请从发送按钮旁选择模型。' : '可从「示例任务」选择本地委托。自由对话请先在侧栏的「设置」中添加模型服务。')
      return false
    }
    return mutate('submit:' + template.goal, id => ({ Submit: { command_id: id, goal: template.goal } }), true)
  }
  async function send(text: string, coordinated: boolean, peer: string[], allowFollowUp: boolean) {
    if (!await submitDraft(text, coordinated, peer, allowFollowUp)) return false
    const sent = new Set(appending ? [] : draft.attachments.map(a => a.id))
    updateDraft(current => ({ ...current, text: current.text === text ? '' : current.text,
      steeringTask: current.text === text ? undefined : current.steeringTask,
      attachments: current.attachments.filter(a => !sent.has(a.id)),
      attachmentProblem: !appending && current.attachmentProblem === draft.attachmentProblem ? '' : current.attachmentProblem }))
    return true
  }
  const target = (id: string) => ({ task: task!.id, version: taskVersion, command_id: id })
  const key = (action: string) => [task?.id, taskVersion, action].join('/')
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
    <WindowBar search={() => { if (!busy) setSearching(true) }} error={setNotice}/>
    <div className={'shell' + (rail ? ' rail-open' : '')}>
    <nav className="activity-bar" aria-label="活动栏">
      <button type="button" title="会话列表" aria-label="会话列表" aria-expanded={rail} aria-controls="conversation-list"
        onClick={() => setRail(open => !open)}><MessagesSquare size={20}/></button>
      {work.info?.supports_collaboration && <button className="activity-inbox" type="button" aria-label="通知与跟进" title="通知与跟进"
        aria-haspopup="dialog" onClick={()=>setActivity(true)}><Bell size={19}/>{work.inbox.some(n=>!n.read) && <i aria-label="有未读通知"/>}</button>}
      <button type="button" className="settings-entry" title="设置" aria-label="设置" aria-haspopup="dialog"
        onClick={() => setSettings('models')}><Settings size={20}/></button>
    </nav>
    {rail && <button className="scrim" aria-label="收起侧栏" onClick={() => setRail(false)}/>}
      <aside id="conversation-list" aria-label="会话侧栏" hidden={!rail}>
        <button className="new" aria-label="新对话" disabled={busy} onClick={() => choose(null)}><SquarePen size={16}/> 新对话</button>
        <WorkspaceFilesPanel attach={attachWorkspaceFile} disabled={busy || loading}/>
        <h2 className="rail-label">最近对话</h2>
        <nav aria-label="最近对话">{rooms.length === 0 ? <small className="no-history">还没有对话</small> : rooms.map(t =>
          <button key={t.id} className={'history' + (work.id === t.id || (room && chatRoom(t) === room) ? ' selected' : '')} aria-current={work.id === t.id || (room && chatRoom(t) === room) ? 'page' : undefined}
            onClick={() => choose(t.id)} disabled={busy}><MessageSquare size={15}/><span>{chatRoom(t) ? t.goal : title(t.goal)}</span>
              {t.state === 'waiting' && <i className="waiting-dot" title="等待回应"/>}</button>)}</nav>
        <footer className="sidebar-footer"><div className="connection" title={work.info?.workspace}><i className={work.connection === '已连接' ? 'online' : ''}/>
          本地执行器<span>{work.connection}</span></div></footer>
      </aside>
    <main className={!work.id ? 'chat-empty' : undefined}><header className="top"><span className="crumb">对话</span><ChevronRight size={13}/>
      <h1>{roomTitle ?? (task ? title(task.goal) : work.id ? '读取委托中' : '新对话')}</h1>
      {task && <span className={'task-state state-' + task.state}>{openInput ? '等你补充' : waitingForPeers ? '协作中' : labels[task.state]}</span>}</header>
      <div className="thread" ref={thread} onScroll={e => { const t = e.currentTarget; follow.current = t.scrollHeight - t.scrollTop - t.clientHeight < 64 }}>
        {task && room ? <ChatConversation key={task.id} turns={turns} task={task} actions={actions} busy={busy}
          rooms={rooms}
          cooperative={Boolean(work.info?.supports_collaboration)}
          steeringEnabled={supportsSteering}
          prioritize={urgent => mutate(key('priority/' + urgent), id => ({ Prioritize: { target: target(id), urgent } }))}
          revise={text => supportsSteering ? steer('replace', text) : mutate(key('plan/' + text), id => ({ ChangePlan: { target: target(id), text } }))}/> : task ? <Conversation task={task} actions={actions} busy={busy}/> :
          !work.id && <section className="welcome"><i className="moon welcome-moon" aria-hidden="true"/><h2>今天想做什么？</h2></section>}</div>
      <Composer key={scope} templates={work.info?.templates ?? []} loading={loading} busy={busy}
        collaboration={Boolean(work.info?.supports_collaboration)} rooms={rooms.filter(r=>chatRoom(r) && chatRoom(r)!==room)}
        localTeam={()=>void mutate('local-team',id=>({Collaborate:{command_id:id}}),true)}
        stop={generating ? actions.cancel : undefined}
        profiles={profiles} selectedModel={selectedModel} chooseModel={chooseModel} supportsChat={Boolean(work.info?.supports_chat)}
        supportsAttachments={Boolean(work.info?.supports_attachments)} draft={draft} onText={writeDraft}
        appending={appending} expiredInstruction={expiredInstruction}
        redirectDraft={() => updateDraft(current => ({ ...current, steeringTask: appending ? task?.id : undefined }))}
        onAttach={attachFiles} onRemove={id => {
          setNotice('')
          updateDraft(current => ({ ...current, attachments: current.attachments.filter(a => a.id !== id), attachmentProblem: '' }))
        }}
        notice={notice} problem={work.problem || (work.info && !work.info.supports_chat && profiles.some(p => p.models.length) ?
          '当前工作区的后台执行器只支持固定模型。可在新工作区试用，或等现有委托完成后重启 Windows，再打开 Lunima。' : '')}
        awaitingReply={Boolean(openInput)} onSend={send} clearNotice={() => setNotice('')}/>
    </main></div>
    {searching && <ConversationSearch tasks={rooms} choose={choose} close={() => setSearching(false)}/>}
    {settings && <Suspense fallback={null}><ConnectionSettings initialTab={settings} changed={next => setProfiles(next.models)} close={() => setSettings(null)}/></Suspense>}
    {activity && <Suspense fallback={null}><ActivityCenter inbox={work.inbox} selection={activeProfile && modelId ? {profile:activeProfile.id,model:modelId} : undefined}
      close={()=>setActivity(false)} open={id=>{setActivity(false);choose(id)}} reload={work.reload}/></Suspense>}
    {doc && <Suspense fallback={<div className="loading" role="status">正在打开文档…</div>}>
      <DocumentView doc={doc} close={() => setDoc(null)} openSource={showSource} confirm={approve} busy={busy}/></Suspense>}
  </div>
}

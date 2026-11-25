import { lazy, Suspense, useEffect, useMemo, useRef, useState } from 'react'
import { Bell, ChevronRight, Settings, SquarePen } from 'lucide-react'
import WindowBar from './WindowBar'
import ConversationSearch from './ConversationSearch'
import ConversationHistory from './ConversationHistory'
import { chatRoom, conversationKey, labels, modelForTurn, request, source, title, type Command, type ConversationAction, type ReviewChoice, type Snapshot, type SteeringMode, type SteeringReceipt, type Summary, type Turn } from './client'
import { canContinueChat, inputAddress, modelCall, review, routeMessage, waitingOnlyOnModel, waitingReceipts } from './conversationInput'
import Composer from './Composer'
import { Conversation, type Actions } from './Conversation'
import type { DocumentData } from './DocumentView'
import { useWorkspace } from './useWorkspace'
import { useConversationSidebar } from './useConversationSidebar'
import ChatConversation from './ChatConversation'
import WorkspaceFilesPanel from './WorkspaceFilesPanel'
import { useFolderAccess } from './workspaceFiles'
import { integrate, type Connections, type ModelProfile, type SettingsTab } from './integrationClient'
import { emptyDraft, stageChatAttachment, withAttachments, type Draft } from './chatAttachments'

const DocumentView = lazy(() => import('./DocumentView'))
const ConnectionSettings = lazy(() => import('./ConnectionSettings'))
const ActivityCenter = lazy(() => import('./ActivityCenter'))
const draftInUse = (draft: Draft) => Boolean(draft.text || draft.attachments.length || draft.pendingFiles || draft.collaboration)

export default function App() {
  const work = useWorkspace()
  const sidebar = useConversationSidebar(work.info?.workspace)
  const task = work.selected
  const originalModel = task?.conversation_model ?? modelForTurn(task)
  const receivedTurn = Boolean(task && work.turns.some(turn => turn.id === task.id && (turn.origin === 'finding' || turn.origin === 'message')))
  const historical = Boolean(task && (work.info?.supports_chat === false || !canContinueChat(task, receivedTurn)))
  const archived = Boolean(task && work.conversations?.[conversationKey(task)]?.archived)
  const readOnly = historical || archived
  const openInput = !archived && task?.state === 'waiting' ? task.input_requests?.find(r => r.state === 'pending') : undefined
  const approval = task?.state === 'waiting' ? review(task) : undefined
  const [rail, setRail] = useState(() => window.innerWidth >= 720)
  const [searching, setSearching] = useState(false)
  const [settings, setSettings] = useState<{ tab: SettingsTab; operation?: string; memory?: {task: string; text: string} } | null>(null)
  const [activity, setActivity] = useState(false)
  const [profiles, setProfiles] = useState<ModelProfile[]>([])
  const [preferences, setPreferences] = useState<Record<string, string>>({})
  const [notice, setNotice] = useState('')
  const [feedback, setFeedback] = useState('')
  const [answeredChoice, setAnsweredChoice] = useState<string>()
  const [busy, setBusy] = useState(false)
  const [doc, setDoc] = useState<DocumentData | null>(null)
  const [drafts, setDrafts] = useState(() => new Map<string, Draft>())
  const [acknowledged, setAcknowledged] = useState<Record<string, SteeringReceipt[]>>({})
  const thread = useRef<HTMLDivElement>(null)
  const follow = useRef(true)
  const mutating = useRef(false)
  const acceptedReviews = useRef(new Map<string, string>())
  const retries = useRef(new Map<string, { key: string; id: string; command?: Command }>())
  const staged = useRef(new WeakMap<File, { conversation: string; id: string }>())
  const pendingSends = useRef(new Map<string, Draft>())
  const undeliveredSends = useRef(new Map<string, Draft>())
  const activeId = useRef(work.id)
  activeId.current = work.id
  const room = chatRoom(task)
  const [newRoom, setNewRoom] = useState(() => crypto.randomUUID())
  const waitingForPeers = task?.state === 'waiting' && task.delegates?.some(d => ['accepted', 'running', 'waiting'].includes(d.state))
  const generating = task?.state === 'accepted' || task?.state === 'running' || Boolean(waitingForPeers)
  const store = work.info ? 'models:' + work.info.workspace : null
  const scope = room ?? chatRoom(work.tasks.find(row => row.id === work.id)) ?? work.id ?? 'new'
  const draft = drafts.get(scope) ?? emptyDraft
  const taskVersion = task ? Math.max(task.version, acknowledged[task.id]?.at(-1)?.version ?? 0) : 0
  const reviewSubmitted = Boolean(task && approval?.kind === 'action_approval' && acceptedReviews.current.get(task.id) === approval.request)
  const updatingReview = reviewSubmitted || Boolean(approval && task?.version !== taskVersion)
  const address = inputAddress(task, taskVersion)
  const canRestoreDraft = !busy && !readOnly && address === 'message'
  const expired = draft.address !== undefined && draft.address !== address
  const loading = Boolean(work.id && !task)
  const ownerConversation = work.info && !loading && !readOnly ? room ?? (!work.id ? newRoom : undefined) : undefined
  const folderSettings = useFolderAccess(ownerConversation)
  const reviewFolder = ownerConversation && !folderSettings.error ? folderSettings.pending ? undefined : folderSettings.access : null
  const available = work.info?.supports_chat ? profiles.filter(p => p.models.length > 0) : []
  const originalChoice = originalModel && JSON.stringify([originalModel.profile, originalModel.model])
  const pinned = preferences[scope]
  const defaultChoice = available[0] && JSON.stringify([available[0].id, available[0].models[0]])
  // A new draft or received message can adopt a configured default until the owner picks a model.
  const preference = generating && originalChoice ? originalChoice : pinned && pinned !== 'fixed' ? pinned :
    originalChoice ?? (!task || receivedTurn ? defaultChoice : undefined)
  const activeProfile = !readOnly ? available.find(p => p.models.some(m => JSON.stringify([p.id, m]) === preference)) : undefined
  const modelId = activeProfile?.models.find(m => JSON.stringify([activeProfile.id, m]) === preference)
  const selectedModel = activeProfile && modelId ? JSON.stringify([activeProfile.id, modelId]) : ''
  const controlsTask = Boolean(generating || (task?.state === 'waiting' && (!waitingOnlyOnModel(task) || !selectedModel)))
  const rooms = useMemo(() => {
    const entries = new Map<string, Summary>()
    for (const row of work.tasks) {
      const key = conversationKey(row)
      const latest = entries.get(key)
      if (latest) latest.goal = row.goal
      else entries.set(key, { ...row })
    }
    return [...entries.values()]
  }, [work.tasks])
  const roomSummary = room ? rooms.find(r => chatRoom(r) === room) : undefined
  const visibleTasks = useMemo(() => new Set(work.tasks.map(row => row.id)), [work.tasks])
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
    for (const row of work.tasks) {
      if (row.state === 'completed' || row.state === 'cancelled') pendingSends.current.delete(row.id)
    }
    if (!room || !canRestoreDraft) return
    let unsent: Draft | undefined
    for (const turn of work.turns) {
      const saved = pendingSends.current.get(turn.id)
      if (!saved || turn.state !== 'failed') continue
      pendingSends.current.delete(turn.id)
      if (turn.model_failure === 'undelivered') {
        unsent = { ...saved, address: undefined }
        undeliveredSends.current.set(turn.id, unsent)
      }
    }
    if (unsent) {
      const next = unsent
      setDrafts(current => draftInUse(current.get(room) ?? emptyDraft) ? current : new Map(current).set(room, next))
    }
  }, [canRestoreDraft, room, work.tasks, work.turns])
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
        if (!searching && document.querySelector('dialog[open]')) return
        event.preventDefault(); setSearching(open => !open)
      }
    }
    window.addEventListener('keydown', shortcut)
    return () => window.removeEventListener('keydown', shortcut)
  }, [doc, settings, activity, busy, searching])

  useEffect(() => {
    if (follow.current && thread.current) thread.current.scrollTop = thread.current.scrollHeight
  }, [task?.id, task?.cursor, acknowledged])
  function choose(id: string | null) {
    setDoc(null); setNotice(''); setFeedback(''); follow.current = true
    work.select(id)
    if (window.innerWidth < 720) setRail(false)
  }
  async function manageConversation(row: Summary, action: ConversationAction) {
    await request({ ManageConversation: { task: row.id, action } })
    const key = conversationKey(row)
    if (action === 'delete') {
      const ids = work.tasks.filter(item => conversationKey(item) === key).map(item => item.id)
      setDrafts(current => { const next = new Map(current); next.delete(key); return next })
      retries.current.delete(key)
      setAcknowledged(current => {
        const next = { ...current }
        for (const id of ids) delete next[id]
        return next
      })
      for (const id of ids) {
        acceptedReviews.current.delete(id)
        pendingSends.current.delete(id)
        undeliveredSends.current.delete(id)
      }
      setPreferences(current => {
        if (!(key in current)) return current
        const next = { ...current }
        delete next[key]
        if (store) localStorage.setItem(store, JSON.stringify(next))
        return next
      })
    }
    const current = work.tasks.find(item => item.id === activeId.current)
    if ((action === 'delete' || action === 'archive') && current && conversationKey(current) === key) {
      choose(rooms.find(item => conversationKey(item) !== key && !work.conversations?.[conversationKey(item)]?.archived)?.id ?? null)
    }
    work.reload(true)
  }
  async function mutate<Result extends object>(key: string, make: (id: string) => Command | Promise<Command>,
    submitted = false, received?: (result: Result) => void) {
    if (mutating.current) return false
    mutating.current = true
    setBusy(true); setNotice(''); setFeedback('')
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
        if (submitted && 'task' in result && typeof result.task === 'string') choose(result.task)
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
    setNotice(''); setFeedback('')
    updateDraft(current => ({ ...current, text, address: text.trim() ? current.address ?? address : undefined }))
  }
  function restoreUnsent(turn: Turn) {
    if (!canRestoreDraft || !turn.model_failure) return
    const saved = undeliveredSends.current.get(turn.id) ??
      (turn.model_failure === 'undelivered' ? pendingSends.current.get(turn.id) : undefined)
    const recovered = saved ? { ...saved, address: undefined } : { ...emptyDraft, text: turn.original_goal ?? turn.goal }
    updateDraft(current => draftInUse(current) ? current : recovered)
    if (!saved && turn.attachments?.length) setFeedback('已恢复文字。发送前请重新添加原附件。')
  }
  function steer(mode: SteeringMode, text: string) {
    const turn = task!
    return mutate<{ task: string; steering: SteeringReceipt }>(JSON.stringify(['steer', turn.id, taskVersion, mode, text]),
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
  async function send() {
    if (!work.info || busy || loading || readOnly || updatingReview) return
    const { text, collaboration } = draft
    if (!text.trim() && !draft.attachments.length) return
    const intent = routeMessage(task, taskVersion, work.info, Boolean(activeProfile), text, receivedTurn)
    if (expired && intent.kind !== 'status') {
      // Re-addressing is a local acknowledgement. No request leaves the composer on this send.
      updateDraft(current => ({ ...current, address }))
      const destination = openInput ? '回复当前问题' : task?.delivery?.state === 'pending' ? '处理当前的共享请求' :
        controlsTask ? '发送给目前的任务' : '作为新的对话消息'
      setNotice(`已保留草稿。再次发送将${destination}。`)
      return
    }
    let accepted: boolean
    if (intent.kind === 'notice') { setNotice(intent.text); return }
    if (intent.kind === 'status') {
      accepted = await mutate(JSON.stringify(['status', intent.task, text]), id => ({
        TaskStatus: { task: intent.task, conversation: intent.conversation, command_id: id, text },
      }))
    } else if (intent.kind === 'control') {
      const command = intent.command('')
      accepted = await mutate(JSON.stringify(command), intent.command)
      if (accepted && task?.id === activeId.current) {
        if ('Prioritize' in command) setFeedback(command.Prioritize.urgent ? '本轮将优先处理。' : '本轮已恢复普通优先级。')
        if ('Recheck' in command) setFeedback('已按原操作编号核对回执。')
      }
    } else if (intent.kind === 'steer') {
      if (!text.trim()) return
      accepted = await steer(intent.mode, text)
    } else {
      if (!activeProfile || !modelId || draft.pendingFiles ||
        (draft.attachments.length && (!work.info.supports_attachments || collaboration))) return
      const key = JSON.stringify(['chat', room, task?.id, activeProfile.id, modelId, text, collaboration,
        draft.attachments.map(a => a.id)])
      accepted = await mutate<{ task: string }>(key, async id => {
        const conversation = room ?? newRoom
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
          anchor: room ? task?.id : undefined,
          ...(collaboration && { coordinated: true, peer: collaboration.peers, allow_follow_up: collaboration.followUp }),
          ...(work.info?.supports_scoped_memory && { memory_topic: ['desktop.preferences'], session_memory_topic: ['desktop.preferences'] }),
          ...(work.info?.supports_workspace_actions && { workspace_actions: true }),
          ...(work.info?.supports_conversation_messages && { allow_conversation_messages: true }),
          attachment_ids: attachmentIds.length ? attachmentIds : undefined } }
      }, true, result => pendingSends.current.set(result.task, draft))
    }
    if (!accepted) return
    if (intent.kind === 'chat' && !room) setNewRoom(crypto.randomUUID())
    const sent = new Set(intent.kind === 'chat' ? draft.attachments.map(a => a.id) : [])
    updateDraft(current => ({ ...current, text: current.text === text ? '' : current.text,
      address: current.text === text ? undefined : current.address,
      collaboration: intent.kind === 'chat' ? undefined : current.collaboration,
      attachments: current.attachments.filter(a => !sent.has(a.id)),
      attachmentProblem: intent.kind === 'chat' && current.attachmentProblem === draft.attachmentProblem ? '' : current.attachmentProblem }))
  }
  const target = (id: string) => ({ task: task!.id, version: taskVersion, command_id: id })
  const key = (action: string) => [task?.id, taskVersion, action].join('/')
  function decideReview(request: string, choice: ReviewChoice) {
    if (!task || task.id !== activeId.current || readOnly || updatingReview || approval?.kind !== 'action_approval' ||
      request !== approval.request || acceptedReviews.current.get(task.id) === request) return
    const decision = (id: string) => ({ ReviewAction: { target: target(id), request, choice } })
    void mutate(JSON.stringify(decision('')), decision, false,
      () => acceptedReviews.current.set(task.id, request))
  }
  function showCall(id: string, operation: string) {
    if (task?.id === id && activeId.current === id && waitingReceipts(task).some(p => p.operation === operation && modelCall(p.action.tool))) {
      setSettings({ tab: 'diagnostics', operation })
    }
  }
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
  function previewDelivery() {
    const d = task?.delivery
    if (!task || !d || d.state !== 'pending' || !work.info) return
    setDoc({ title: '历史分享请求', path: work.info.workspace + '/shared/' + d.id + '.md', body: d.action.input })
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
    evidence: showSource, select: choose, canOpen: id => visibleTasks.has(id), preview: previewDelivery,
  }
  return <div className="workbench">
    <WindowBar rail={rail} toggleRail={() => setRail(open => !open)} search={() => { if (!busy) setSearching(true) }} error={setNotice}/>
    <div className={'shell' + (rail ? ' rail-open' : '') + (sidebar.resizing ? ' sidebar-resizing' : '')} style={sidebar.style}>
    <nav className="activity-bar" aria-label="活动栏">
      {work.info?.supports_collaboration && <button className="activity-inbox" type="button" aria-label="通知与跟进" title="通知与跟进"
        aria-haspopup="dialog" onClick={()=>setActivity(true)}><Bell size={19}/>{work.inbox.some(n=>!n.read) && <i aria-label="有未读通知"/>}</button>}
      <button type="button" className="settings-entry" title="设置" aria-label="设置" aria-haspopup="dialog"
        onClick={() => setSettings({ tab: 'models' })}><Settings size={18}/></button>
    </nav>
    {rail && <button className="scrim" aria-label="收起侧栏" onClick={() => setRail(false)}/>}
      <aside id="conversation-list" aria-label="会话侧栏" hidden={!rail}>
        <button className="new" aria-label="新对话" disabled={busy} onClick={() => choose(null)}><SquarePen size={16}/> 新对话</button>
        <WorkspaceFilesPanel attach={attachWorkspaceFile} disabled={busy || loading || readOnly}
          settings={ownerConversation ? folderSettings : undefined}/>
        <ConversationHistory rooms={rooms} index={work.info?.supports_conversation_management ? work.conversations : undefined} selected={room ?? work.id ?? undefined}
          disabled={busy} choose={choose} manage={manageConversation}/>
        <footer className="sidebar-footer"><div className="connection" title={work.info?.workspace}><i className={work.connection === '已连接' ? 'online' : ''}/>
          本地执行器<span>{work.connection}</span></div></footer>
        <div className="sidebar-resize" {...sidebar.separator}/>
      </aside>
    <main className={!work.id ? 'chat-empty' : undefined}><header className="top"><span className="crumb">对话</span><ChevronRight size={13}/>
      <h1>{roomSummary?.goal ?? (task ? title(task.goal) : work.id ? '读取委托中' : '新对话')}</h1>
      {task && roomSummary && roomSummary.id !== task.id && <button className="link" type="button" disabled={busy}
        onClick={() => choose(roomSummary.id)}>返回最新消息</button>}
      {task && <span className={'task-state state-' + task.state}>{approval?.kind === 'action_approval' ? '待确认' :
        approval?.kind === 'action_declined' || openInput ? '等你补充' : waitingForPeers ? '协作中' : task.outcome === 'not_sent' ? '未发送' : labels[task.state]}</span>}</header>
      <div className="thread" ref={thread} onScroll={e => { const t = e.currentTarget; follow.current = t.scrollHeight - t.scrollTop - t.clientHeight < 64 }}>
        {task && room ? <ChatConversation key={task.id} turns={turns} task={task} actions={actions} rooms={rooms} showCall={showCall} folderAccess={reviewFolder}
          inputChoices={openInput && !readOnly && task.version === taskVersion ? { request: openInput.id,
            disabled: busy || answeredChoice === openInput.id, select: value => {
              void mutate(JSON.stringify(['reply', task.id, task.version, openInput.id, value]),
                id => ({ Reply: { target: target(id), request: openInput.id, text: value } }), false,
                () => setAnsweredChoice(openInput.id))
            } } : undefined}
          saveMemory={!readOnly && work.info?.supports_scoped_memory ? turn =>
            setSettings({ tab: 'memory', memory: { task: turn.id, text: turn.original_goal ?? turn.goal } }) : undefined}
          restoreUnsent={canRestoreDraft && !draftInUse(draft) ? restoreUnsent : undefined}
          reviewControls={approval && !readOnly ? { disabled: busy || updatingReview, submitted: reviewSubmitted, decide: decideReview,
            stop: () => void mutate(key('cancel'), id => ({ Cancel: target(id) })) } : undefined}/> :
          task ? <Conversation task={task} actions={actions}/> :
          !work.id && <section className="welcome"><i className="moon welcome-moon" aria-hidden="true"/><h2>今天想做什么？</h2></section>}</div>
      {loading ? <div className="bottom" role="status" aria-label="正在读取对话"/> :
      readOnly && task ? <div className="bottom archive-footer"><p>{notice || work.problem || work.info?.executor_notice || (archived ? '这段对话已归档。' : '这条历史记录仅供查看。')}</p>
        {['accepted', 'running', 'waiting'].includes(task.state) && <button type="button" disabled={busy}
          onClick={() => void mutate(key('cancel'), id => ({ Cancel: target(id) }))}>停止任务</button>}
        {archived ? <button type="button" disabled={busy} onClick={() => void manageConversation(task, 'restore').catch(e => setNotice(String(e)))}>取消归档</button> :
          <button type="button" onClick={() => choose(null)}>开始新对话</button>}</div> :
      <Composer key={scope} loading={loading || !work.info} busy={busy || updatingReview}
        contextRoom={room ?? null} contextRevision={[task?.id, taskVersion, task?.state, task?.observations.length, selectedModel].join('/')}
        stop={generating ? () => void mutate(key('cancel'), id => ({ Cancel: target(id) })) : undefined}
        profiles={available} selectedModel={selectedModel} chooseModel={chooseModel} configureModel={() => setSettings({ tab: 'models' })}
        supportsAttachments={Boolean(work.info?.supports_attachments)} draft={draft} onText={writeDraft}
        controlsTask={controlsTask}
        expired={expired}
        onAttach={attachFiles} onRemove={id => {
          setNotice('')
          updateDraft(current => ({ ...current, attachments: current.attachments.filter(a => a.id !== id), attachmentProblem: '' }))
        }}
        notice={notice || work.problem || work.info?.executor_notice || (work.info && !work.info.supports_chat ? '当前执行器尚未接入模型 API。请在任务结束后重启 Lunima 的后台执行器。' :
          !selectedModel && available.length ? '此前选择的模型已不可用。请为下一条消息重新选择模型。' : '')}
        feedback={feedback} awaitingReply={Boolean(openInput)} reviewingAction={Boolean(approval)} onSend={send}/>}
    </main></div>
    {searching && <ConversationSearch tasks={rooms} index={work.conversations} choose={choose} close={() => setSearching(false)}/>}
    {settings && <Suspense fallback={null}><ConnectionSettings initialTab={settings.tab} initialDiagnosticOperation={settings.operation} changed={next => setProfiles(next.models)} close={() => setSettings(null)}
      memorySource={settings.memory ?? (!readOnly && work.info?.supports_scoped_memory && task && work.turns.some(t => t.id === task.id && t.origin === 'user')
        ? { task: task.id } : undefined)}
      collaboration={draft.collaboration} setCollaboration={value => updateDraft(current => ({ ...current, collaboration: value }))}
      canCollaborate={Boolean(work.info?.supports_collaboration && activeProfile)}
      conversationName={roomSummary?.goal ?? (task ? title(task.goal) : '新对话')}
      browserConversation={work.info?.supports_chat ? ownerConversation : undefined}
      peerRooms={rooms.filter(r => chatRoom(r) && chatRoom(r) !== room && !work.conversations?.[conversationKey(r)]?.archived)}/></Suspense>}
    {activity && <Suspense fallback={null}><ActivityCenter inbox={work.inbox} selection={activeProfile && modelId ? {profile:activeProfile.id,model:modelId} : undefined}
      close={()=>setActivity(false)} open={id=>{setActivity(false);choose(id)}} reload={work.reload}/></Suspense>}
    {doc && <Suspense fallback={<div className="loading" role="status">正在打开文档…</div>}>
      <DocumentView doc={doc} close={() => setDoc(null)} openSource={showSource}/></Suspense>}
  </div>
}

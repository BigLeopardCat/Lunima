import { Fragment, lazy, Suspense } from 'react'
import { BookmarkPlus } from 'lucide-react'
import { chatRoom, labels, modelForTurn, type Snapshot, type Summary, type Turn } from './client'
import { DeliveryCard, type Actions } from './Conversation'
import { modelCall, review, waitingReceipts } from './conversationInput'
import { SentAttachments } from './AttachmentList'
import PluginReview, { type ReviewControls } from './PluginReview'
import { ChatActions, LinkedText, timeDivider, Waiting } from './ChatActivity'
import type { FolderAccess } from './workspaceFiles'

const ChatMarkdown = lazy(() => import('./ChatMarkdown'))

interface Props {
  turns: Turn[]
  task: Snapshot
  rooms: Summary[]
  actions: Actions
  reviewControls?: ReviewControls
  folderAccess?: FolderAccess | null
  showCall: (task: string, operation: string) => void
  restoreUnsent?: (turn: Turn) => void
  inputChoices?: { request: string; disabled: boolean; select: (value: string) => void }
  saveMemory?: (turn: Turn) => void
}

export default function ChatConversation({ turns, task, rooms, actions, reviewControls, folderAccess, showCall, restoreUnsent, saveMemory, inputChoices }: Props) {
  let previous: number | undefined
  const stamp = (at?: number) => {
    const divider = timeDivider(at, previous)
    if (at) previous = at
    return divider
  }
  return <div className="conversation chat-thread">{turns.map(turn => {
    const current = turn.id === task.id
    const pending = turn.state === 'running' || turn.state === 'accepted'
    const waiting = current && turn.state === 'waiting'
    const savedQuestions = turn.input_requests ?? []
    const questions = (current && task.input_requests ? [
      ...savedQuestions.filter(q => q.version < task.version),
      ...task.input_requests.map(q => ({ ...savedQuestions.find(saved => saved.id === q.id), ...q, version: task.version })),
    ] : savedQuestions).filter(q => q.state !== 'withdrawn')
    const timeline = [
      ...(turn.steering ?? []).map(steering => ({ kind: 'steering' as const, version: steering.version, sequence: 0, steering })),
      ...questions.flatMap(q => [
        { kind: 'question' as const, version: q.version, sequence: q.question_sequence ?? 0, id: q.id, text: q.question, choices: q.choices },
        ...(q.reply ? [{ kind: 'reply' as const, version: q.version, sequence: q.reply_sequence ?? q.question_sequence ?? 0,
          id: q.id, text: q.reply }] : []),
      ]),
      ...(turn.status_exchanges ?? []).map(exchange => ({ kind: 'status' as const, version: exchange.version,
        sequence: exchange.sequence, exchange })),
    ].sort((a, b) => a.version - b.version || a.sequence - b.sequence)
    const askingUser = questions.some(q => q.state === 'pending')
    const waitingForPeers = waiting && task.delegates?.some(d => ['accepted', 'running', 'waiting'].includes(d.state))
    const receipts = current ? waitingReceipts(task).filter(p => waiting || modelCall(p.action.tool)) : []
    const approval = waiting ? review(task) : undefined
    const originalGoal = turn.original_goal ?? turn.goal
    const inbound = turn.origin === 'message'
    const sourceRoom = turn.source_conversation && rooms.find(r => chatRoom(r) === turn.source_conversation)
    return <section key={turn.id} className="exchange">
      {stamp(inbound ? turn.received_at_ms : turn.origin === 'finding' ? turn.answered_at_ms : turn.sent_at_ms)}
      {turn.model_failure === 'undelivered' ? <small className="turn-origin">消息未送达模型</small> :
        turn.origin === 'finding' ? <small className="turn-origin">Lunima 的发现</small> :
        turn.origin === 'follow_up' ? <div className="peer-question"><small>Lunima 主动跟进</small><p>{originalGoal}</p></div> :
        <div className={inbound ? 'received-message' : turn.origin === 'agent' ? 'peer-question' : 'user-message'}
          aria-label={inbound ? '跨会话消息' : turn.origin === 'agent' ? '协作请求' : '你的消息'}>
          {turn.origin === 'agent' && <small>收到协作请求</small>}
          {turn.attachments && turn.attachments.length > 0 && <SentAttachments items={turn.attachments}/>}
          <p className="bubble"><LinkedText text={originalGoal} rooms={rooms} open={actions.select}/></p>
          {inbound && (sourceRoom && actions.canOpen(sourceRoom.id)
            ? <button type="button" className="message-source" onClick={() => actions.select(sourceRoom.id)}>来源：{sourceRoom.goal}</button>
            : <small className="message-source">来源会话已不可用</small>)}
          {saveMemory && turn.origin === 'user' && !turn.model_failure && <button type="button" className="save-turn-memory"
            title="保存为记忆" aria-label="保存为记忆" onClick={() => saveMemory(turn)}><BookmarkPlus size={14}/></button>}
        </div>}
      {turn.earlier_questions_omitted && <p className="reply-status">部分较早的澄清记录未显示。</p>}
      {turn.earlier_statuses_omitted && <p className="reply-status">部分较早的任务状态问答未显示。</p>}
      {timeline.map(item => {
        if (item.kind === 'question') return <Fragment key={item.id}>{stamp(turn.input_times?.[item.sequence])}<div className="clarification model-reply" aria-label="Lunima 的问题">
          <Suspense fallback={<div className="plain-reply">{item.text}</div>}><ChatMarkdown text={item.text}/></Suspense>
          {current && inputChoices?.request === item.id && item.choices?.length ? <div className="input-choices" role="group" aria-label="回复选项">
            {item.choices.map(choice => <button key={choice.value} type="button" disabled={inputChoices.disabled}
              onClick={() => inputChoices.select(choice.value)}>{choice.label}</button>)}
          </div> : null}
        </div></Fragment>
        if (item.kind === 'reply') return <Fragment key={item.id + '/reply'}>{stamp(turn.input_times?.[item.sequence])}<div className="user-message" aria-label="你的回复">
          <p className="bubble">{item.text}</p>
        </div></Fragment>
        if (item.kind === 'status') return <div className="task-status-exchange" key={'status/' + item.sequence}>{stamp(item.exchange.at_ms)}
          <div className="user-message" aria-label="你的状态查询"><p className="bubble">{item.exchange.question}</p></div>
          <div className="model-reply plain-reply" role="status" aria-label="任务状态回复">{item.exchange.reply}</div>
        </div>
        const receipt = item.steering
        return <Fragment key={receipt.version}>{stamp(turn.steering_times?.[receipt.version])}<div className="user-message steering-message" aria-label={receipt.mode === 'append' ? '追加指令' : '新目标'}>
          <p className="bubble">{receipt.text}</p>
          <small role="status">{receipt.mode === 'append' ? '已追加指令' : '已采用新目标'} · 第 {receipt.version} 版
            {receipt.in_flight > 0 && ` · 接收时有 ${receipt.in_flight} 项在途动作待回执`}
            {receipt.retained_peers > 0 && ` · 保留 ${receipt.retained_peers} 项协作`}
            {receipt.withdrawn_peers > 0 && ` · 撤回 ${receipt.withdrawn_peers} 项协作`}</small>
        </div></Fragment>
      })}
      {!inbound && <ChatActions turn={turn} snapshot={current ? task : undefined}/>}
      {turn.artifact && turn.origin !== 'finding' && stamp(turn.answered_at_ms)}
      {!inbound && <div className="model-reply" aria-label="Lunima 的回复">
        {turn.artifact ? <Suspense fallback={<div className="plain-reply">{turn.artifact}</div>}><ChatMarkdown text={turn.artifact}/></Suspense> :
          pending && current && task.progress ? <div className="plain-reply">{task.progress}</div> :
          pending || waitingForPeers ? <Waiting label={waitingForPeers ? '等待协作者回复' : modelForTurn(turn) ? '等待模型回复' : labels[turn.state]}/> :
          !askingUser && !(waiting && receipts.length) && !approval && <p className="reply-status">{turn.problem ?? (waitingForPeers ? '等待协作者回复' : labels[turn.state])}</p>}
        {approval && <PluginReview key={approval.request} approval={approval} controls={reviewControls} folderAccess={folderAccess}/>}
        {turn.model_failure && restoreUnsent && <button className="link" type="button" onClick={() => restoreUnsent(turn)}>
          {turn.model_failure === 'undelivered' ? '恢复未送达的草稿' : '复制到输入框'}</button>}
        {!current && turn.state === 'waiting' && actions.canOpen(turn.id) &&
          <button className="link" type="button" onClick={() => actions.select(turn.id)}>打开待处理任务</button>}
        {current && task.requested_by && actions.canOpen(task.requested_by) && <button className="link" onClick={() => actions.select(task.requested_by!)}>查看发起对话</button>}
        {current && task.delegates?.map(d => actions.canOpen(d.task) ? <button className="delegate-row" key={d.task} onClick={() => actions.select(d.task)}>
          <strong>{d.agent === 'Lunima' ? rooms.find(r => chatRoom(r) === d.conversation)?.goal ?? d.agent : d.agent}</strong>
          <span>{d.question}</span><small>{labels[d.state]}</small></button> :
          <div className="delegate-row" key={d.task}><strong>{d.agent}</strong><span>{d.reply ?? d.question}</span><small>原对话已删除</small></div>)}
        {current && task.delivery && <DeliveryCard proposal={task.delivery} task={task} actions={actions}/>}
        {receipts.map(p => {
          const tool = p.action.tool
          if (modelCall(tool)) {
            const label = tool === 'model.plan' ? '模型规划' : '模型回复'
            const evidence = p.evidence?.replace(/\bHTTP 504\b(?!（网关超时）)/, 'HTTP 504（网关超时）')
            return <section className="model-receipt" key={p.operation} aria-label={`第 ${p.version} 版${label}回执`}>
              <h3>{label}的结果待核实</h3>
              <p className="reply-status">第 {p.version} 版 · {evidence ?? '正在等待原请求的回执。'}</p>
              <div className="card-actions"><button type="button" onClick={() => showCall(turn.id, p.operation)}>查看调用记录</button></div>
            </section>
          }
          return <p className="reply-status" key={p.operation}>
            {tool} 的结果待核实。{modelForTurn(turn) && `可回复「${receipts.length === 1 ? '核对原操作' : '核对操作 ' + p.operation}」。`}{p.evidence}
          </p>
        })}
      </div>}
    </section>
  })}</div>
}

import { lazy, Suspense } from 'react'
import { chatRoom, labels, modelForTurn, type Snapshot, type Summary, type Turn } from './client'
import { DeliveryCard, type Actions } from './Conversation'
import { review, waitingReceipts } from './conversationInput'
import { SentAttachments } from './AttachmentList'
import PluginReview, { type ReviewControls } from './PluginReview'

const ChatMarkdown = lazy(() => import('./ChatMarkdown'))

interface Props {
  turns: Turn[]
  task: Snapshot
  rooms: Summary[]
  actions: Actions
  reviewControls?: ReviewControls
}

export default function ChatConversation({ turns, task, rooms, actions, reviewControls }: Props) {
  return <div className="conversation chat-thread">{turns.map(turn => {
    const current = turn.id === task.id
    const pending = turn.state === 'running' || turn.state === 'accepted'
    const waiting = current && turn.state === 'waiting'
    const savedQuestions = turn.input_requests ?? []
    const questions = (current && task.input_requests ? [
      ...savedQuestions.filter(q => q.version < task.version),
      ...task.input_requests.map(q => ({ ...q, version: task.version })),
    ] : savedQuestions).filter(q => q.state !== 'withdrawn')
    const timeline = [...(turn.steering ?? []), ...questions].sort((a, b) => a.version - b.version)
    const askingUser = questions.some(q => q.state === 'pending')
    const waitingForPeers = waiting && task.delegates?.some(d => ['accepted', 'running', 'waiting'].includes(d.state))
    const receipts = waiting ? waitingReceipts(task) : []
    const approval = waiting ? review(task) : undefined
    const originalGoal = turn.original_goal ?? turn.goal
    return <section key={turn.id} className="exchange">
      {turn.origin === 'finding' ? <small className="turn-origin">Lunima 的发现</small> :
        turn.origin === 'follow_up' ? <div className="peer-question"><small>Lunima 主动跟进</small><p>{originalGoal}</p></div> :
        <div className={turn.origin === 'agent' ? 'peer-question' : 'user-message'} aria-label={turn.origin === 'agent' ? '协作请求' : '你的消息'}>
          {turn.origin === 'agent' && <small>收到协作请求</small>}
          {turn.attachments && turn.attachments.length > 0 && <SentAttachments items={turn.attachments}/>}
          <p className="bubble">{originalGoal}</p>
        </div>}
      {turn.earlier_questions_omitted && <p className="reply-status">部分较早的澄清记录未显示。</p>}
      {timeline.map(item => 'mode' in item ? <div key={item.version} className="user-message steering-message" aria-label={item.mode === 'append' ? '追加指令' : '新目标'}>
        <p className="bubble">{item.text}</p>
        <small role="status">{item.mode === 'append' ? '已追加指令' : '已采用新目标'} · 第 {item.version} 版
          {item.in_flight > 0 && ` · 接收时有 ${item.in_flight} 项在途动作待回执`}
          {item.retained_peers > 0 && ` · 保留 ${item.retained_peers} 项协作`}
          {item.withdrawn_peers > 0 && ` · 撤回 ${item.withdrawn_peers} 项协作`}</small>
      </div> : <div className="clarification" key={item.id}>
        <div className="model-reply" aria-label="Lunima 的问题">
          <Suspense fallback={<div className="plain-reply">{item.question}</div>}><ChatMarkdown text={item.question}/></Suspense>
        </div>
        {item.reply && <div className="user-message" aria-label="你的回复"><p className="bubble">{item.reply}</p></div>}
      </div>)}
      <div className="model-reply" aria-label="Lunima 的回复">
        {turn.artifact ? <Suspense fallback={<div className="plain-reply">{turn.artifact}</div>}><ChatMarkdown text={turn.artifact}/></Suspense> :
          pending && current && task.progress ? <div className="plain-reply">{task.progress}</div> :
          pending ? <p className="reply-progress" role="status"><i aria-hidden="true"/>{modelForTurn(turn) ? '等待模型回复' : labels[turn.state]}</p> :
          !askingUser && !receipts.length && !approval && <p className="reply-status">{turn.problem ?? (waitingForPeers ? '等待协作者回复' : labels[turn.state])}</p>}
        {approval && <PluginReview key={approval.request} approval={approval} controls={reviewControls}/>}
        {!current && turn.state === 'waiting' && actions.canOpen(turn.id) &&
          <button className="link" type="button" onClick={() => actions.select(turn.id)}>打开待处理任务</button>}
        {current && task.requested_by && actions.canOpen(task.requested_by) && <button className="link" onClick={() => actions.select(task.requested_by!)}>查看发起对话</button>}
        {current && task.delegates?.map(d => actions.canOpen(d.task) ? <button className="delegate-row" key={d.task} onClick={() => actions.select(d.task)}>
          <strong>{d.agent === 'Lunima' ? rooms.find(r => chatRoom(r) === d.conversation)?.goal ?? d.agent : d.agent}</strong>
          <span>{d.question}</span><small>{labels[d.state]}</small></button> :
          <div className="delegate-row" key={d.task}><strong>{d.agent}</strong><span>{d.reply ?? d.question}</span><small>原对话已删除</small></div>)}
        {current && task.delivery && <DeliveryCard proposal={task.delivery} task={task} actions={actions}/>}
        {receipts.map(p => <p className="reply-status" key={p.operation}>
          {p.action.tool} 的结果待核实。{modelForTurn(turn) && `可回复「${receipts.length === 1 ? '核对原操作' : '核对操作 ' + p.operation}」。`}{p.evidence}
        </p>)}
      </div>
    </section>
  })}</div>
}

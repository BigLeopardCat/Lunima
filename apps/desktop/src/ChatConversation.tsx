import { lazy, Suspense } from 'react'
import { chatRoom, labels, modelForTurn, type Snapshot, type Summary, type Turn } from './client'
import { DeliveryCard, type Actions } from './Conversation'
import { review, waitingReceipts } from './conversationInput'
import { SentAttachments } from './AttachmentList'

const ChatMarkdown = lazy(() => import('./ChatMarkdown'))

function reviewPreview(input: string) {
  try {
    const call = JSON.parse(input)
    if (typeof call?.operation === 'string') {
      return { name: call.operation, detail: JSON.stringify(call.arguments ?? {}, null, 2) }
    }
  } catch { /* Old host actions may use plain text. */ }
  return { name: '', detail: input }
}

interface Props {
  turns: Turn[]
  task: Snapshot
  rooms: Summary[]
  actions: Actions
}

export default function ChatConversation({ turns, task, rooms, actions }: Props) {
  return <div className="conversation chat-thread">{turns.map(turn => {
    const current = turn.id === task.id
    const pending = turn.state === 'running' || turn.state === 'accepted'
    const waiting = current && turn.state === 'waiting'
    const questions = current ? task.input_requests?.filter(q => q.state !== 'withdrawn') : undefined
    const askingUser = questions?.some(q => q.state === 'pending')
    const waitingForPeers = waiting && task.delegates?.some(d => ['accepted', 'running', 'waiting'].includes(d.state))
    const receipts = waiting ? waitingReceipts(task) : []
    const approval = waiting ? review(task) : undefined
    const preview = approval && reviewPreview(approval.action.input)
    const originalGoal = turn.original_goal ?? turn.goal
    return <section key={turn.id} className="exchange">
      {turn.origin === 'finding' ? <small className="turn-origin">Lunima 的发现</small> :
        turn.origin === 'follow_up' ? <div className="peer-question"><small>Lunima 主动跟进</small><p>{originalGoal}</p></div> :
        <div className={turn.origin === 'agent' ? 'peer-question' : 'user-message'} aria-label={turn.origin === 'agent' ? '协作请求' : '你的消息'}>
          {turn.origin === 'agent' && <small>收到协作请求</small>}
          {turn.attachments && turn.attachments.length > 0 && <SentAttachments items={turn.attachments}/>}
          <p className="bubble">{originalGoal}</p>
        </div>}
      {turn.steering?.map(receipt => <div key={receipt.version} className="user-message steering-message" aria-label={receipt.mode === 'append' ? '追加指令' : '新目标'}>
        <p className="bubble">{receipt.text}</p>
        <small role="status">{receipt.mode === 'append' ? '已追加指令' : '已采用新目标'} · 第 {receipt.version} 版
          {receipt.in_flight > 0 && ` · 接收时有 ${receipt.in_flight} 项在途动作待回执`}
          {receipt.retained_peers > 0 && ` · 保留 ${receipt.retained_peers} 项协作`}
          {receipt.withdrawn_peers > 0 && ` · 撤回 ${receipt.withdrawn_peers} 项协作`}</small>
      </div>)}
      <div className="model-reply" aria-label="Lunima 的回复">
        {questions?.map(q => <div className="clarification" key={q.id}>
          <p>{q.question}</p>{q.reply && <div className="user-message"><p className="bubble">{q.reply}</p></div>}
        </div>)}
        {turn.artifact ? <Suspense fallback={<div className="plain-reply">{turn.artifact}</div>}><ChatMarkdown text={turn.artifact}/></Suspense> :
          pending && current && task.progress ? <div className="plain-reply">{task.progress}</div> :
          pending ? <p className="reply-progress" role="status"><i aria-hidden="true"/>{modelForTurn(turn) ? '等待模型回复' : labels[turn.state]}</p> :
          !askingUser && !receipts.length && !approval && <p className="reply-status">{turn.problem ?? (waitingForPeers ? '等待协作者回复' : labels[turn.state])}</p>}
        {approval && preview && <section className="plugin-review" aria-label="插件操作确认">
          <strong>{approval.kind === 'action_approval' ? '请确认这次插件操作' : '已拒绝这次插件操作'}</strong>
          {preview.name && <div>{preview.name}</div>}
          <pre>{preview.detail}</pre>
          <p>{approval.kind === 'action_approval' ? '回复「确认执行」或「拒绝执行」。' : '可以修改目标或取消本轮。'}</p>
        </section>}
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

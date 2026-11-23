import { lazy, Suspense, useState } from 'react'
import { chatRoom, labels, type Snapshot, type Summary, type Turn } from './client'
import type { Actions } from './Conversation'
import { SentAttachments } from './AttachmentList'

const ChatMarkdown = lazy(() => import('./ChatMarkdown'))

interface Props {
  turns: Turn[]
  task: Snapshot
  rooms: Summary[]
  actions: Actions
  busy: boolean
  cooperative: boolean
  steeringEnabled: boolean
  prioritize: (urgent: boolean) => Promise<boolean>
  revise: (goal: string) => Promise<boolean>
}

export default function ChatConversation({ turns, task, rooms, actions, busy, cooperative, steeringEnabled, prioritize, revise }: Props) {
  const [editing, setEditing] = useState(false)
  const [goal, setGoal] = useState('')

  return <div className="conversation chat-thread">{turns.map(turn => {
    const current = turn.id === task.id
    const pending = turn.state === 'running' || turn.state === 'accepted'
    const waiting = current && turn.state === 'waiting'
    const questions = current ? task.input_requests?.filter(q => q.state !== 'withdrawn') : undefined
    const askingUser = questions?.some(q => q.state === 'pending')
    const waitingForPeers = waiting && task.delegates?.some(d => ['accepted', 'running', 'waiting'].includes(d.state))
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
          pending ? <p className="reply-progress" role="status"><i aria-hidden="true"/>等待模型回复</p> :
          !askingUser && <p className="reply-status">{turn.problem ?? (waitingForPeers ? '等待协作者回复' : labels[turn.state])}</p>}
        {current && task.requested_by && <button className="link" onClick={() => actions.select(task.requested_by!)}>查看发起对话</button>}
        {current && task.delegates?.map(d => <button className="delegate-row" key={d.task} onClick={() => actions.select(d.task)}>
          <strong>{d.agent === 'Lunima' ? rooms.find(r => chatRoom(r) === d.conversation)?.goal ?? d.agent : d.agent}</strong>
          <span>{d.question}</span><small>{labels[d.state]}</small></button>)}
        {(cooperative || steeringEnabled) && current && (pending || waiting) && <div className="task-controls">
          <button disabled={busy} onClick={() => setEditing(!editing)}>调整目标</button>
          {cooperative && <button disabled={busy} aria-pressed={Boolean(task.urgent)} onClick={() => void prioritize(!task.urgent)}>
            {task.urgent ? '恢复普通优先级' : '优先处理'}</button>}
          {editing && <form onSubmit={async e => {
            e.preventDefault()
            if (await revise(goal)) setEditing(false)
          }}>
            <input aria-label="新目标" required value={goal} onChange={e => setGoal(e.target.value)}/>
            <button disabled={busy || !goal.trim()}>采用新目标</button>
          </form>}
        </div>}
        {waiting && !waitingForPeers && <div className="receipt-actions">{task.pending_receipts?.map(p => <button key={p.operation}
          disabled={busy} onClick={() => actions.recheck(p.operation)}>核对原操作</button>)}
          <button disabled={busy} onClick={actions.cancel}>取消本轮</button></div>}
      </div>
    </section>
  })}</div>
}

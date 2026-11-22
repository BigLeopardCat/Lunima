import { lazy, Suspense } from 'react'
import { labels, type Snapshot, type Turn } from './client'
import type { Actions } from './Conversation'

const ChatMarkdown = lazy(() => import('./ChatMarkdown'))

export default function ChatConversation({ turns, task, actions, busy }: { turns: Turn[]; task: Snapshot; actions: Actions; busy: boolean }) {
  return <div className="conversation chat-thread">{turns.map(turn => {
    const pending = turn.state === 'running' || turn.state === 'accepted'
    const waiting = turn.id === task.id && turn.state === 'waiting'
    return <section key={turn.id} className="exchange">
      <div className="user-message" aria-label="你的消息"><p className="bubble">{turn.goal}</p></div>
      <div className="model-reply" aria-label="Lunima 的回复">
        {turn.artifact ? <Suspense fallback={<div className="plain-reply">{turn.artifact}</div>}><ChatMarkdown text={turn.artifact}/></Suspense> :
          pending ? <p className="reply-progress" role="status"><i aria-hidden="true"/>等待模型回复</p> :
          <p className="reply-status">{turn.problem ?? (waiting ? '还没有收到服务商的回执。' : labels[turn.state])}</p>}
        {waiting && <div className="receipt-actions">{task.pending_receipts?.map(p => <button key={p.operation}
          disabled={busy} onClick={() => actions.recheck(p.operation)}>核对原操作</button>)}
          <button disabled={busy} onClick={actions.cancel}>取消本轮</button></div>}
      </div>
    </section>
  })}</div>
}

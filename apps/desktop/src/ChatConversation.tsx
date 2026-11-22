import { labels, modelForTurn, type Snapshot, type Turn } from './client'
import type { Actions } from './Conversation'

export default function ChatConversation({ turns, task, actions, busy }: { turns: Turn[]; task: Snapshot; actions: Actions; busy: boolean }) {
  return <div className="conversation">{turns.map(turn => <section key={turn.id} className="exchange">
    <div className="user-message"><span className="msg-label">你</span><p className="bubble">{turn.goal}</p></div>
    <div className="agent-message"><span className="msg-label agent-label"><i className="moon small"/>Lunima <small>{modelForTurn(turn)?.model}</small></span>
      <p className="model-reply">{turn.artifact ?? turn.problem ?? (turn.state === 'running' || turn.state === 'accepted' ? '正在等待模型回复…' : labels[turn.state])}</p>
      {turn.id === task.id && ['accepted', 'running', 'waiting'].includes(turn.state) && <div className="card-actions">
        {turn.state === 'waiting' && task.pending_receipts?.map(p => <button key={p.operation} disabled={busy} onClick={() => actions.recheck(p.operation)}>核对原操作</button>)}
        <button disabled={busy} onClick={actions.cancel}>取消本轮</button></div>}
    </div></section>)}</div>
}

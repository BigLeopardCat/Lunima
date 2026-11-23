import { labels, type Delivery, type Snapshot } from './client'
import { FileText, FolderOutput } from 'lucide-react'
import { waitingReceipts } from './conversationInput'

export interface Actions {
  preview(): void; read(shared: boolean): void; evidence(name: string): void; select(id: string): void; canOpen(id: string): boolean
}

export function DeliveryCard({ proposal, task, actions }: {
  proposal: Delivery; task: Snapshot; actions: Actions
}) {
  const pending = proposal.state === 'pending'
  const approved = proposal.state === 'approved'
  const heading = pending ? '历史分享请求'
    : proposal.result ? '共享副本已交付' : approved ? '已同意分享' : proposal.state === 'declined' ? '已保留私稿' : '分享请求已撤回'
  return <section className="card delivery" aria-label="分享决定">
    <h3><FolderOutput size={16}/>{heading}</h3>
    {pending && <><div className="location">shared/{proposal.id}.md</div>
      <button className="link" onClick={actions.preview}>查看原请求全文</button></>}
    {approved && <div className="card-actions">
      {proposal.result && <button onClick={() => actions.read(true)}>打开共享副本</button>}
      {proposal.executor && proposal.executor !== task.id && actions.canOpen(proposal.executor) && <button className="quiet" onClick={() => actions.select(proposal.executor!)}>查看分享任务</button>}
      {proposal.task !== task.id && actions.canOpen(proposal.task) && <button className="quiet" onClick={() => actions.select(proposal.task)}>查看原委托</button>}
    </div>}
  </section>
}

export function Conversation({ task, actions }: { task: Snapshot; actions: Actions }) {
  const read = task.observations.filter(o => o.action.tool === 'document.read')
  const saved = task.observations.some(o => o.action.tool === 'draft.save')
  const hasEvidence = read.some(o => o.action.resource === 'B')
  const pending = waitingReceipts(task)
  const awaitingInput = task.input_requests?.some(r => r.state === 'pending')
  const receivedInput = task.input_requests?.some(r => r.state === 'answered')
  return <div className="conversation">
    <div className="user-message"><span className="msg-label">你 · 委托 v{task.version}</span><p className="bubble">{task.goal}</p></div>
    {task.input_requests?.filter(r => r.state !== 'pending').map(r => <div className="exchange" key={r.id}>
      <div className="agent-message"><span className="msg-label agent-label"><i className="moon small"/>Lunima</span><p>{r.question}</p></div>
      {r.reply !== null && <div className="user-message"><span className="msg-label">你 · 补充</span><p className="bubble">{r.reply}</p></div>}
    </div>)}
    <section className="agent-message"><span className="msg-label agent-label"><i className="moon small"/>Lunima</span>
      {saved ? <><p>{receivedInput ? '比较稿已经整理好了。材料原文和你补充的情况已分别标明。' : '比较稿已经整理好了。甲的离线编辑有明确依据，乙的日常离线能力仍待确认。'}</p>
        <div className="card file-card"><span className="file-icon"><FileText size={20}/></span><div><h3>甲、乙方案比较草稿</h3><small>Markdown · 私有草稿</small></div>
          <button onClick={() => actions.read(false)}>打开草稿</button></div></>
        : !pending.length && <p>{task.problem ?? labels[task.state]}</p>}
      {(task.state === 'accepted' || task.state === 'running' || awaitingInput) && task.pending_receipts?.map(p =>
        <small key={p.operation}>{p.action.tool} · {p.action.resource}</small>)}
      {read.length > 0 && <div className="sources"><span>依据</span>{read.map(o => <button key={o.action.resource}
        onClick={() => actions.evidence(o.action.resource)}>{o.action.resource === 'A' ? '甲方案' : '乙方案'} ↗</button>)}</div>}
      {task.delivery && <DeliveryCard proposal={task.delivery} task={task} actions={actions}/>}
      {pending.map(p => <section className="card" key={p.operation}><h3>结果待核实</h3><p>{p.evidence}</p></section>)}
    </section>
    {task.answers?.map((answer, i) => <div className="exchange" key={i}>
      <div className="user-message"><span className="msg-label">你 · v{answer.version}</span><p className="bubble">{answer.question}</p></div>
      <div className="agent-message"><span className="msg-label agent-label"><i className="moon small"/>Lunima</span>
        <p>{answer.text}</p>{answer.version === task.version && hasEvidence && <button className="link" onClick={() => actions.evidence('B')}>来源 · 乙方案 / 登录</button>}</div>
    </div>)}
  </div>
}

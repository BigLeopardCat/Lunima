import { labels, question, type Delivery, type Snapshot } from './client'
import { FileText, FolderOutput } from 'lucide-react'

export interface Actions {
  preview(): void; decline(): void; read(shared: boolean): void; evidence(name: string): void
  revise(): void; cancel(): void; explain(): void; recheck(operation: string): void
  release(): void; select(id: string): void
}

function DeliveryCard({ proposal, task, actions, busy }: {
  proposal: Delivery; task: Snapshot; actions: Actions; busy: boolean
}) {
  const pending = proposal.state === 'pending'
  const approved = proposal.state === 'approved'
  const heading = pending ? proposal.required ? '确认共享交付' : '要留一份共享副本吗？'
    : proposal.result ? '共享副本已交付' : approved ? '已同意分享' : proposal.state === 'declined' ? '已保留私稿' : '分享请求已撤回'
  return <section className="card delivery" aria-label="分享决定">
    <h3><FolderOutput size={16}/>{heading}</h3>
    {pending && <><p>{proposal.required ? '你要求交付到本机共享目录。请核对写入位置和全文。' : '你的私稿已经交付。如果还需要共享，我可以把同一版本放进本机共享目录。'}</p>
      <div className="location">shared/{proposal.id}.md</div>
      <div className="card-actions"><button className="primary" disabled={busy} onClick={actions.preview}>核对分享内容</button>
        <button className="quiet" disabled={busy} onClick={actions.decline}>拒绝分享</button></div></>}
    {proposal.state === 'declined' && proposal.required && <><p>原委托要求共享，你可以改为只交私稿，也可以结束这项委托。</p>
      <div className="card-actions"><button disabled={busy} onClick={actions.revise}>改为只交私稿</button>
        <button className="quiet" disabled={busy} onClick={actions.cancel}>取消委托</button></div></>}
    {proposal.state === 'declined' && !proposal.required && <p>私稿仍可打开，这项委托已完成。</p>}
    {approved && <div className="card-actions">
      {proposal.result && <button onClick={() => actions.read(true)}>打开共享副本</button>}
      {proposal.executor && proposal.executor !== task.id && <button className="quiet" onClick={() => actions.select(proposal.executor!)}>查看分享任务</button>}
      {proposal.task !== task.id && <button className="quiet" onClick={() => actions.select(proposal.task)}>查看原委托</button>}
    </div>}
  </section>
}

export function Conversation({ task, actions, busy }: { task: Snapshot; actions: Actions; busy: boolean }) {
  const read = task.observations.filter(o => o.action.tool === 'document.read')
  const saved = task.observations.some(o => o.action.tool === 'draft.save')
  const hasEvidence = read.some(o => o.action.resource === 'B')
  const pending = task.pending_receipts?.filter(p => p.evidence) ?? []
  const checkpoint = task.state === 'waiting' && task.problem?.startsWith('paused before')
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
        : <p>{task.problem ?? (task.state === 'running' || task.state === 'accepted' ? '正在处理这项委托。' : labels[task.state])}</p>}
      {(task.state === 'accepted' || task.state === 'running' || awaitingInput) && <div className="card-actions">
        {task.pending_receipts?.map(p => <small key={p.operation}>{p.action.tool} · {p.action.resource}</small>)}
        <button className="quiet" onClick={actions.cancel} disabled={busy}>取消委托</button></div>}
      {read.length > 0 && <div className="sources"><span>依据</span>{read.map(o => <button key={o.action.resource}
        onClick={() => actions.evidence(o.action.resource)}>{o.action.resource === 'A' ? '甲方案' : '乙方案'} ↗</button>)}</div>}
      {task.delivery && <DeliveryCard proposal={task.delivery} task={task} actions={actions} busy={busy}/>}
      {checkpoint && <div className="card-actions"><button onClick={actions.release} disabled={busy}>继续写入草稿</button>
        <button className="quiet" onClick={actions.cancel} disabled={busy}>取消委托</button></div>}
      {pending.map(p => <section className="card" key={p.operation}><h3>结果待核实</h3><p>{p.evidence}</p>
        <button onClick={() => actions.recheck(p.operation)} disabled={busy}>核对原操作</button></section>)}
    </section>
    {task.answers?.map((answer, i) => <div className="exchange" key={i}>
      <div className="user-message"><span className="msg-label">你 · v{answer.version}</span><p className="bubble">{answer.question}</p></div>
      <div className="agent-message"><span className="msg-label agent-label"><i className="moon small"/>Lunima</span>
        <p>{answer.text}</p>{answer.version === task.version && hasEvidence && <button className="link" onClick={() => actions.evidence('B')}>来源 · 乙方案 / 登录</button>}</div>
    </div>)}
    {hasEvidence && !awaitingInput && !receivedInput && !task.answers?.some(a => a.version === task.version) &&
      <button className="suggest-followup" onClick={actions.explain} disabled={busy}>{question} ↗</button>}
  </div>
}

import { useState } from 'react'
import { integrate, type Connections } from './integrationClient'

export default function AgentSettings({ saved, busy, apply, run, notify }: {
  saved: Connections['instructions']; busy: boolean; apply: (value: Connections) => void
  run: (work: () => Promise<void>) => Promise<void>; notify: (message: string) => void
}) {
  const [text, setText] = useState(saved.text)
  return <>
    <div className="provider-heading"><h3>智能体</h3></div>
    <form onSubmit={event => {
      event.preventDefault()
      void run(async () => {
        const next = await integrate<Connections>({ action: 'save_instructions', text, previous: saved.revision })
        apply(next)
        notify('系统指令已保存。')
      })
    }}>
      <label htmlFor="agent-system-instructions">系统指令</label>
      <textarea id="agent-system-instructions" value={text} onChange={event => setText(event.target.value)} rows={7} maxLength={8000}/>
      <p className="field-help">随本工作区的下一次模型请求发送，切换模型也会沿用。留空可恢复默认。</p>
      <div className="settings-actions"><button className="primary" disabled={busy || text.trim() === saved.text}>保存系统指令</button></div>
    </form>
  </>
}

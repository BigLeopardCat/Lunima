import { useState } from 'react'
import { integrate, type Connections } from './integrationClient'

export default function AgentSettings({ saved, busy, apply, run, notify }: {
  saved: Connections['instructions']; busy: boolean; apply: (value: Connections) => void
  run: (work: () => Promise<void>) => Promise<void>; notify: (message: string) => void
}) {
  const [text, setText] = useState(saved.text)
  const save = (value: string) => run(async () => {
    const next = await integrate<Connections>({ action: 'save_instructions', text: value, previous: saved.revision })
    apply(next)
    notify('系统指令已保存。')
  })
  return <>
    <div className="provider-heading"><h3>智能体</h3></div>
    <form onSubmit={event => {
      event.preventDefault()
      void save(text)
    }}>
      <label htmlFor="agent-system-instructions">系统指令</label>
      <textarea id="agent-system-instructions" value={text} placeholder={saved.default_text} onChange={event => setText(event.target.value)} rows={7} maxLength={8000}/>
      <p className="field-help">桌面对话和 QQ 从下一轮起共用此设置。当前使用{saved.text ? '自定义指令' : '泠月喵的默认人设'}。</p>
      <div className="settings-actions"><button className="primary" disabled={busy || text.trim() === saved.text}>保存系统指令</button>
        {saved.text && <button type="button" disabled={busy} onClick={() => void save('')}>恢复泠月喵</button>}
      </div>
    </form>
  </>
}

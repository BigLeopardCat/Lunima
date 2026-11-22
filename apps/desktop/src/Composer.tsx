import { useId, useRef, useState } from 'react'
import { ArrowUp, Plus, Square } from 'lucide-react'
import type { Workspace } from './client'
import type { ModelProfile } from './integrationClient'
import ModelPicker from './ModelPicker'

export default function Composer({ templates, busy, notice, problem, awaitingReply, onSend, clearNotice,
  profiles, selectedModel, chooseModel, supportsChat, stop }: {
  templates: Workspace['templates']; busy: boolean; notice: string; problem: string; awaitingReply: boolean
  profiles: ModelProfile[]; selectedModel: string; chooseModel: (value: string) => void; supportsChat: boolean
  onSend: (message: string) => Promise<boolean>; clearNotice: () => void
  stop?: () => void
}) {
  const [text, setText] = useState('')
  const [samples, setSamples] = useState(false)
  const sampleId = useId()
  const input = useRef<HTMLTextAreaElement>(null)
  const composing = useRef(false)
  const local = selectedModel === 'fixed'
  async function send() {
    if (text.trim() && !busy && await onSend(text)) setText('')
  }
  function pick(prompt: string) {
    setText(prompt); setSamples(false); clearNotice(); input.current?.focus()
  }
  return <div className="bottom">
    {(notice || problem) && <p className="notice" role="alert">{notice || problem}</p>}
    <form className="composer" onSubmit={e => { e.preventDefault(); void send() }}>
      <textarea ref={input} autoFocus aria-label="消息" rows={2} placeholder={awaitingReply ? '回复 Lunima 的问题…' : '给 Lunima 发消息…'}
        value={text} onChange={e => setText(e.target.value)} onCompositionStart={() => { composing.current = true }}
        onCompositionEnd={() => { composing.current = false }} onKeyDown={e => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && !composing.current && e.nativeEvent.keyCode !== 229) {
            e.preventDefault(); void send()
          }
        }}/>
      <div className="composer-actions">
        {local && !awaitingReply && templates.length > 0 && <button className="sample-toggle" type="button" aria-expanded={samples} aria-controls={sampleId}
          onClick={() => setSamples(!samples)}><Plus size={17}/>示例任务</button>}
        <ModelPicker profiles={supportsChat ? profiles : []} value={selectedModel} disabled={awaitingReply}
          choose={value => { setSamples(false); chooseModel(value) }}/>
        {stop ? <button className="send" type="button" onClick={stop} title="停止回复" aria-label="停止回复"><Square size={13} fill="currentColor"/></button> :
          <button className="send" aria-label="发送消息" disabled={busy || !text.trim() || (local && !templates.length)}><ArrowUp size={18}/></button>}
      </div>
      {local && !awaitingReply && samples && <div className="presets" id={sampleId} aria-label="示例任务">{templates.map(t =>
        <button type="button" key={t.goal} disabled={busy} onClick={() => pick(t.prompt)}>{t.title}</button>)}</div>}
    </form>
  </div>
}

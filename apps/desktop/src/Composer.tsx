import { useRef, useState } from 'react'
import { ArrowUp, ChevronDown, Cpu } from 'lucide-react'
import type { Workspace } from './client'
import type { ModelProfile } from './integrationClient'

export default function Composer({ templates, busy, notice, problem, inConversation, awaitingReply, onSend, clearNotice,
  profiles, selectedModel, chooseModel, configure, supportsChat }: {
  templates: Workspace['templates']; busy: boolean; notice: string; problem: string; inConversation: boolean
  awaitingReply: boolean
  profiles: ModelProfile[]; selectedModel: string; chooseModel: (value: string) => void; configure: () => void; supportsChat: boolean
  onSend: (message: string) => Promise<boolean>; clearNotice: () => void
}) {
  const [text, setText] = useState('')
  const input = useRef<HTMLTextAreaElement>(null)
  const composing = useRef(false)
  const pick = (prompt: string) => { setText(prompt); clearNotice(); input.current?.focus() }
  async function send() {
    if (text.trim() && !busy && await onSend(text)) setText('')
  }
  return (
      <div className="bottom">
        {(notice || problem) && <p className="notice" role="alert">{notice || problem}</p>}
        {selectedModel === 'fixed' && !awaitingReply && (!inConversation || notice) && templates.length > 0 && <div className="presets" aria-label="样例委托">{templates.map(t =>
          <button key={t.goal} disabled={busy} onClick={() => pick(t.prompt)}>{t.title}</button>)}</div>}
        <form className="composer" onSubmit={e => { e.preventDefault(); send() }}>
          <textarea ref={input} autoFocus aria-label="消息" rows={2} placeholder={awaitingReply ? '回复 Lunima 的问题…' : selectedModel !== 'fixed' ? '给 Lunima 发消息…' : inConversation ? '追问乙方案的离线依据…' : '选择一项委托，或输入样例要求…'} value={text}
            onChange={e => setText(e.target.value)} onCompositionStart={() => { composing.current = true }}
            onCompositionEnd={() => { composing.current = false }} onKeyDown={e => {
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && !composing.current && e.nativeEvent.keyCode !== 229) {
                e.preventDefault(); send()
              }
            }}/>
          <div className="composer-actions"><label className="model"><Cpu size={13}/>
            <select aria-label="对话模型" value={selectedModel} disabled={awaitingReply} onChange={e => e.target.value === 'configure' ? configure() : chooseModel(e.target.value)}>
              <option value="fixed">本地固定模型</option>
              {profiles.map(p => <optgroup key={p.id} label={p.name} disabled={!supportsChat}>{p.models.map(m =>
                <option key={m} value={JSON.stringify([p.id, m])}>{m}</option>)}</optgroup>)}
              <option value="configure">配置模型 API…</option>
            </select><ChevronDown size={12}/></label><small>Enter 发送 · Shift + Enter 换行</small>
            <button className="send" aria-label="发送消息" disabled={busy || !templates.length || !text.trim()}><ArrowUp size={17}/></button></div>
        </form>
      </div>
  )
}

import { useRef, useState } from 'react'
import { ArrowUp, Cpu } from 'lucide-react'
import type { Workspace } from './client'

export default function Composer({ templates, busy, notice, problem, inConversation, awaitingReply, onSend, clearNotice }: {
  templates: Workspace['templates']; busy: boolean; notice: string; problem: string; inConversation: boolean
  awaitingReply: boolean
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
        {!awaitingReply && (!inConversation || notice) && templates.length > 0 && <div className="presets" aria-label="样例委托">{templates.map(t =>
          <button key={t.goal} disabled={busy} onClick={() => pick(t.prompt)}>{t.title}</button>)}</div>}
        <form className="composer" onSubmit={e => { e.preventDefault(); send() }}>
          <textarea ref={input} autoFocus aria-label="消息" rows={2} placeholder={awaitingReply ? '回复灵越的问题…' : inConversation ? '追问乙方案的离线依据…' : '选择一项委托，或输入样例要求…'} value={text}
            onChange={e => setText(e.target.value)} onCompositionStart={() => { composing.current = true }}
            onCompositionEnd={() => { composing.current = false }} onKeyDown={e => {
              if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && !composing.current && e.nativeEvent.keyCode !== 229) {
                e.preventDefault(); send()
              }
            }}/>
          <div className="composer-actions"><span className="model"><Cpu size={13}/> 本地固定模型</span><small>Enter 发送 · Shift + Enter 换行</small>
            <button className="send" aria-label="发送消息" disabled={busy || !templates.length || !text.trim()}><ArrowUp size={17}/></button></div>
        </form>
      </div>
  )
}

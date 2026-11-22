import { useEffect, useRef, useState } from 'react'
import { CornerDownLeft, MessageSquare, Search, SquarePen } from 'lucide-react'
import { labels, title, type Summary } from './client'

export default function ConversationSearch({ tasks, choose, close }: {
  tasks: Summary[]; choose: (id: string | null) => void; close: () => void
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const [text, setText] = useState('')
  const [index, setIndex] = useState(0)
  const query = text.toLocaleLowerCase().trim()
  const rows = tasks.filter(t => (t.goal + title(t.goal)).toLocaleLowerCase().includes(query))
    .map(t => ({ id: t.id as string | null, label: title(t.goal), hint: labels[t.state] }))
  if (!query || '新对话'.includes(query)) rows.unshift({ id: null, label: '新对话', hint: '' })
  const selected = Math.min(index, rows.length - 1)
  useEffect(() => { const d = dialog.current; d?.showModal(); return () => d?.close() }, [])
  useEffect(() => { dialog.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' }) }, [selected])
  const pick = (id: string | null) => { close(); choose(id) }
  return <dialog className="palette" aria-label="搜索对话" ref={dialog} onCancel={close}>
    <div className="palette-query"><Search size={18}/><input autoFocus aria-label="搜索会话名称或委托内容" placeholder="搜索会话名称或委托内容…"
      role="combobox" aria-controls="conversation-results" aria-expanded aria-activedescendant={selected >= 0 ? 'result-' + selected : undefined}
      value={text} onChange={e => { setText(e.target.value); setIndex(0) }} onKeyDown={e => {
        if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return
        if (e.key === 'ArrowDown') { e.preventDefault(); setIndex(Math.min(selected + 1, rows.length - 1)) }
        if (e.key === 'ArrowUp') { e.preventDefault(); setIndex(Math.max(0, selected - 1)) }
        if (e.key === 'Enter' && rows[selected]) { e.preventDefault(); pick(rows[selected].id) }
      }}/><button onClick={close} aria-label="关闭搜索"><kbd>Esc</kbd></button></div>
    <div className="palette-results" id="conversation-results" role="listbox" aria-label="匹配的会话">
      {rows.map((r, i) => <button role="option" aria-selected={selected === i} id={'result-' + i} key={r.id ?? 'new'} onClick={() => pick(r.id)}>
        {r.id ? <MessageSquare size={15}/> : <SquarePen size={15}/>}<span>{r.label}</span><small>{r.hint}</small>
        {selected === i && <CornerDownLeft size={13}/>}</button>)}
      {!rows.length && <p>没有匹配的会话</p>}
    </div>
  </dialog>
}

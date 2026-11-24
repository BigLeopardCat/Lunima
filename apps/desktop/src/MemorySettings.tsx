import { useEffect, useRef, useState } from 'react'
import { BookmarkPlus, Pencil, Trash2 } from 'lucide-react'
import { request, type MemoryEntry, type MemoryScope } from './client'

export const PREFERENCES = 'desktop.preferences'
export interface MemorySource { task: string; text?: string }

export default function MemorySettings({ source, account }: { source?: MemorySource; account?: string }) {
  const [where, setWhere] = useState('conversation')
  const topic = where === 'qq' && account ? 'qq.operator.' + account : PREFERENCES
  const scope: MemoryScope = where === 'conversation' ? 'conversation' : 'subject'
  return <>
    <div className="provider-heading"><h3>记忆</h3></div>
    {source ? <>
      <label>使用范围<select value={where} onChange={e => setWhere(e.target.value)}>
        <option value="conversation">仅此对话</option><option value="subject">我的桌面对话</option>
        {account && <option value="qq">这个 QQ 机器人的运营偏好</option>}
      </select></label>
      <p className="field-help">{where === 'qq' ? 'Lunima 判断是否提醒你时会参考这些偏好。对外回复使用单独的上下文。' :
        where === 'conversation' ? '保存在这里的内容可供本对话后续回复参考。' : '当前工作区中，你与 Lunima 的其他桌面对话也可以参考这些内容。'}</p>
      <MemoryList key={scope + topic + source.task} source={source} scope={scope} topic={topic}/>
    </> : <p className="field-help">打开一个可编辑的对话，从你发过的消息开始保存记忆。</p>}
  </>
}

function MemoryList({ source, scope, topic }: { source: MemorySource; scope: MemoryScope; topic: string }) {
  const [entries, setEntries] = useState<MemoryEntry[]>([])
  const [editor, setEditor] = useState<{ key: string; value: string; revision: number } | null>(() =>
    source.text ? { key: crypto.randomUUID(), value: source.text, revision: 0 } : null)
  const [notice, setNotice] = useState('')
  const [busy, setBusy] = useState(false)
  const [ready, setReady] = useState(false)
  const [refresh, reload] = useState(0)
  const [removing, setRemoving] = useState<string>()
  const action = useRef<{ spec: string; id: string } | null>(null)
  const saving = useRef(false)
  useEffect(() => {
    let live = true
    setReady(false)
    async function read() {
      const all: MemoryEntry[] = []
      let page: MemoryEntry[]
      do {
        page = await request<MemoryEntry[]>({ Memories: { task: source.task, topic, scope, after: all.at(-1)?.key } })
        all.push(...page)
      } while (live && page.length === 100)
      if (live) { setEntries(all); setReady(true) }
    }
    void read().catch(e => { if (live) setNotice(String(e)) })
    return () => { live = false }
  }, [source.task, scope, topic, refresh])

  async function save(key: string, revision: number, value?: string) {
    if (saving.current || !ready) return
    saving.current = true
    setBusy(true); setNotice('')
    const spec = JSON.stringify([scope, topic, key, revision, value])
    if (action.current?.spec !== spec) action.current = { spec, id: crypto.randomUUID() }
    const target = { task: source.task, scope, topic, key, revision, command_id: action.current.id }
    try {
      await request(value === undefined ? { Forget: { target } } : { Remember: { target, value } })
      setEditor(null); setRemoving(undefined)
      setNotice(value === undefined ? '已忘记，下次召回时生效。' : '已保存记忆。')
      reload(n => n + 1)
    } catch (e) { setNotice(String(e)); reload(n => n + 1) }
    finally { saving.current = false; setBusy(false) }
  }
  const disabled = busy || !ready
  const oversized = editor && new TextEncoder().encode(editor.value.trim()).length > 2048
  return <div className="memory-list">
    {entries.map(row => <div className="memory-row" key={row.key}>
      <span>{row.value}</span>
      <button type="button" title="编辑记忆" aria-label="编辑记忆" disabled={disabled} onClick={() => { setEditor(row); setRemoving(undefined) }}><Pencil size={15}/></button>
      {removing === row.key ? <><button type="button" disabled={disabled} onClick={() => void save(row.key, row.revision)}>确认忘记</button>
        <button type="button" disabled={busy} onClick={() => setRemoving(undefined)}>取消</button></> :
        <button type="button" title="忘记这条记忆" aria-label="忘记这条记忆" disabled={disabled} onClick={() => { setRemoving(row.key); setEditor(null) }}><Trash2 size={15}/></button>}
    </div>)}
    {editor ? <form onSubmit={e => { e.preventDefault(); void save(editor.key, editor.revision, editor.value.trim()) }}>
      <label>记忆内容<textarea autoFocus rows={3} value={editor.value} disabled={busy} onChange={e => setEditor({ ...editor, value: e.target.value })}/></label>
      {oversized && <p role="status">这条记忆超过 2048 字节，请精简后保存。</p>}
      <div className="settings-actions"><button className="primary" type="submit" disabled={disabled || !editor.value.trim() || Boolean(oversized)}>保存记忆</button>
        <button type="button" disabled={busy} onClick={() => setEditor(null)}>取消</button></div>
    </form> : <button type="button" disabled={disabled} onClick={() => { setRemoving(undefined); setEditor({ key: crypto.randomUUID(), value: '', revision: 0 }) }}><BookmarkPlus size={15}/> 添加记忆</button>}
    {notice && <p role="status">{notice}</p>}
  </div>
}

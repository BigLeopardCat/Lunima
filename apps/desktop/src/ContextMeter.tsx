import { useEffect, useId, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'

interface Usage {
  window_tokens: number
  reserve_tokens: number
  estimated_input_tokens: number | null
  provider_input_tokens: number | null
  provider_output_tokens: number | null
  sent_window_tokens: number | null
  compressed_messages: number
  history_limited: boolean
}

const sizes = [8, 16, 32, 64, 128, 256, 512]
const amount = (n: number) => n < 1024 ? String(n) : (n / 1024).toLocaleString(undefined, {maximumFractionDigits: 1}) + 'K'

export default function ContextMeter({room, revision, draft}: {room: string | null; revision: string; draft: string}) {
  const [usage, setUsage] = useState<Usage>()
  const [error, setError] = useState('')
  const [editing, setEditing] = useState(false)
  const [saving, setSaving] = useState(false)
  const sequence = useRef(0)
  const ref = useRef<HTMLDivElement>(null)
  const button = useRef<HTMLButtonElement>(null)
  const tip = useId()
  useEffect(() => {
    if (saving) return
    const id = ++sequence.current
    void invoke<Usage>('model_context', {conversation: room}).then(value => {
      if (sequence.current === id) { setUsage(value); setError('') }
    }, () => { if (sequence.current === id) setError('暂时无法读取上下文用量') })
    return () => { if (sequence.current === id) ++sequence.current }
  }, [room, revision, saving])
  useEffect(() => {
    if (!editing) return
    function outside(e: PointerEvent) { if (!ref.current?.contains(e.target as Node)) setEditing(false) }
    function escape(e: KeyboardEvent) {
      if (e.key === 'Escape') { e.stopPropagation(); setEditing(false); button.current?.focus() }
    }
    document.addEventListener('pointerdown', outside)
    document.addEventListener('keydown', escape, true)
    return () => { document.removeEventListener('pointerdown', outside); document.removeEventListener('keydown', escape, true) }
  }, [editing])
  async function change(value: number) {
    const id = ++sequence.current
    setSaving(true)
    try {
      const next = await invoke<Usage>('model_context', { conversation: room, windowTokens: value })
      if (sequence.current === id) { setUsage(next); setError(''); setEditing(false); button.current?.focus() }
    } catch { if (sequence.current === id) setError('上下文窗口保存失败') }
    finally { if (sequence.current === id) setSaving(false) }
  }
  const window = usage?.window_tokens
  const currentUsage = usage && usage.sent_window_tokens === window ? usage : undefined
  const last = currentUsage?.provider_input_tokens ?? currentUsage?.estimated_input_tokens
  const draftSize = draft ? Math.ceil(new TextEncoder().encode(draft).length / 2) : 0
  const estimate = Boolean(draftSize || currentUsage?.provider_input_tokens == null)
  const used = last != null || draftSize ? (last ?? 0) + draftSize : null
  const ratio = window && used != null ? Math.min(1, used / window) : 0
  const level = ratio >= .95 ? 'critical' : ratio >= .85 ? 'high' : ratio >= .65 ? 'medium' : ratio > 0 ? 'low' : 'empty'
  return <div ref={ref} className={'context-meter' + (editing ? ' editing' : '')}>
    <button ref={button} type="button" className={'context-ring ' + level} aria-label="上下文窗口"
      aria-describedby={tip} aria-expanded={editing} onClick={() => setEditing(!editing)}>
      <svg viewBox="0 0 20 20" width="17" height="17" aria-hidden="true"><circle className="ring-track" cx="10" cy="10" r="7"/>
        <circle className="ring-value" cx="10" cy="10" r="7" pathLength="100" strokeDasharray={`${ratio * 100} 100`}/></svg>
    </button>
    <div className="context-tip" id={tip} role="tooltip">
      <strong>上下文窗口</strong>
      {error ? <span>{error}</span> : usage && window ? <>
        <span>{used == null ? '尚无请求用量' : `${Math.round(ratio * 100)}% 已用`}</span>
        <span>{used == null ? '窗口 ' + amount(window) : `${estimate ? '估计已用' : '上次请求已用'} ${amount(used)}，共 ${amount(window)}`}</span>
        <small>为输出预留 {amount(usage.reserve_tokens)} tokens</small>
        {draftSize > 0 && <small>含草稿约 {amount(draftSize)} tokens</small>}
        {!currentUsage && usage.sent_window_tokens && <small>上次请求使用 {amount(usage.sent_window_tokens)} 窗口</small>}
        {Boolean(currentUsage?.compressed_messages) && <small>已压缩 {currentUsage?.compressed_messages} 条历史消息</small>}
        {currentUsage?.history_limited && <small>部分早期历史未载入</small>}
      </> : <span>正在读取</span>}
    </div>
    {editing && <div className="context-options" role="group" aria-label="调整上下文窗口">
      <label>上下文窗口<select aria-label="选择上下文窗口" disabled={saving} value={usage?.window_tokens ?? 524288}
        onChange={e => void change(Number(e.target.value))}>{sizes.map(k => <option value={k * 1024} key={k}>{k}K</option>)}</select></label>
      {usage && <small>为输出预留 {amount(usage.reserve_tokens)} tokens</small>}
      {error && <span role="alert">{error}</span>}
    </div>}
  </div>
}

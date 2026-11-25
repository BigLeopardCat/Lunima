import { useEffect, useId, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'

interface Usage {
  window_tokens: number
  reserve_tokens: number
  estimated_input_tokens: number | null
  provider_input_tokens: number | null
  sent_window_tokens: number | null
  compressed_messages: number
  history_limited: boolean
}

const amount = (n: number) => n < 1024 ? String(n) : (n / 1024).toLocaleString(undefined, {maximumFractionDigits: 1}) + 'K'

export default function ContextMeter({room, revision, draft}: {room: string | null; revision: string; draft: string}) {
  const [usage, setUsage] = useState<Usage>()
  const [error, setError] = useState('')
  const tip = useId()
  useEffect(() => {
    let current = true
    void invoke<Usage>('model_context', {conversation: room}).then(value => {
      if (current) { setUsage(value); setError('') }
    }, () => { if (current) setError('暂时无法读取上下文用量') })
    return () => { current = false }
  }, [room, revision])
  const window = usage?.window_tokens
  const currentUsage = usage && usage.sent_window_tokens === window ? usage : undefined
  const last = currentUsage?.provider_input_tokens ?? currentUsage?.estimated_input_tokens
  const draftSize = draft ? Math.ceil(new TextEncoder().encode(draft).length / 2) : 0
  const estimate = Boolean(draftSize || currentUsage?.provider_input_tokens == null)
  const used = last != null || draftSize ? (last ?? 0) + draftSize : null
  const ratio = window && used != null ? Math.min(1, used / window) : 0
  const percent = Math.round(ratio * 100)
  const status = used == null ? '尚无请求用量' : `${percent}% 已用`
  const level = ratio >= .95 ? 'critical' : ratio >= .85 ? 'high' : ratio >= .65 ? 'medium' : ratio > 0 ? 'low' : 'empty'
  return <div className="context-meter">
    <div className={'context-ring ' + level} role="meter" tabIndex={0} aria-label="上下文用量"
      aria-describedby={tip} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent} aria-valuetext={error || (usage ? status : '正在读取')}>
      <svg viewBox="0 0 20 20" width="17" height="17" aria-hidden="true"><circle className="ring-track" cx="10" cy="10" r="7"/>
        <circle className="ring-value" cx="10" cy="10" r="7" pathLength="100" strokeDasharray={`${ratio * 100} 100`}/></svg>
    </div>
    <div className="context-tip" id={tip} role="tooltip">
      <strong>上下文窗口</strong>
      {error ? <span>{error}</span> : usage && window ? <>
        <span>{status}</span>
        <span>{used == null ? '窗口 ' + amount(window) : `${estimate ? '估计已用' : '上次请求已用'} ${amount(used)}，共 ${amount(window)}`}</span>
        <small>为输出预留 {amount(usage.reserve_tokens)} tokens</small>
        {draftSize > 0 && <small>含草稿约 {amount(draftSize)} tokens</small>}
        {!currentUsage && usage.sent_window_tokens && <small>上次请求使用 {amount(usage.sent_window_tokens)} 窗口</small>}
        {Boolean(currentUsage?.compressed_messages) && <small>已压缩 {currentUsage?.compressed_messages} 条历史消息</small>}
        {currentUsage?.history_limited && <small>部分早期历史未载入</small>}
      </> : <span>正在读取</span>}
    </div>
  </div>
}

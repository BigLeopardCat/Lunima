import { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { X } from 'lucide-react'
import Modal from './Modal'
import { request, type InboxEvent, type ScheduledFollowUp } from './client'
import type { ModelChoice } from './integrationClient'

const names: Record<string, string> = {
  finding_published: 'Lunima 有了新发现',
  follow_up_fired: 'Lunima 主动跟进', agent_received: '收到协作请求',
  agent_replies_received: '协作者已回复', input_requested: '需要你补充',
}

function localTime(date: Date) {
  return new Date(date.getTime() - date.getTimezoneOffset() * 60000).toISOString().slice(0, 16)
}

interface Props {
  inbox: InboxEvent[]
  selection?: ModelChoice
  close: () => void
  open: (id: string) => void
  reload: () => void
}

export default function ActivityCenter({ inbox, selection, close, open, reload }: Props) {
  const [pending, setPending] = useState<ScheduledFollowUp[]>([])
  const [form, setForm] = useState(false)
  const [text, setText] = useState('')
  const [due, setDue] = useState(() => localTime(new Date(Date.now() + 3600000)))
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [desktop, setDesktop] = useState<boolean>()
  const retry = useRef({ key: '', id: '' })
  const active = useRef(false)

  useEffect(() => {
    let alive = true
    request<ScheduledFollowUp[]>('FollowUps').then(list => { if (alive) setPending(list) })
      .catch(e => { if (alive) setError(String(e)) })
    return () => { alive = false }
  }, [inbox])

  useEffect(() => {
    let alive = true
    invoke<boolean>('notification_settings').then(value => { if (alive) setDesktop(value) })
      .catch(e => { if (alive) setError(String(e)) })
    return () => { alive = false }
  }, [])

  async function run(operation: () => Promise<void>) {
    if (active.current) return
    active.current = true
    setBusy(true)
    setError('')
    try { await operation() } catch (e) { setError(String(e)) }
    finally { setBusy(false); active.current = false }
  }

  async function save() {
    if (!selection) throw Error('请先在对话中选好跟进使用的模型。')
    const time = new Date(due).getTime()
    if (!Number.isFinite(time) || time <= Date.now()) throw Error('请选择未来的跟进时间。')
    const key = JSON.stringify([time, text, selection])
    if (retry.current.key !== key) retry.current = { key, id: crypto.randomUUID() }
    await request({ ScheduleFollowUp: { id: retry.current.id, due_at_ms: time, text: text.trim(), ...selection } })
    retry.current = { key: '', id: '' }
    setForm(false)
    setText('')
    setPending(await request('FollowUps'))
    reload()
  }

  async function cancel(item: ScheduledFollowUp) {
    await request({ CancelFollowUp: { conversation: item.conversation, source: item.source, event_id: item.event_id } })
    setPending(await request('FollowUps'))
    reload()
  }

  async function openEvent(item: InboxEvent) {
    await request({ MarkRead: { task: item.task, sequence: item.sequence } })
    reload()
    open(item.task)
  }

  return <Modal label="通知与跟进" className="activity-dialog" close={close}>
    <header><h2>通知与跟进</h2><button type="button" aria-label="关闭通知" onClick={close}><X size={16}/></button></header>
    <div className="activity-scroll">
      <label className="os-notifications"><input type="checkbox" checked={desktop ?? false} disabled={busy || desktop === undefined}
        onChange={e => {
          const enabled = e.target.checked
          setDesktop(enabled)
          void run(async () => {
            try { setDesktop(await invoke<boolean>('notification_settings', { enabled })) }
            catch (error) { setDesktop(!enabled); throw error }
          })
        }}/>后台显示 Windows 通知</label>
      <div className="activity-heading"><h3>待跟进</h3><button disabled={!selection} title={!selection ? '请先在对话中选好跟进使用的模型。' : undefined} onClick={() => setForm(!form)}>{form ? '收起' : '安排跟进'}</button></div>
      {form && <form onSubmit={e => { e.preventDefault(); void run(save) }}>
        <label>跟进内容<textarea value={text} required maxLength={4000} onChange={e => setText(e.target.value)}/></label>
        <label>本地时间<input required type="datetime-local" value={due} onChange={e => setDue(e.target.value)}/></label>
        <small>{selection && '使用 ' + selection.model + ' 在新对话跟进。'}</small>
        <button className="primary" disabled={busy || !selection || !text.trim()}>保存跟进</button>
      </form>}
      {pending.map(item => <div key={item.source + '/' + item.event_id} className="follow-row">
        <div><strong>{item.goal}</strong><small>{new Date(item.due_at_ms).toLocaleString()}</small></div>
        <button disabled={busy} onClick={() => void run(() => cancel(item))}>撤销</button>
      </div>)}
      {!pending.length && !form && <p>暂无待跟进事项</p>}
      <h3>通知</h3>{!inbox.length && <p>暂无通知</p>}
      {inbox.map(item => <button key={item.task + '/' + item.sequence} className="inbox-row" disabled={busy}
        onClick={() => void run(() => openEvent(item))}>
        <div><strong>{names[item.kind] ?? item.kind}</strong><small>{item.subject}</small></div>{!item.read && <i aria-label="未读"/>}
      </button>)}
      {error && <p role="alert">{error}</p>}
    </div>
  </Modal>
}

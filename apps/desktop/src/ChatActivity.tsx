import { ChevronRight } from 'lucide-react'
import { chatRoom, type Summary, type Turn } from './client'

const time = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit', hour12: false })
const day = new Intl.DateTimeFormat(undefined, { year: 'numeric', month: 'short', day: 'numeric' })

export function timeDivider(at: number | undefined, previous: number | undefined) {
  if (!at) return null
  const date = new Date(at)
  const differentDay = !previous || new Date(previous).toDateString() !== date.toDateString()
  if (!differentDay && at - previous < 300_000) return null
  return <time className="chat-time" dateTime={date.toISOString()} title={date.toLocaleString()}>
    {differentDay && date.toDateString() !== new Date().toDateString() ? day.format(date) + ' ' : ''}{time.format(date)}
  </time>
}

export function LinkedText({text, rooms, open}: { text: string; rooms: Summary[]; open: (id: string) => void }) {
  return <>{text.split(/(lunima:\/\/conversation\/(?:[A-Za-z0-9_.!~*'()-]|%[\dA-Fa-f]{2})+)/gu).map((part, i) => {
    if (i % 2 === 0) return part
    let id
    try { id = decodeURIComponent(part.slice('lunima://conversation/'.length)) } catch { return part }
    const room = rooms.find(r => chatRoom(r) === id && r.context?.agent === 'Lunima')
    if (!room) return part
    return <button key={i} type="button" className="chat-reference" aria-label={'打开会话：' + room.goal}
      onClick={() => open(room.id)}>{room.goal}</button>
  })}</>
}

const tools: Record<string, string> = {
  'model.plan': '规划下一步', 'model.reply': '生成回复', 'conversation.list': '查找会话',
  'conversation.send': '发送会话消息', 'conversation.reference': '定位引用会话', 'conversation.publish': '交付回复', 'desktop.memory.change': '更新记忆',
  'plugin.read': '读取插件数据', 'plugin.write': '执行插件操作',
}
const statuses: Record<string, string> = {
  observed: '已收到结果', running: '进行中', failed: '失败', unconfirmed: '待核实', ended: '已结束',
}

export function ChatActions({activity}: Pick<Turn, 'activity'>) {
  if (!activity?.length || activity.every(a => a.tool === 'model.reply' && a.status === 'observed')) return null
  const count = activity.reduce((total, a) => total + a.count, 0)
  return <details className="chat-actions" aria-label="执行记录">
    <summary><ChevronRight size={13} aria-hidden="true"/>执行记录 · {count}</summary>
    <ol>{activity.map((a, i) => <li key={i}><span>{tools[a.tool] ?? a.tool}{a.count > 1 && ' × ' + a.count}</span>
      <small>{statuses[a.status] ?? a.status}</small></li>)}</ol>
  </details>
}

export function Waiting({label}: {label: string}) {
  return <p className="reply-progress" role="status" aria-label={label}><i/><i/><i/></p>
}

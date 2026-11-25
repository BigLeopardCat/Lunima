import { ChevronRight } from 'lucide-react'
import { useEffect, useState } from 'react'
import { chatRoom, request, type Snapshot, type Summary, type Turn, type TurnActivity } from './client'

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
  'model.plan': '规划下一步', 'model.reply': '生成回复', 'conversation.list': '查看会话列表',
  'conversation.send': '发送会话消息', 'conversation.reply': '回复来源会话', 'conversation.reference': '查找引用的会话',
  'conversation.publish': '整理回复', 'desktop.memory.change': '处理记忆请求', 'chat.attachment': '读取聊天附件',
  'followup.schedule': '安排跟进', 'plugin.read': '读取插件数据', 'plugin.write': '执行插件操作',
  'plugin.write.preauthorized': '执行插件操作',
}
const statuses: Record<string, string> = {
  observed: '已收到回执', running: '进行中', failed: '失败', unconfirmed: '结果待核实',
  ended: '未取得结果', recovering: '等待原操作回执', timed_out: '已超时',
}
const replySteps = new Set(['model.plan', 'model.reply', 'conversation.publish'])
const labelFor = (activity: TurnActivity) => activity.label ?? tools[activity.tool] ?? '调用工具'

function activityText(activity: TurnActivity) {
  const label = labelFor(activity)
  switch (activity.status) {
    case 'running': return '正在' + label
    case 'recovering': return `正在等待「${label}」的回执`
    case 'observed': return activity.exit_code ? `PowerShell 命令退出码 ${activity.exit_code}` : '已' + label
    case 'timed_out': return 'PowerShell 命令已超时'
    default: return `${label}${statuses[activity.status] ?? '结果未知'}`
  }
}

function activitySummary(activity: TurnActivity[]) {
  const groups = new Map<string, number>()
  // Surface in-flight work and missing or failed receipts before successful actions.
  const priority = (a: TurnActivity) => a.status === 'running' ? 0 : a.status !== 'observed' || a.exit_code ? 1 : 2
  const visible = activity.filter(a => a.status !== 'observed' || !replySteps.has(a.tool))
    .sort((a, b) => priority(a) - priority(b))
  for (const step of visible) {
    const text = activityText(step)
    groups.set(text, (groups.get(text) ?? 0) + step.count)
  }
  const items = [...groups]
  const descriptions = items.slice(0, 3).map(([text, count]) => count === 1 ? text : `${text} × ${count}`)
  const more = items.slice(3).reduce((total, [, count]) => total + count, 0)
  return descriptions.join(' · ') + (more ? ` · 另 ${more} 项` : '')
}

function commandReceipt({action, output}: Snapshot['observations'][number]) {
  if (action.tool !== 'plugin.write') return
  try {
    const binding = JSON.parse(action.resource)
    const input = JSON.parse(action.input)
    if (binding.plugin !== 'workspace_files' || input.operation !== 'run_command' ||
        typeof input.arguments?.command !== 'string') return
    const result = JSON.parse(output)
    if (typeof result.stdout !== 'string' || typeof result.stderr !== 'string') return
    return { command: input.arguments.command as string, stdout: result.stdout as string,
      stderr: result.stderr as string, timedOut: result.timed_out === true,
      code: Number.isInteger(result.exit_code) ? String(result.exit_code) : '未知',
      truncated: result.stdout_truncated || result.stderr_truncated }
  } catch { return }
}

function CommandOutput({taskId, snapshot}: {taskId: string; snapshot?: Snapshot}) {
  const [history, setHistory] = useState<Snapshot>()
  const [error, setError] = useState(false)
  useEffect(() => {
    if (snapshot) return
    let active = true
    request<Snapshot>({Show: {task: taskId}}).then(result => {
      if (active) setHistory(result)
    }).catch(() => { if (active) setError(true) })
    return () => { active = false }
  }, [snapshot, taskId])
  if (error && !snapshot) return <p role="status">读取操作回执失败，可收起后重试。</p>
  return (snapshot ?? history)?.observations.map((observation, index) => {
    const record = commandReceipt(observation)
    return record && <section key={index} className="command-output" aria-label="PowerShell 输出">
      <header>{record.timedOut ? 'PowerShell · 已超时并终止' : 'PowerShell · 退出码 ' + record.code}</header>
      <pre>{record.command}</pre>
      {record.stdout && <><strong>标准输出</strong><pre>{record.stdout}</pre></>}
      {record.stderr && <><strong>标准错误</strong><pre>{record.stderr}</pre></>}
      {record.truncated && <small>输出已截断</small>}
    </section>
  }) ?? null
}

export function ChatActions({turn, snapshot}: {turn: Turn; snapshot?: Snapshot}) {
  const [expanded, setExpanded] = useState(false)
  const {activity} = turn
  if (!activity?.length) return null
  const description = activitySummary(activity)
  if (!description) return null
  const hasCommandReceipt = activity.some(a => a.exit_code !== undefined || a.status === 'timed_out')
  return <details className="chat-actions" onToggle={e => setExpanded(e.currentTarget.open)}>
    <summary><ChevronRight size={13} aria-hidden="true"/><span>{description}</span></summary>
    <ol>{activity.map((a, i) => <li key={i}><span>{labelFor(a)}{a.count > 1 && ' × ' + a.count}</span>
      <small>{a.exit_code !== undefined ? `退出码 ${a.exit_code}` : statuses[a.status] ?? '结果未知'}</small></li>)}</ol>
    {expanded && hasCommandReceipt && <CommandOutput taskId={turn.id} snapshot={snapshot}/>}
  </details>
}

export function Waiting({label}: {label: string}) {
  return <p className="reply-progress" role="status" aria-label={label}><i/><i/><i/></p>
}

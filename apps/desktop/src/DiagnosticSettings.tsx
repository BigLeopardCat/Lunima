import { useEffect, useRef, useState } from 'react'
import { readDiagnostics, type DiagnosticDomain, type DiagnosticEntry, type DiagnosticLevel, type DiagnosticPage } from './integrationClient'

const domainLabels: Record<DiagnosticDomain, string> = {
  desktop: '桌面', executor: '执行器', task: '任务', model: '模型', plugin: '工具', qq: 'QQ', gmail: 'Gmail', files: '文件', notifications: '系统通知',
}
const levelLabels: Record<DiagnosticLevel, string> = { debug: '调试', info: '信息', warn: '警告', error: '错误' }
const eventLabels: Record<string, string> = {
  desktop_started: '桌面启动', desktop_connect: '连接本地执行器', executor_spawn: '启动执行器', executor_started: '执行器启动',
  executor_ready: '执行器就绪', executor_stopped: '执行器退出', task_command: '任务请求', task_submitted: '提交任务', task_control: '任务控制',
  model_request: '发起模型请求', model_result: '模型请求结果', model_transport: '模型网络请求', plugin_plan: '工具规划',
  planner_repair: '修正模型计划', plugin_dispatch: '工具调度', plugin_receipt: '工具回执', plugin_reconcile: '工具回执核对',
  qq_gateway: 'QQ 网关', qq_inbound: '收到 QQ 事件', qq_inbox_query: '查询 QQ 收件箱', qq_delivery: 'QQ 发送结果',
  qq_configuration: 'QQ 配置', settings_changed: '设置变更', gmail_request: 'Gmail 请求', gmail_result: 'Gmail 请求结果',
  file_access: '文件访问', notification_delivery: '系统通知投递',
}
const statusLabels: Record<string, string> = {
  started: '已开始', ready: '已就绪', reused: '已复用', stopped: '已停止', succeeded: '成功', failed: '失败', rejected: '已拒绝', invalid_input: '输入无效',
  awaiting_approval: '等待确认', approved: '已确认', not_authorized: '未获授权', ignored: '已忽略', unavailable: '不可用', unknown_outcome: '结果待核实',
  parse_error: '解析失败', connecting: '正在连接', connected: '已连接', resumed: '已恢复连接', reconnecting: '正在重连', queued: '已排队',
  duplicate: '重复事件', model_required: '尚未选择模型', model_unavailable: '模型不可用', malformed: '格式无效', queue_full: '队列已满',
  timeout: '超时', transport_error: '网络异常', client_error: '请求遭拒', server_error: '服务异常', rate_limited: '限流', cancelled: '已取消',
  dns_error: 'DNS 解析失败', tls_error: 'TLS 握手失败', tls_interrupted: 'TLS 握手时连接中断', proxy_error: '代理隧道失败', connect_error: '连接失败', connect_timeout: '建立连接超时', body_error: '读取响应失败',
  not_found: '未找到', conflict: '冲突', permission_denied: '权限不足', empty: '无记录', expired: '已过期', partial: '部分完成', waiting: '等待中',
}
const displayTime = new Intl.DateTimeFormat('zh-CN', {
  month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23',
})

function DiagnosticRow({ entry, find }: { entry: DiagnosticEntry; find: (value: string) => void }) {
  const time = new Date(entry.timestamp_ms)
  const ids = [['任务', entry.task_id], ['操作', entry.operation_id], ['关联', entry.correlation_id]]
  const title = entry.event === 'plugin_dispatch' && entry.status === 'started' ? '工具已调度' :
    entry.event === 'plugin_receipt' && entry.status === 'unknown_outcome' ? '工具调用结果' : eventLabels[entry.event] ?? entry.event
  return <li className="diagnostic-row">
    <div className="diagnostic-row-title">
      <span className="diagnostic-origin">{domainLabels[entry.domain]}</span>
      <strong>{title}</strong>
      <time dateTime={time.toISOString()} title={time.toLocaleString('zh-CN')}>{displayTime.format(time)}</time>
    </div>
    <div className="diagnostic-row-meta">
      <span className={'diagnostic-level ' + entry.level}>{levelLabels[entry.level]}</span>
      {entry.status && <span>{statusLabels[entry.status] ?? entry.status}</span>}
      {entry.action && <code>{entry.action}</code>}
      {entry.http_status != null && <span>HTTP {entry.http_status}</span>}
      {entry.elapsed_ms != null && <span>{entry.elapsed_ms} ms</span>}
      {entry.count != null && <span>数量 {entry.count}</span>}
    </div>
    {ids.some(([, value]) => value) && <div className="diagnostic-ids">
      {ids.map(([label, value]) => value && <button type="button" key={label} aria-label={`查看${label}编号 ${value} 的全部日志`} onClick={() => find(value)}>
        {label} <code>{value}</code>
      </button>)}
    </div>}
  </li>
}

export default function DiagnosticSettings({ active, initialOperation = '' }: { active: boolean; initialOperation?: string }) {
  const [domain, setDomain] = useState<DiagnosticDomain | ''>(initialOperation ? 'model' : '')
  const [level, setLevel] = useState<DiagnosticLevel | ''>('')
  const [status, setStatus] = useState('')
  const [filterText, setFilterText] = useState(initialOperation)
  const [identifier, setIdentifier] = useState(initialOperation)
  const [data, setData] = useState<DiagnosticPage | null>(null)
  const [loading, setLoading] = useState(false)
  const [readFailed, setReadFailed] = useState(false)
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle')
  const generation = useRef(0)

  async function load(before: number | null = null) {
    const current = ++generation.current
    setLoading(true)
    setReadFailed(false)
    setCopyState('idle')
    if (before === null) setData(null)
    try {
      const next = await readDiagnostics({ domain: domain || null, level: level || null, status: status || null,
        identifier: identifier || null, before, limit: 100 })
      if (current === generation.current) {
        setData(old => before === null || !old ? next : { ...next, entries: [...old.entries, ...next.entries] })
      }
    } catch {
      if (current === generation.current) setReadFailed(true)
    } finally {
      if (current === generation.current) setLoading(false)
    }
  }

  useEffect(() => {
    if (active) void load()
    return () => { generation.current++ }
  }, [active, domain, level, status, identifier])

  const rows = data?.entries ?? []
  const statuses = [...new Set([...Object.keys(statusLabels), status, ...rows.map(row => row.status)])].filter(Boolean)

  function find(value: string) {
    setFilterText(value)
    setIdentifier(value)
  }
  function findRelated(value: string) {
    setDomain(''); setLevel(''); setStatus(''); find(value)
  }

  async function copy() {
    const current = generation.current
    // Only the structured entry metadata belongs in a diagnostic export.
    const entries = rows.map(({ id, timestamp_ms, domain, level, event, status, action, task_id, operation_id,
      correlation_id, process_id, http_status, elapsed_ms, count }) => ({ id, timestamp_ms, domain, level, event,
      status, action, task_id, operation_id, correlation_id, process_id, http_status, elapsed_ms, count }))
    try {
      await navigator.clipboard.writeText(JSON.stringify({ entries }, null, 2))
      if (current === generation.current) setCopyState('copied')
    } catch {
      if (current === generation.current) setCopyState('failed')
    }
  }

  return <>
    <div className="provider-heading"><h3>诊断日志</h3><button type="button" disabled={loading} onClick={() => void load()}>刷新日志</button></div>
    <p className="diagnostic-help">查看本机模型、工具及连接记录。单击编号可追查同一任务或操作。</p>
    <div className="diagnostic-filters">
      <label>来源<select aria-label="日志来源" value={domain} onChange={e => setDomain(e.target.value as DiagnosticDomain | '')}>
        <option value="">全部</option>{Object.entries(domainLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
      </select></label>
      <label>级别<select aria-label="日志级别" value={level} onChange={e => setLevel(e.target.value as DiagnosticLevel | '')}>
        <option value="">全部</option>{Object.entries(levelLabels).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
      </select></label>
      <label>状态<select aria-label="日志状态" value={status} onChange={e => setStatus(e.target.value)}>
        <option value="">全部</option>{statuses.map(value => value && <option key={value} value={value}>{statusLabels[value] ?? value}</option>)}
      </select></label>
    </div>
    <form className="diagnostic-search" onSubmit={event => { event.preventDefault(); find(filterText.trim()) }}>
      <label>关联编号<input type="search" value={filterText} onChange={e => setFilterText(e.target.value)} maxLength={64}
        autoComplete="off" placeholder="任务、操作或关联编号"/></label>
      <button type="submit">查找</button>
      {identifier && <button type="button" onClick={() => find('')}>清除编号</button>}
    </form>
    <div className="diagnostic-results" aria-busy={loading}>
      <div className="diagnostic-toolbar">
        <p role="status">{loading || (!data && !readFailed) ? '正在读取诊断日志…' : rows.length ? `已显示 ${rows.length} 条记录` : ''}</p>
        <button type="button" disabled={loading || !rows.length} onClick={() => void copy()}>复制筛选结果</button>
      </div>
      {readFailed && <p role="alert" className="connection-feedback">无法读取诊断日志。{identifier ? '请检查关联编号后重试。' : '请刷新重试。'}</p>}
      {copyState === 'copied' && <p role="status" className="diagnostic-help">已复制筛选结果。</p>}
      {copyState === 'failed' && <p role="alert" className="connection-feedback">无法访问剪贴板。请重试。</p>}
      {!loading && !readFailed && data && rows.length === 0 && <p className="diagnostic-empty" role="status">
        {domain || level || status || identifier ? '没有符合筛选条件的诊断记录。' : '暂无诊断记录。'}
      </p>}
      {rows.length > 0 && <ol className="diagnostic-list" aria-label="诊断记录">
        {rows.map(row => <DiagnosticRow key={row.id} entry={row} find={findRelated}/>)}
      </ol>}
      {data?.next_before != null && <button type="button" className="diagnostic-more" disabled={loading}
        onClick={() => void load(data.next_before)}>加载更多</button>}
    </div>
  </>
}

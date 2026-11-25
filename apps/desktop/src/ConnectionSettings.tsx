import { useEffect, useRef, useState } from 'react'
import { Activity, Bookmark, Cpu, Globe, Info, Mail, MessagesSquare, Search, Users, X } from 'lucide-react'
import BrowserSettings from './BrowserSettings'
import MemorySettings, { type MemorySource } from './MemorySettings'
import AboutSettings from './AboutSettings'
import DiagnosticSettings from './DiagnosticSettings'
import { integrate, type Connections, type MailAccess, type MailDraft, type MailPreview, type MailRow, type SettingsTab } from './integrationClient'
import ModelSettings from './ModelSettings'
import Modal from './Modal'
import QqPluginSettings from './QqPluginSettings'
import type { Collaboration } from './chatAttachments'
import type { Summary } from './client'
import './connections.css'

const emptyMail: MailDraft = { to: '', subject: '', body: '' }
const initialAccess: MailAccess = { mailbox: 'read', send: false }
const categories = [
  { id: 'models', name: '模型服务', short: '模型', group: '对话', keywords: 'API Key 凭据 自定义', icon: Cpu },
  { id: 'memory', name: '记忆', short: '记忆', group: '对话', keywords: '偏好 会话 记住 忘记', icon: Bookmark },
  { id: 'collaboration', name: '本轮协作', short: '协作', group: '对话', keywords: '权限 委派 对话 授权 后续 跟进', icon: Users },
  { id: 'browser', name: '浏览器工具', short: '浏览器', group: '对话', keywords: 'Playwright MCP 网页 只读 来源 授权', icon: Globe },
  { id: 'qq', name: 'QQ 机器人', short: 'QQ', group: '集成', keywords: '腾讯 AppID AppSecret 插件 事件 订阅 权限 口吻 主动 通知', icon: MessagesSquare },
  { id: 'gmail', name: 'Gmail', short: 'Gmail', group: '集成', keywords: 'Google 邮箱 邮件 OAuth', icon: Mail },
  { id: 'diagnostics', name: '诊断日志', short: '日志', group: '应用', keywords: '问题排查 工具 关联编号 回执 级别 diagnostic log', icon: Activity },
  { id: 'about', name: '关于 Lunima', short: '关于', group: '应用', keywords: '版本 更新 Core Desktop About', icon: Info },
] as const

export default function ConnectionSettings({ close, initialTab, initialDiagnosticOperation, changed, collaboration, setCollaboration, canCollaborate, conversationName, browserConversation, peerRooms, memorySource }: {
  close: () => void; initialTab: SettingsTab; initialDiagnosticOperation?: string; changed: (value: Connections) => void
  collaboration?: Collaboration; setCollaboration: (value: Collaboration | undefined) => void
  canCollaborate: boolean; conversationName: string; peerRooms: Summary[]
  browserConversation?: string
  memorySource?: MemorySource
}) {
  const working = useRef(false)
  const pending = useRef(false)
  const [tab, setTab] = useState<SettingsTab>(initialTab)
  const [query, setQuery] = useState('')
  const scroll = useRef<HTMLDivElement>(null)
  const [state, setState] = useState<Connections | null>(null)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [file, setFile] = useState<File | null>(null)
  const fileInput = useRef<HTMLInputElement>(null)
  const [access, setAccess] = useState<MailAccess>(initialAccess)
  const [inbox, setInbox] = useState<MailRow[] | null>(null)
  const [draft, setDraft] = useState<MailDraft>(emptyMail)
  const [preview, setPreview] = useState<MailPreview | null>(null)
  const [composing, setComposing] = useState(false)

  function apply(next: Connections) {
    setState(next)
    changed(next)
  }
  useEffect(() => {
    let alive = true
    integrate<Connections>({ action: 'status' }).then(value => {
      if (!alive) return
      apply(value); setAccess(value.gmail?.access ?? initialAccess)
    })
      .catch(e => { if (alive) setError(String(e)) })
    return () => {
      alive = false
      if (pending.current) void integrate({ action: 'cancel', provider: 'gmail' }).catch(() => {})
    }
  }, [])
  async function run(work: () => Promise<void>, cancellable = false) {
    if (working.current) return
    working.current = true
    pending.current = cancellable
    setBusy(true); setNotice(''); setError('')
    try { await work() } catch (e) { setError(String(e)) }
    finally { working.current = false; pending.current = false; setBusy(false) }
  }
  function select(next: SettingsTab) {
    setTab(next); setError(''); setNotice('')
    if (scroll.current) scroll.current.scrollTop = 0
  }
  function clearFile() { setFile(null); if (fileInput.current) fileInput.current.value = '' }
  function disconnect() {
    void run(async () => {
      apply(await integrate<Connections>({ action: 'disconnect', provider: 'gmail' }))
      setAccess(initialAccess); clearFile(); setInbox(null); setPreview(null); setDraft(emptyMail); setComposing(false)
      setNotice('已移除本机的连接配置。')
    })
  }
  async function loadInbox() { setInbox((await integrate<{ messages: MailRow[] }>({ action: 'inbox' })).messages) }
  const gmail = state?.gmail
  const canSignIn = Boolean(state?.gmail_default_client || gmail || file)
  const inputChanged = Boolean(file) || access.mailbox !== gmail?.access.mailbox || access.send !== gmail?.access.send
  const stop = () => { if (pending.current) void integrate({ action: 'cancel', provider: 'gmail' }).catch(e => setError(String(e))) }
  const matches = categories.filter(item => (item.name + item.group + item.keywords).toLowerCase().includes(query.trim().toLowerCase()))

  return <Modal className="connections" label="设置" close={close}>
    <div className="settings-sidebar">
      <h2>设置</h2>
      <label className="settings-search"><Search size={15}/><input type="search" aria-label="搜索设置" placeholder="搜索"
        value={query} onChange={e => setQuery(e.target.value)} onKeyDown={e => {
          if (e.key === 'Enter' && !e.nativeEvent.isComposing && !busy && matches[0]) select(matches[0].id)
        }}/></label>
      <nav className="settings-nav" aria-label="设置分类">{(['对话', '集成', '应用'] as const).map(group => {
        const items = matches.filter(item => item.group === group)
        return items.length > 0 && <div key={group}><h3>{group}</h3>{items.map(item =>
          <button key={item.id} type="button" disabled={busy} aria-label={item.name} title={item.name} aria-current={tab === item.id ? 'page' : undefined}
            onClick={() => select(item.id)}><item.icon size={16}/><span className="category-name">{item.name}</span><span className="category-short">{item.short}</span></button>)}</div>
      })}{!matches.length && <p className="no-settings" role="status">无匹配项</p>}</nav>
    </div>
    <button className="settings-close" type="button" title="关闭设置" aria-label="关闭设置" onClick={close}><X size={17}/></button>
    <div className="settings-scroll" ref={scroll} aria-busy={busy}>
      <div className="settings-content">
        <section hidden={tab !== 'models'} aria-label="模型服务设置">
          {state ? <ModelSettings profiles={state.models} apply={apply} busy={busy} run={run} notify={setNotice}/> : !error && <p role="status">读取配置中…</p>}
        </section>
        {tab === 'memory' && <section aria-label="记忆设置"><MemorySettings source={memorySource} account={state?.qq?.app_id}/></section>}
        <section hidden={tab !== 'collaboration'} aria-label="本轮协作设置">
          <div className="provider-heading"><h3>本轮协作</h3></div>
          <p className="field-help">{canCollaborate ? `授权仅用于「${conversationName}」中的下一条新消息。` : '先为当前对话选择支持协作的已配置模型。'}</p>
          <label className="check-field"><input type="checkbox" checked={Boolean(collaboration)} disabled={!canCollaborate}
            onChange={e => setCollaboration(e.target.checked ? { peers: [], followUp: false } : undefined)}/>允许委派给协作者</label>
          {collaboration && canCollaborate && <div className="connection-tools"><h4>收件对话</h4>
            <p className="field-help">留空时使用独立的资料研究和复核对话。选定已有对话时，协作者可以读取该对话的历史。</p>
            {peerRooms.map(r => <label className="check-field" key={r.id}><input type="checkbox" checked={collaboration.peers.includes(r.id)}
              onChange={e => setCollaboration({ ...collaboration, peers: e.target.checked ?
                [...collaboration.peers, r.id] : collaboration.peers.filter(id => id !== r.id) })}/>{r.goal}</label>)}
            <label className="check-field"><input type="checkbox" checked={collaboration.followUp}
              onChange={e => setCollaboration({ ...collaboration, followUp: e.target.checked })}/>允许本轮主动安排一次后续对话</label>
          </div>}
        </section>
        {tab === 'browser' && <section aria-label="浏览器工具设置">
          <div className="provider-heading"><h3>浏览器工具</h3></div>
          {browserConversation ? <BrowserSettings key={browserConversation} conversation={browserConversation} name={conversationName}/> :
            <p className="field-help">请先打开一段可继续的桌面对话，或开始新对话。</p>}
        </section>}
        <section hidden={tab !== 'qq'} aria-label="QQ 机器人设置">
          {state ? <QqPluginSettings connections={state} active={tab === 'qq'} busy={busy} apply={apply} run={run} notify={setNotice}/> :
            <><div className="provider-heading"><h3>QQ 机器人</h3></div>{!error && <p role="status">读取配置中…</p>}</>}
        </section>
        <section hidden={tab !== 'gmail'} aria-label="Gmail 设置">
          <div className="provider-heading"><h3>Gmail</h3><span className={'connection-state' + (gmail?.authorized ? ' connected' : '')}>{gmail?.authorized ? '已连接' : '未登录'}</span></div>
          <p className="field-help">{gmail?.email ?? '在系统浏览器选择 Google 账号，并授权 Lunima 访问邮箱。'}</p>
          <form onSubmit={e => { e.preventDefault(); void run(async () => {
            if (file && file.size > 65536) throw Error('OAuth 客户端文件过大。')
            const raw = file ? await file.text() : null
            setNotice('请在系统浏览器完成 Google 授权。')
            const next = await integrate<Connections>({ action: 'authorize_gmail', client_json: raw, access })
            apply(next); clearFile(); setInbox(null); setPreview(null); setDraft(emptyMail); setComposing(false); setNotice('Google 账号已连接。')
          }, true) }}>
            <label>邮箱权限<select disabled={busy} aria-label="邮箱权限" value={access.mailbox} onChange={e => setAccess({ ...access, mailbox: e.target.value as MailAccess['mailbox'] })}>
              <option value="read">读取收件箱</option><option value="manage">读取与整理邮件</option><option value="none">关闭邮箱读取</option></select></label>
            <label className="check-field"><input type="checkbox" disabled={busy} checked={access.send} onChange={e => setAccess({ ...access, send: e.target.checked })}/>允许核对后代发邮件</label>
            <div className="settings-actions"><button className="primary" disabled={busy || !canSignIn || (access.mailbox === 'none' && !access.send)}>
              {gmail?.authorized ? '重新授权 Google 账号' : '使用 Google 账号登录'}</button></div>
            {state && !canSignIn && <p className="client-hint">此安装包尚未提供 Lunima 的 Google 客户端。可在下方选择自己的桌面应用客户端。</p>}
            <details className="gmail-client"><summary>自定义 OAuth 客户端</summary>
              <label>OAuth 客户端 JSON<input type="file" disabled={busy} accept=".json,application/json" ref={fileInput}
                onChange={e => { const selected = e.target.files?.[0]; if (selected) setFile(selected) }}/></label>
              {gmail && <small>已保存的客户端：{gmail.client_id}</small>}
            </details>
          </form>
          {gmail?.authorized && !inputChanged && <div className="connection-tools"><h4>邮箱操作</h4><div className="settings-actions">
            {gmail.access.mailbox !== 'none' && <button disabled={busy} onClick={() => void run(loadInbox)}>查看最近邮件</button>}
            {gmail.access.send && <button disabled={busy} onClick={() => setComposing(true)}>写邮件</button>}</div>
            {inbox && <ul className="inbox-list" aria-label="最近邮件">{inbox.length === 0 && <li>收件箱为空</li>}{inbox.map(m =>
              <li key={m.id}><strong>{m.subject || '（无主题）'}</strong><small>{m.from}</small>
                {gmail.access.mailbox === 'manage' && <div className="settings-actions">{(m.unread ? ['read', 'archive'] as const : ['archive'] as const).map(op =>
                  <button key={op} disabled={busy} onClick={() => void run(async () => {
                    await integrate({ action: 'modify_message', id: m.id, operation: op }); await loadInbox()
                  })}>{op === 'read' ? '标为已读' : '归档'}</button>)}</div>}</li>)}</ul>}
            {composing && !preview && <form onSubmit={e => { e.preventDefault(); void run(async () => {
              setPreview(await integrate<MailPreview>({ action: 'preview_mail', ...draft }))
            }) }}><label>收件人<input type="email" required value={draft.to} onChange={e => setDraft({ ...draft, to: e.target.value })}/></label>
              <label>主题<input required value={draft.subject} onChange={e => setDraft({ ...draft, subject: e.target.value })}/></label>
              <label>正文<textarea required rows={4} value={draft.body} onChange={e => setDraft({ ...draft, body: e.target.value })}/></label>
              <button disabled={busy}>核对邮件</button></form>}
            {preview && <section className="mail-preview" aria-label="发送预览"><h4>{preview.subject}</h4>
              <p>{preview.from} → {preview.to}</p><pre>{preview.body}</pre><div className="settings-actions">
                <button className="primary" disabled={busy} onClick={() => void run(async () => {
                  const id = preview.id; setPreview(null); setComposing(false)
                  const receipt = await integrate<{ id: string }>({ action: 'send_mail', preview: id })
                  setDraft(emptyMail); setNotice('Gmail 已确认发送，邮件编号 ' + receipt.id)
                })}>确认发送</button><button disabled={busy} onClick={() => setPreview(null)}>返回编辑</button></div></section>}
          </div>}
        </section>
        <section hidden={tab !== 'diagnostics'} aria-label="诊断日志设置">
          <DiagnosticSettings active={tab === 'diagnostics'} initialOperation={initialDiagnosticOperation}/>
        </section>
        {tab === 'about' && <section aria-label="关于 Lunima"><AboutSettings/></section>}
        {busy && pending.current && <button className="stop-connection" onClick={stop}>停止等待</button>}
        {(error || notice) && <p className={'connection-feedback' + (tab === 'qq' ? ' qq-feedback' : '')} role={error ? 'alert' : 'status'}>{error || notice}</p>}
        {tab === 'gmail' && gmail && <button className="disconnect" disabled={busy} onClick={disconnect}>移除本机连接</button>}
      </div>
    </div>
  </Modal>
}

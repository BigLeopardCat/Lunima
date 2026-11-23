import { useEffect, useRef, useState } from 'react'
import { Cpu, Mail, MessagesSquare, Search, SlidersHorizontal, Users, X } from 'lucide-react'
import AgentSettings from './AgentSettings'
import { integrate, type Connections, type MailAccess, type MailDraft, type MailPreview, type MailRow, type Provider, type SettingsTab } from './integrationClient'
import ModelSettings from './ModelSettings'
import Modal from './Modal'
import type { Collaboration } from './chatAttachments'
import type { Summary } from './client'
import './connections.css'

const emptyMail: MailDraft = { to: '', subject: '', body: '' }
const initialAccess: MailAccess = { mailbox: 'read', send: false }
const categories = [
  { id: 'models', name: '模型服务', short: '模型', group: '对话', keywords: 'API Key 凭据 自定义', icon: Cpu },
  { id: 'agent', name: '智能体', short: '智能体', group: '对话', keywords: '系统提示词 系统指令 角色 行为', icon: SlidersHorizontal },
  { id: 'collaboration', name: '本轮协作', short: '协作', group: '对话', keywords: '权限 委派 对话 授权 后续 跟进', icon: Users },
  { id: 'qq', name: 'QQ 机器人', short: 'QQ', group: '集成', keywords: '腾讯 AppID AppSecret', icon: MessagesSquare },
  { id: 'gmail', name: 'Gmail', short: 'Gmail', group: '集成', keywords: 'Google 邮箱 邮件 OAuth', icon: Mail },
] as const

export default function ConnectionSettings({ close, initialTab, changed, collaboration, setCollaboration, canCollaborate, conversationName, peerRooms }: {
  close: () => void; initialTab: SettingsTab; changed: (value: Connections) => void
  collaboration?: Collaboration; setCollaboration: (value: Collaboration | undefined) => void
  canCollaborate: boolean; conversationName: string; peerRooms: Summary[]
}) {
  const working = useRef(false)
  const pending = useRef<Provider | null>(null)
  const [tab, setTab] = useState<SettingsTab>(initialTab)
  const [query, setQuery] = useState('')
  const scroll = useRef<HTMLDivElement>(null)
  const [state, setState] = useState<Connections | null>(null)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const [appId, setAppId] = useState('')
  const [secret, setSecret] = useState('')
  const [phrase, setPhrase] = useState('')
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
      apply(value); setAppId(value.qq?.app_id ?? ''); setAccess(value.gmail?.access ?? initialAccess)
    })
      .catch(e => { if (alive) setError(String(e)) })
    return () => {
      alive = false
      if (pending.current) void integrate({ action: 'cancel', provider: pending.current }).catch(() => {})
    }
  }, [])
  async function run(work: () => Promise<void>, cancellable: Provider | null = null) {
    if (working.current) return
    working.current = true
    pending.current = cancellable
    setBusy(true); setNotice(''); setError('')
    try { await work() } catch (e) { setError(String(e)) }
    finally { working.current = false; pending.current = null; setBusy(false); setPhrase('') }
  }
  function select(next: SettingsTab) {
    setTab(next); setError(''); setNotice('')
    if (scroll.current) scroll.current.scrollTop = 0
  }
  function clearFile() { setFile(null); if (fileInput.current) fileInput.current.value = '' }
  function disconnect() {
    if (tab !== 'qq' && tab !== 'gmail') return
    void run(async () => {
      apply(await integrate<Connections>({ action: 'disconnect', provider: tab }))
      if (tab === 'qq') { setAppId(''); setSecret('') }
      else { setAccess(initialAccess); clearFile(); setInbox(null); setPreview(null); setDraft(emptyMail); setComposing(false) }
      setNotice('已移除本机的连接配置。')
    })
  }
  async function loadInbox() { setInbox((await integrate<{ messages: MailRow[] }>({ action: 'inbox' })).messages) }
  const qq = state?.qq, gmail = state?.gmail
  const canSignIn = Boolean(state?.gmail_default_client || gmail || file)
  const inputChanged = Boolean(file) || access.mailbox !== gmail?.access.mailbox || access.send !== gmail?.access.send
  const qqChanged = Boolean(secret) || appId !== qq?.app_id
  const stop = () => { if (pending.current) void integrate({ action: 'cancel', provider: pending.current }).catch(e => setError(String(e))) }
  const matches = categories.filter(item => (item.name + item.group + item.keywords).toLowerCase().includes(query.trim().toLowerCase()))

  return <Modal className="connections" label="设置" close={close}>
    <div className="settings-sidebar">
      <h2>设置</h2>
      <label className="settings-search"><Search size={15}/><input type="search" aria-label="搜索设置" placeholder="搜索"
        value={query} onChange={e => setQuery(e.target.value)} onKeyDown={e => {
          if (e.key === 'Enter' && !e.nativeEvent.isComposing && !busy && matches[0]) select(matches[0].id)
        }}/></label>
      <nav className="settings-nav" aria-label="设置分类">{(['对话', '集成'] as const).map(group => {
        const items = matches.filter(item => item.group === group)
        return items.length > 0 && <div key={group}><h3>{group}</h3>{items.map(item =>
          <button key={item.id} type="button" disabled={busy} aria-label={item.name} title={item.name} aria-current={tab === item.id ? 'page' : undefined}
            onClick={() => select(item.id)}><item.icon size={16}/><span className="category-name">{item.name}</span><span className="category-short">{item.short}</span></button>)}</div>
      })}{!matches.length && <p className="no-settings" role="status">无匹配项</p>}</nav>
    </div>
    <button className="settings-close" type="button" title="关闭设置" aria-label="关闭设置" onClick={close}><X size={17}/></button>
    <div className="settings-scroll" ref={scroll} aria-busy={busy}>
      <div className="settings-content">
        <section hidden={tab !== 'agent'} aria-label="智能体设置">
          {state?.instructions && <AgentSettings key={state.instructions.revision ?? 'default'} saved={state.instructions} apply={apply} busy={busy} run={run} notify={setNotice}/>}
        </section>
        <section hidden={tab !== 'models'} aria-label="模型服务设置">
          {state ? <ModelSettings profiles={state.models} apply={apply} busy={busy} run={run} notify={setNotice}/> : !error && <p role="status">读取配置中…</p>}
        </section>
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
        <section hidden={tab !== 'qq'} aria-label="QQ 机器人设置">
          <div className="provider-heading"><h3>QQ 机器人</h3><span className={'connection-state' + (qq?.verified_at ? ' connected' : '')}>{qq?.verified_at ? '凭据已验证' : qq ? '已保存' : '未配置'}</span></div>
          <p className="field-help">在 QQ 开放平台为测试应用选择 WebSocket 并保存。本机通过长连接接收单聊事件。选择 Webhook 时，消息会发往你配置的 HTTPS 回调服务。</p>
          <form onSubmit={e => { e.preventDefault(); void run(async () => {
            apply(await integrate<Connections>({ action: 'save_qq', app_id: appId, secret })); setSecret(''); setNotice('QQ 配置已保存。')
          }) }}>
            <label>AppID<input value={appId} onChange={e => setAppId(e.target.value)} inputMode="numeric" autoComplete="off" required/></label>
            <label>AppSecret<input type="password" value={secret} onChange={e => setSecret(e.target.value)}
              autoComplete="new-password" placeholder={qq ? '输入新密钥以替换已保存的密钥' : '输入机器人密钥'} required/></label>
            <div className="settings-actions"><button className="primary" disabled={busy || !state || !secret || !appId.trim()}>保存 QQ 配置</button>
              <button type="button" disabled={busy || !qq || qqChanged} onClick={() => void run(async () => {
                apply(await integrate<Connections>({ action: 'verify_qq' })); setNotice('腾讯已签发此机器人的访问凭据。')
              })}>验证凭据</button></div>
          </form>
          {qq && <div className="connection-tools"><h4>测试私聊</h4>
            <p className="field-help">开始后，用测试成员 QQ 在 150 秒内私聊发送面板口令。Lunima 会在同一私聊回复这串口令，确认消息收发正常。</p>
            {phrase ? <p className="test-phrase">测试口令 <code>{phrase}</code></p> :
              <button disabled={busy || !qq.verified_at || qqChanged} onClick={() => void run(async () => {
                const code = 'Lunima ' + crypto.randomUUID().slice(0, 8)
                setPhrase(code)
                const receipt = await integrate<{ message: string }>({ action: 'try_qq', phrase: code })
                setNotice(receipt.message)
              }, 'qq')}>开始私聊测试</button>}
          </div>}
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
          }, 'gmail') }}>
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
        {busy && pending.current && <button className="stop-connection" onClick={stop}>停止等待</button>}
        {error ? <p className="connection-feedback" role="alert">{error}</p> : notice && <p className="connection-feedback" role="status">{notice}</p>}
        {((tab === 'qq' && qq) || (tab === 'gmail' && gmail)) && <button className="disconnect" disabled={busy} onClick={disconnect}>移除本机连接</button>}
      </div>
    </div>
  </Modal>
}

import { useEffect, useRef, useState } from 'react'
import { ChevronRight, Cpu, Mail, MessagesSquare, X } from 'lucide-react'
import { integrate, type Connections, type MailAccess, type MailDraft, type MailPreview, type MailRow, type Provider, type SettingsTab } from './integrationClient'
import ModelSettings from './ModelSettings'
import './connections.css'

const emptyMail: MailDraft = { to: '', subject: '', body: '' }
const initialAccess: MailAccess = { mailbox: 'read', send: false }

export default function ConnectionSettings({ close, initialTab, changed }: { close: () => void; initialTab: SettingsTab; changed: (value: Connections) => void }) {
  const dialog = useRef<HTMLDialogElement>(null)
  const working = useRef(false)
  const pending = useRef<Provider | null>(null)
  const [tab, setTab] = useState<SettingsTab>(initialTab)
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
    setAppId(next.qq?.app_id ?? '')
    setAccess(next.gmail?.access ?? initialAccess)
  }
  useEffect(() => {
    const d = dialog.current
    d?.showModal()
    let alive = true
    integrate<Connections>({ action: 'status' }).then(value => { if (alive) apply(value) })
      .catch(e => { if (alive) setError(String(e)) })
    return () => {
      alive = false
      if (pending.current) void integrate({ action: 'cancel', provider: pending.current }).catch(() => {})
      d?.close()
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
  function select(next: SettingsTab) { setTab(next); setError(''); setNotice('') }
  function clearFile() { setFile(null); if (fileInput.current) fileInput.current.value = '' }
  function disconnect() {
    if (tab === 'models') return
    void run(async () => {
      apply(await integrate<Connections>({ action: 'disconnect', provider: tab }))
      setSecret(''); clearFile(); setInbox(null); setPreview(null); setDraft(emptyMail); setComposing(false)
      setNotice('已移除本机的连接配置。')
    })
  }
  async function loadInbox() { setInbox((await integrate<{ messages: MailRow[] }>({ action: 'inbox' })).messages) }
  const qq = state?.qq, gmail = state?.gmail
  const inputChanged = Boolean(file) || access.mailbox !== gmail?.access.mailbox || access.send !== gmail?.access.send
  const qqChanged = Boolean(secret) || appId !== qq?.app_id
  const status = tab === 'qq' ? (qq?.verified_at ? '凭据已验证' : qq ? '已保存' : '未配置')
    : gmail?.authorized ? '已授权' : gmail ? '待授权' : '未配置'
  const stop = () => { if (pending.current) void integrate({ action: 'cancel', provider: pending.current }).catch(e => setError(String(e))) }

  return <dialog ref={dialog} className="connections" aria-labelledby="settings-title" onCancel={close}>
    <header className="settings-header"><h2 id="settings-title">连接设置</h2>
      <button onClick={close} aria-label="关闭连接设置"><X size={17}/></button></header>
    <div className="settings-layout">
      <nav className="settings-nav" aria-label="选择连接">
        {([{ id: 'models', name: '模型 API', icon: Cpu }, { id: 'qq', name: 'QQ 机器人', icon: MessagesSquare }, { id: 'gmail', name: 'Gmail', icon: Mail }] as const).map(item =>
          <button key={item.id} disabled={busy} aria-pressed={tab === item.id} onClick={() => select(item.id)}>
            <item.icon size={16}/>{item.name}<ChevronRight size={13}/></button>)}
      </nav>
      <section className="settings-content" aria-busy={busy}>
        {tab === 'models' ? (state ? <ModelSettings profiles={state.models} apply={apply}/> : <p role="status">{error || '读取配置中…'}</p>) : <>
        <div className="provider-heading"><h3>{tab === 'qq' ? 'QQ 机器人' : 'Gmail'}</h3>
          <span className={'connection-state' + ((tab === 'qq' ? qq?.verified_at : gmail?.authorized) ? ' connected' : '')}>{status}</span></div>
        {tab === 'qq' ? <>
          <p className="field-help">使用 QQ 开放平台的机器人应用。私聊测试通过应用获准的 WebSocket 接收事件。</p>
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
            <p className="field-help">用沙箱测试成员账号给机器人发送一次性口令，Lunima 会把比较草稿回复到同一私聊。</p>
            {phrase ? <p className="test-phrase">测试口令 <code>{phrase}</code></p> :
              <button disabled={busy || !qq.verified_at || qqChanged} onClick={() => void run(async () => {
                const code = 'Lunima ' + crypto.randomUUID().slice(0, 8)
                setPhrase(code)
                const receipt = await integrate<{ message: string }>({ action: 'try_qq', phrase: code })
                setNotice(receipt.message)
              }, 'qq')}>开始私聊测试</button>}
          </div>}
        </> : <>
          <p className="field-help">{gmail?.email ?? '导入已启用 Gmail API 的 Google Cloud 桌面应用客户端，然后用系统浏览器授权。'}</p>
          <form onSubmit={e => { e.preventDefault(); void run(async () => {
            if (file && file.size > 65536) throw Error('OAuth 客户端文件过大。')
            apply(await integrate<Connections>({ action: 'save_gmail', client_json: file ? await file.text() : null, access }))
            clearFile(); setInbox(null); setPreview(null); setComposing(false); setNotice('Gmail 配置已保存。')
          }) }}>
            <label>OAuth 客户端 JSON<input type="file" accept=".json,application/json" ref={fileInput}
              onChange={e => setFile(e.target.files?.[0] ?? null)}/></label>
            <label>邮箱权限<select aria-label="邮箱权限" value={access.mailbox} onChange={e => setAccess({ ...access, mailbox: e.target.value as MailAccess['mailbox'] })}>
              <option value="read">读取收件箱</option><option value="manage">读取与整理邮件</option><option value="none">关闭邮箱读取</option></select></label>
            <label className="check-field"><input type="checkbox" checked={access.send} onChange={e => setAccess({ ...access, send: e.target.checked })}/>允许核对后代发邮件</label>
            <div className="settings-actions"><button disabled={busy || !state || (!file && !gmail) || !inputChanged || (access.mailbox === 'none' && !access.send)}>保存 Gmail 配置</button>
              <button type="button" className="primary" disabled={busy || !gmail || inputChanged} onClick={() => void run(async () => {
                setNotice('请在系统浏览器完成授权。')
                apply(await integrate<Connections>({ action: 'authorize_gmail' })); setInbox(null); setPreview(null); setNotice('Gmail 授权成功。')
              }, 'gmail')}>{gmail?.authorized ? '重新授权' : '授权 Gmail'}</button></div>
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
        </>}
        {busy && pending.current && <button className="stop-connection" onClick={stop}>停止等待</button>}
        {error ? <p className="connection-feedback" role="alert">{error}</p> : notice && <p className="connection-feedback" role="status">{notice}</p>}
        {(tab === 'qq' ? qq : gmail) && <button className="disconnect" disabled={busy} onClick={disconnect}>移除本机连接</button>}
        </>}
      </section>
    </div>
  </dialog>
}

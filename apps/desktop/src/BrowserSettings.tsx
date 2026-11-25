import { useEffect, useRef, useState } from 'react'
import { getBrowserAccess, setBrowserAccess, type BrowserAccess, type BrowserLocation } from './integrationClient'

const emptyLocation: BrowserLocation = { endpoint: '', origin: '', allow_forms: false }

export default function BrowserSettings({ conversation, name }: { conversation: string; name: string }) {
  const [access, setAccess] = useState<BrowserAccess | null>()
  const [location, setLocation] = useState(emptyLocation)
  const [attempt, setAttempt] = useState(0)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')
  const writing = useRef(false)

  useEffect(() => {
    let active = true
    getBrowserAccess(conversation).then(next => {
      if (!active) return
      setAccess(next)
      setLocation(next ?? emptyLocation)
    }).catch(problem => { if (active) setError(String(problem)) })
    return () => { active = false }
  }, [conversation, attempt])

  async function change(next: BrowserLocation | null) {
    if (access === undefined || writing.current) return
    writing.current = true
    setBusy(true)
    setError('')
    setNotice('')
    try {
      const saved = await setBrowserAccess(conversation, next, access?.revision ?? null)
      setAccess(saved)
      setLocation(saved ?? emptyLocation)
      setNotice(saved ? '已保存此对话的浏览器授权。' : '已撤销此对话的浏览器授权。')
    } catch (problem) {
      try { setAccess(await getBrowserAccess(conversation)) }
      catch { setAccess(undefined) }
      setError(String(problem))
    } finally {
      writing.current = false
      setBusy(false)
    }
  }

  const endpoint = location.endpoint.trim()
  const origin = location.origin.trim()
  const allowForms = location.allow_forms
  const unchanged = access?.endpoint === endpoint && access.origin === origin && access.allow_forms === allowForms
  return <>
    <p className="field-help">仅「{name}」可使用此授权打开并读取指定来源的网页。页面内容可发给这段对话使用的模型服务。</p>
    {access === undefined ? (
      error ? <div className="settings-actions"><button type="button" onClick={() => {
        setError('')
        setAttempt(current => current + 1)
      }}>重新读取授权</button></div> : <p role="status">正在读取浏览器授权…</p>
    ) : <form aria-busy={busy} onSubmit={event => {
      event.preventDefault()
      if (endpoint && origin && !unchanged) void change({ endpoint, origin, allow_forms: allowForms })
    }}>
      <div className={'connection-state' + (access ? ' connected' : '')}>
        {access ? `已授权 · ${access.origin}` : '未授权'}
      </div>
      <label>本机 Playwright MCP 地址<input type="url" required autoComplete="off" spellCheck={false} disabled={busy}
        placeholder="http://127.0.0.1:8931/mcp" aria-describedby="browser-endpoint-help"
        value={location.endpoint} onChange={event => setLocation({ ...location, endpoint: event.target.value })}/></label>
      <small className="client-hint" id="browser-endpoint-help">请启动专用的 Playwright MCP 实例并加上 <code>--isolated</code>，让它从空白浏览器会话开始。请勿连接日常浏览器或与其他对话共享此实例。</small>
      <label>允许的网站来源<input type="url" required autoComplete="off" spellCheck={false} disabled={busy}
        placeholder="https://example.com" aria-describedby="browser-origin-help"
        value={location.origin} onChange={event => setLocation({ ...location, origin: event.target.value })}/></label>
      <small className="client-hint" id="browser-origin-help">填写协议、主机和可选端口。网页仍可能加载其他来源的资源或发起跳转。工具核对最终网址和授权来源后，才会将该页的可见文字交给模型。</small>
      <label className="check-field"><input type="checkbox" checked={allowForms} disabled={busy} aria-describedby="browser-forms-help"
        onChange={event => setLocation({ ...location, allow_forms: event.target.checked })}/>允许填写和提交表单</label>
      <small className="client-hint" id="browser-forms-help">勾选并保存后，此对话可准备授权来源内的表单。每次提交前，你都需要核对网页地址、提交地址和全部字段值，并确认发送。</small>
      <div className="settings-actions">
        <button className="primary" disabled={busy || !endpoint || !origin || unchanged}>保存浏览器授权</button>
        {access && <button type="button" disabled={busy} onClick={() => void change(null)}>撤销浏览器授权</button>}
      </div>
    </form>}
    {(error || notice) && <p className="connection-feedback" role={error ? 'alert' : 'status'}>{error || notice}</p>}
  </>
}

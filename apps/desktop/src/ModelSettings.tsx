import { useState } from 'react'
import { integrate, type Connections, type ModelProfile } from './integrationClient'

export default function ModelSettings({ profiles, apply }: { profiles: ModelProfile[]; apply: (next: Connections) => void }) {
  const [id, setId] = useState(profiles[0]?.id ?? '')
  const current = profiles.find(p => p.id === id)
  const [name, setName] = useState(current?.name ?? '')
  const [base, setBase] = useState(current?.base_url ?? '')
  const [key, setKey] = useState('')
  const [models, setModels] = useState(current?.models.join('\n') ?? '')
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const [error, setError] = useState('')
  function select(profile?: ModelProfile) {
    setId(profile?.id ?? ''); setName(profile?.name ?? ''); setBase(profile?.base_url ?? '')
    setKey(''); setModels(profile?.models.join('\n') ?? ''); setMessage(''); setError('')
  }
  async function run(work: () => Promise<void>) {
    if (busy) return
    setBusy(true); setMessage(''); setError('')
    try { await work() } catch (e) { setError(String(e)) } finally { setBusy(false) }
  }
  async function save() {
    const next = await integrate<Connections>({ action: 'save_model', id: id || null, name,
      base_url: base, api_key: key || null, models: models.split('\n') })
    const saved = next.models.find(p => id ? p.id === id : !profiles.some(old => old.id === p.id))
    apply(next); select(saved); setMessage('模型服务已保存。')
  }
  return <>
    <div className="provider-heading"><h3>模型 API</h3></div>
    <p className="field-help">连接兼容 Chat Completions 的服务。每次发送时，所选服务会收到这条消息和本次对话最近已完成的问答。</p>
    <form onSubmit={e => { e.preventDefault(); void run(save) }}>
      {profiles.length > 0 && <label>已配置的服务<select aria-label="已配置的服务" disabled={busy} value={id} onChange={e => select(profiles.find(p => p.id === e.target.value))}>
        <option value="">添加新服务</option>{profiles.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}</select></label>}
      <label>服务名称<input value={name} disabled={busy} onChange={e => setName(e.target.value)} placeholder="例如：我的模型服务" required/></label>
      <label>API 基础地址<input type="url" readOnly={Boolean(current)} disabled={busy} value={base} onChange={e => setBase(e.target.value)}
        placeholder="https://api.example.com/v1" required/></label>
      <label>API Key<input type="password" autoComplete="new-password" disabled={busy} value={key} onChange={e => setKey(e.target.value)}
        placeholder={current?.has_key ? '已保存，留空沿用当前密钥' : '本机服务可留空'}/></label>
      <label>模型 ID<textarea aria-label="模型 ID" rows={3} disabled={busy} value={models} onChange={e => setModels(e.target.value)} placeholder="每行一个模型 ID，可先保存服务再获取列表"/></label>
      <div className="settings-actions"><button className="primary" disabled={busy || !name.trim() || !base.trim()}>保存模型服务</button>
        {current && <button type="button" disabled={busy || Boolean(key)} onClick={() => void run(async () => {
          const data = await integrate<{models: string[]}>({ action: 'discover_models', id })
          setModels(data.models.join('\n')); setMessage('已获取 ' + data.models.length + ' 个模型。保存后即可在对话中选择。')
        })}>获取模型列表</button>}</div>
    </form>
    {current && <button className="disconnect" disabled={busy} onClick={() => void run(async () => {
      const next = await integrate<Connections>({ action: 'remove_model', id })
      apply(next); select(next.models[0]); setMessage('已移除模型服务。')
    })}>移除模型服务</button>}
    {error ? <p className="connection-feedback" role="alert">{error}</p> : message && <p className="connection-feedback" role="status">{message}</p>}
  </>
}

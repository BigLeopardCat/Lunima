import { useState } from 'react'
import { Pencil, Plus } from 'lucide-react'
import { integrate, type Connections, type ModelProfile } from './integrationClient'

export default function ModelSettings({ profiles, apply, busy, run, notify }: {
  profiles: ModelProfile[]; apply: (next: Connections) => void; busy: boolean
  run: (work: () => Promise<void>) => Promise<void>; notify: (message: string) => void
}) {
  const [editing, setEditing] = useState<ModelProfile | 'new' | null>(null)
  const [name, setName] = useState('')
  const [base, setBase] = useState('')
  const [key, setKey] = useState('')
  const [manual, setManual] = useState(false)
  const [models, setModels] = useState('')
  const current = editing && editing !== 'new' ? editing : null
  function edit(profile?: ModelProfile) {
    setName(profile?.name ?? ''); setBase(profile?.base_url ?? ''); setKey('')
    setModels(profile?.models.join('\n') ?? ''); setManual(Boolean(profile?.models.length))
    notify(''); setEditing(profile ?? 'new')
  }
  function done(message = '') { setEditing(null); setKey(''); notify(message) }
  async function save() {
    const next = await integrate<Connections>({
      action: 'save_model', id: current?.id ?? null, name: name.trim() || new URL(base).hostname,
      base_url: base, api_key: key || null, models: manual ? models.split('\n') : null,
    })
    apply(next); done('模型服务已保存。')
  }
  if (!editing) return <>
    <div className="provider-heading"><h3>模型服务</h3></div>
    <p className="field-help">管理对话可用的模型与 API 凭据。</p>
    <h4 className="settings-section-title">自定义服务</h4>
    <div className="service-list">
      {profiles.map(p => <button type="button" className="service-row" key={p.id} disabled={busy}
        aria-label={'编辑 ' + p.name} onClick={() => edit(p)}>
        <span className="service-details"><strong>{p.name}</strong><small title={p.base_url}>{p.base_url}</small></span>
        <span className="service-count">{p.models.length} 个模型</span><Pencil size={15}/></button>)}
      <button type="button" className="service-add" disabled={busy} onClick={() => edit()}><Plus size={16}/>添加模型服务</button>
    </div>
  </>
  return <>
    <div className="provider-heading"><h3>{current ? '编辑模型服务' : '添加模型服务'}</h3></div>
    <p className="field-help">支持兼容 Chat Completions 的 API。发送时，服务会收到当前消息和本次对话最近完成的问答。</p>
    <form onSubmit={e => { e.preventDefault(); void run(save) }}>
      <label>API 基础地址<input type="url" readOnly={Boolean(current)} disabled={busy} value={base} onChange={e => setBase(e.target.value)}
        placeholder="https://api.example.com/v1" required/></label>
      <label>API Key<input type="password" autoComplete="new-password" disabled={busy} value={key} onChange={e => setKey(e.target.value)}
        placeholder={current?.has_key ? '留空沿用已保存的密钥' : '本机服务可留空'}/></label>
      <label>服务名称<input aria-label="服务名称" value={name} disabled={busy} onChange={e => setName(e.target.value)} placeholder="选填，默认使用服务域名"/></label>
      <fieldset className="model-source"><legend>可用模型</legend><div>
        <label><input type="radio" name="model-source" checked={!manual} disabled={busy} onChange={() => setManual(false)}/>从服务获取</label>
        <label><input type="radio" name="model-source" checked={manual} disabled={busy} onChange={() => setManual(true)}/>手动填写</label>
      </div>{manual && <textarea aria-label="模型 ID" rows={3} disabled={busy} value={models} onChange={e => setModels(e.target.value)} placeholder="每行一个模型 ID" required/>}</fieldset>
      <div className="settings-actions"><button className="primary" disabled={busy || !base.trim() || (manual && !models.trim())}>{busy ? '正在保存…' : '保存模型服务'}</button>
        <button type="button" disabled={busy} onClick={() => done()}>取消</button></div>
    </form>
    {current?.deepseek_web_available && <label><input type="checkbox" disabled={busy}
      checked={Boolean(profiles.find(p => p.id === current.id)?.deepseek_web_enabled)}
      onChange={e => { const enabled = e.target.checked; void run(async () => {
        apply(await integrate<Connections>({ action: 'set_deepseek_web', id: current.id, enabled }))
      }) }}/>允许工作区使用此服务搜索和读取网页（DeepSeek 按成功请求计费）</label>}
    {current && <button className="disconnect" disabled={busy} onClick={() => void run(async () => {
      apply(await integrate<Connections>({ action: 'remove_model', id: current.id })); done('已移除模型服务。')
    })}>移除模型服务</button>}
  </>
}

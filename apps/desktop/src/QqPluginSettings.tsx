import { useEffect, useRef, useState } from 'react'
import { ChevronRight } from 'lucide-react'
import { fileBase64 } from './chatAttachments'
import { integrate, type Connections, type QqCommand, type QqConfiguration, type QqConnectionState, type QqEvent, type QqEventIntent, type QqOwnerAssessment,
  type QqPrivateEventState, type QqPrivateReplies, type QqReplyState, type QqScope } from './integrationClient'

const events: { kind: QqEvent; label: string }[] = [
  { kind: 'c2c', label: '私聊消息' },
  { kind: 'group', label: '群聊 @机器人' },
  { kind: 'channel', label: '频道 @机器人' },
  { kind: 'guild_direct', label: '频道私信' },
]
const advancedEvents: { kind: QqEventIntent; label: string }[] = [
  { kind: 'guilds', label: '频道与子频道变更' },
  { kind: 'guild_members', label: '频道成员变更' },
  { kind: 'guild_messages', label: '频道消息活动' },
  { kind: 'guild_reactions', label: '频道消息表态' },
  { kind: 'message_audit', label: '消息审核' },
  { kind: 'forums', label: '频道论坛' },
  { kind: 'audio', label: '语音活动' },
  { kind: 'interaction', label: '按钮与互动事件' },
]
const connectionLabel: Record<QqConnectionState, string> = {
  disabled: '已断开', starting: '正在启动', connecting: '正在连接', connected: '已连接', reconnecting: '正在重连', error: '连接异常',
}
const replyLabel: Record<QqReplyState, string> = {
  disabled: '已暂停', model_required: '尚未选择模型', model_unavailable: '回复模型不可用', awaiting_scope: '等待来源授权', ready: '等待网关连接',
}
const privateEventLabel: Record<QqPrivateEventState, string> = {
  queued: '已接收并排队', duplicate: '重复事件已忽略', scope_denied: '来源未获授权', model_required: '尚未选择模型', model_unavailable: '回复模型不可用',
  malformed: '消息格式无效', unsupported_message: '暂不支持该消息', queue_full: '回复队列已满', legacy_ignored: '旧版已收到，等待重新发送',
}
const groupEventLabel = { ...privateEventLabel, subscription_disabled: '平台已送达，本机未订阅群 @', group_departed: '退群前的迟到消息已忽略' }
const ownerAssessmentLabel: Record<QqOwnerAssessment['state'], string> = {
  awaiting: '等待评估结果', quiet: '评估后安静略过', suppressed: '通知策略未发布',
  published: '已写入桌面通知', failed: '模型评估失败，已结束重试', unavailable: '暂无可核实的回执',
}
const eventName = (kind: QqEvent) => events.find(event => event.kind === kind)?.label ?? kind
const scopeKey = ({ kind, id }: QqScope) => `${kind}:${id}`
const mebibyte = 1024 * 1024

type Form = {
  appId: string; secret: string; profile: string; model: string; subscriptions: QqEvent[]; scopes: QqScope[]
  allGroupMentions: boolean; allowImages: boolean; eventIntents: QqEventIntent[]; privateReplies: QqPrivateReplies
  replyStyle: string; notifyOwner: boolean
}
type LiveStatus = { initial: QqConfiguration; latest: QqConfiguration | null }

export default function QqPluginSettings({ connections, active, busy, apply, run, notify }: {
  connections: Connections; active: boolean; busy: boolean; apply: (next: Connections) => void
  run: (work: () => Promise<void>) => Promise<void>; notify: (message: string) => void
}) {
  const { qq, qq_available: available, qq_installed: installed, models } = connections
  const [draft, setDraft] = useState<Form | null>(null)
  const [source, setSource] = useState<QqScope>({ kind: 'c2c', id: '' })
  const [live, setLive] = useState<LiveStatus | null>(null)
  const pickerRevision = useRef<string | null>(null)
  const modelService = useRef<HTMLSelectElement>(null)
  const originalAccountDraft = useRef<Form | null>(null)
  const saved: Form = {
    appId: qq?.app_id ?? '', secret: '', profile: qq?.profile ?? '', model: qq?.model ?? '',
    subscriptions: qq?.subscriptions ?? ['c2c'], scopes: qq?.scopes ?? [], allowImages: qq?.allow_images ?? false,
    allGroupMentions: qq?.all_group_mentions ?? false, eventIntents: qq?.event_intents ?? [], privateReplies: qq ? qq.private_replies ?? 'selected' : 'all',
    replyStyle: qq?.reply_style ?? '', notifyOwner: qq?.notify_owner ?? false,
  }
  const form = draft ?? saved
  const status = live?.initial === qq ? live.latest : qq

  useEffect(() => {
    if (!active || busy || !qq?.enabled) return
    let alive = true
    let timer = 0
    async function refresh(initial: QqConfiguration) {
      try {
        const next = await integrate<Connections>({ action: 'status' })
        if (alive) setLive({ initial, latest: next.qq?.app_id === initial.app_id ? next.qq : null })
      } catch {
        if (alive) setLive({ initial, latest: null })
      }
      if (alive) timer = window.setTimeout(() => void refresh(initial), 1500)
    }
    void refresh(qq)
    return () => { alive = false; window.clearTimeout(timer) }
  }, [active, busy, qq])

  function change(values: Partial<Form>) { setDraft({ ...form, ...values }) }
  function perform(command: QqCommand, message: string, reset = false) {
    void run(async () => {
      const next = await integrate<Connections>(command)
      if (reset) {
        originalAccountDraft.current = null
        setDraft(null); setSource({ kind: 'c2c', id: '' })
      }
      apply(next)
      notify(message)
    })
  }
  function saveConfiguration(value: Form, message: string) {
    perform({ action: 'save_qq', app_id: value.appId.trim(), secret: value.secret.trim() || null, profile: value.profile || null,
      model: value.model || null, scopes: value.scopes, subscriptions: value.subscriptions, allow_images: value.allowImages,
      all_group_mentions: value.allGroupMentions, event_intents: value.eventIntents, private_replies: value.privateReplies,
      reply_style: replyStyleChanged ? value.replyStyle.trim() : undefined,
      notify_owner: notifyOwnerChanged ? value.notifyOwner : undefined }, message, true)
  }

  const uploads = status?.uploads ?? []
  const uploadRevision = qq?.enabled ? status?.upload_revision ?? null : null
  const uploadBytes = uploads.reduce((total, item) => total + item.size_bytes, 0)
  function stageMedia(file: File, revision: string | null) {
    void run(async () => {
      if (!revision || revision !== uploadRevision) throw Error('QQ 授权已更改，请重新选择素材。')
      if (!file.size) throw Error('请选择非空文件。')
      if (file.size > 32 * mebibyte) throw Error('单个素材最多 32 MiB。')
      if (uploads.length >= 8 || uploadBytes + file.size > 64 * mebibyte) throw Error('最多暂存 8 个素材，共 64 MiB。')
      const data = await fileBase64(file)
      apply(await integrate<Connections>({ action: 'stage_qq_media', name: file.name, data, revision }))
      notify('QQ 素材已暂存。')
    })
  }

  const appId = form.appId.trim()
  const secret = form.secret.trim()
  const replacingAccount = Boolean(qq && appId !== qq.app_id)
  const defaultStyle = qq?.default_reply_style ?? connections.qq_defaults?.reply_style
  const canNotifyOwner = typeof (qq?.notify_owner ?? connections.qq_defaults?.notify_owner) === 'boolean'
  const replyStyleChanged = Boolean(defaultStyle && form.replyStyle.trim() !== (replacingAccount ? '' : saved.replyStyle))
  const notifyOwnerChanged = canNotifyOwner && form.notifyOwner !== (!replacingAccount && saved.notifyOwner)
  const selected = models.find(profile => profile.id === form.profile)
  const validModel = Boolean(form.model && selected?.models.includes(form.model))
  const services = models.filter(profile => profile.models.length > 0)
  const scopeOutsideSubscription = form.scopes.some(scope => !form.subscriptions.includes(scope.kind))
  const hasSubscription = form.subscriptions.length > 0 || form.eventIntents.length > 0
  const otherChanges = appId !== saved.appId || Boolean(secret) || form.allowImages !== saved.allowImages ||
    form.privateReplies !== saved.privateReplies || form.allGroupMentions !== saved.allGroupMentions ||
    replyStyleChanged || notifyOwnerChanged ||
    events.some(({ kind }) => form.subscriptions.includes(kind) !== saved.subscriptions.includes(kind)) ||
    advancedEvents.some(({ kind }) => form.eventIntents.includes(kind) !== saved.eventIntents.includes(kind)) ||
    form.scopes.map(scopeKey).sort().join() !== saved.scopes.map(scopeKey).sort().join()
  const dirty = otherChanges || form.profile !== saved.profile || form.model !== saved.model
  const canSave = /^[0-9]+$/.test(appId) && (appId === saved.appId || Boolean(secret)) &&
    hasSubscription && !scopeOutsideSubscription && dirty
  const canEnable = Boolean(qq?.verified_at && !dirty && hasSubscription && !scopeOutsideSubscription)
  const privateSubscribed = form.subscriptions.includes('c2c')
  const allPrivate = form.privateReplies === 'all'
  const sourceTypes = events.filter(({ kind }) => form.subscriptions.includes(kind) && (kind !== 'c2c' || !allPrivate) && (kind !== 'group' || !form.allGroupMentions))
  const visibleScopes = form.scopes.filter(({ kind }) => (kind !== 'c2c' || !allPrivate || !privateSubscribed) &&
    (kind !== 'group' || !form.allGroupMentions || !form.subscriptions.includes('group')))
  const scopeId = source.id.trim()
  const sourceKind = sourceTypes.find(({ kind }) => kind === source.kind)?.kind ?? sourceTypes[0]?.kind
  const addSource = { kind: sourceKind ?? source.kind, id: scopeId }
  const canAdd = !busy && form.scopes.length < 100
  const keys = new Set(form.scopes.map(scopeKey))
  const targets = replacingAccount ? [] : status?.targets.filter(target => sourceTypes.some(({ kind }) => kind === target.kind) && !keys.has(scopeKey(target))) ?? []
  const recentEvents = status?.recent_events ?? []
  const ready = status?.reply_state === 'ready' && status.state === 'connected'
  const reply = ready ? '可自动回复' : status ? replyLabel[status.reply_state] : qq?.enabled ? '状态暂不可用' : '已暂停'
  const privateEvent = status?.last_private_event
  const ownerAssessment = status?.last_owner_assessment
  const quickSetup = qq?.enabled && qq.verified_at && qq.private_replies === 'selected' &&
    qq.subscriptions.includes('c2c') && !qq.scopes.some(({ kind }) => kind === 'c2c')
  const quickModel = validModel && selected ? { profile: selected, id: form.model } :
    services.length === 1 && services[0].models.length === 1 ? { profile: services[0], id: services[0].models[0] } : null
  const lifecycle = !available ? '当前构建不可用' : !installed ? '未安装' : qq?.enabled ? '已启用' : '已停用'

  return <>
    <div className="provider-heading"><h3>QQ 机器人</h3><span className="connection-state" role="status">{lifecycle}</span></div>
    {!available ? <p className="field-help">当前 Lunima 安装包未提供 QQ 机器人插件。</p> : !installed ? <>
      <p className="field-help">在工作区安装 QQ 机器人插件后，即可绑定官方机器人账号。</p>
      <button type="button" className="primary" disabled={busy} onClick={() => perform({ action: 'install_qq' }, 'QQ 机器人插件已安装。')}>安装插件</button>
    </> : <>
      <p className="field-help">在 QQ 开放平台为机器人选择 WebSocket，并开启下方所选的事件。使用沙箱时，将你的 QQ 账号添加为测试成员。</p>
      <dl className="qq-status" aria-label="QQ 连接详情" aria-live="polite">
        <div><dt>账号</dt><dd>{qq?.verified_at ? '凭据已验证' : qq ? '等待验证' : '未配置'}</dd></div>
        <div><dt>WebSocket</dt><dd className={status?.state === 'connected' ? 'connection-state connected' : undefined}>
          {status ? connectionLabel[status.state] : qq?.enabled ? '读取状态失败' : '已断开'}</dd></div>
        <div><dt>自动回复</dt><dd className={ready ? 'connection-state connected' : undefined}>{reply}</dd></div>
      </dl>
      {status?.detail && <p className="qq-help" role={status.state === 'error' ? 'alert' : undefined}>{status.detail}</p>}
      {status?.enabled && status.subscriptions.includes('c2c') && <p className="qq-help" role="status">
        {privateEvent ? <>最近私聊 · {privateEventLabel[privateEvent.state]} · {new Date(privateEvent.received_at * 1000).toLocaleString()}</> : '尚未收到私聊'}
      </p>}
      {status?.enabled && (status.subscriptions.includes('group') || status.last_group_mention) && <p className="qq-help" role="status">
        {status.last_group_mention ? <>最近群 @ · {groupEventLabel[status.last_group_mention.state]} · {new Date(status.last_group_mention.received_at * 1000).toLocaleString()}</> : '本次配置下尚未收到群 @'}
      </p>}
      {status?.enabled && status.notify_owner && <p className="qq-help" role="status">
        最近主动提醒评估 · {ownerAssessment ? ownerAssessmentLabel[ownerAssessment.state] : '本次授权下暂无评估记录'}
        {ownerAssessment?.at_ms != null && ` · ${new Date(ownerAssessment.at_ms).toLocaleString()}`}
      </p>}
      {privateEvent?.state === 'legacy_ignored' && <p className="qq-help">旧版收到过私聊，当时未保存消息正文。开启回复后，请重新发送。</p>}
      {quickSetup && <div className="qq-quick-reply" aria-label="快速开启私聊自动回复" role="region">
        <p>让机器人从每个人发来的第一条私聊消息开始回复。</p>
        <p className="qq-help">{otherChanges ? '请先保存其他 QQ 设置。' : quickModel ?
          <>回复模型 <strong>{quickModel.profile.name} · {quickModel.id}</strong></> : '请先选择可用的回复模型。'}</p>
        <div className="settings-actions">
          {quickModel ? <button type="button" className="primary" disabled={busy || otherChanges}
            onClick={() => perform({ action: 'save_qq', app_id: saved.appId, secret: null, profile: quickModel.profile.id,
              model: quickModel.id, private_replies: 'all' }, '私聊自动回复已设置。', true)}>开启私聊自动回复</button> :
            <button type="button" onClick={() => modelService.current?.focus()}>选择回复模型</button>}
        </div>
      </div>}
      {qq && <div className="qq-lifecycle">
        <div className="settings-actions">
          {qq.enabled ? <button type="button" disabled={busy} onClick={() => perform({ action: 'set_qq_enabled', enabled: false }, 'QQ 机器人已停用。')}>停用并断开</button> :
            <button type="button" disabled={busy || !canEnable} onClick={() => perform({ action: 'set_qq_enabled', enabled: true }, '已启用 QQ 机器人，正在启动连接。')}>启用并连接</button>}
        </div>
        {!qq.enabled && <p className="qq-help">启用后，工作区所有者可在桌面文字对话中使用 QQ 操作，群发、管理操作和向新来源发送消息时会请求确认。</p>}
      </div>}
      {qq && <details className="qq-disclosure"><summary><span>最近 QQ 事件{recentEvents.length > 0 && `（${recentEvents.length}）`}</span><ChevronRight size={14} aria-hidden="true"/></summary>
        {recentEvents.length > 0 ? <ol className="qq-events" aria-label="最近收到的平台事件">
          {recentEvents.map(({ kind, event_id, received_at, source }, index) => {
            const time = new Date(received_at * 1000)
            return <li key={`${received_at}:${kind}:${event_id}:${index}`}><code>{kind}</code>
              <time dateTime={time.toISOString()}>{time.toLocaleString()}</time>
              {source && <span>来源 <code>{source.id}</code></span>}
              {event_id && <span>事件 ID <code>{event_id}</code></span>}</li>
          })}
        </ol> : <p className="qq-help">{status ? '暂无平台活动。' : '读取事件失败。'}</p>}
      </details>}

      <details className="qq-disclosure qq-media"><summary><span>QQ 素材</span><ChevronRight size={14} aria-hidden="true"/></summary>
        {qq?.enabled ? <p className="qq-help">可选择图片、视频、音频或其他文件。素材暂存在本机，60 分钟内可将 ID 提供给桌面对话。外发前仍需确认。</p> :
          <p className="qq-help">启用 QQ 机器人后，可在这里暂存要发送的文件。</p>}
        <label>选择 QQ 素材<input type="file" disabled={busy || !uploadRevision || uploads.length >= 8 || uploadBytes >= 64 * mebibyte}
          onClick={() => { pickerRevision.current = uploadRevision }} onChange={event => {
            const file = event.target.files?.[0]
            const revision = pickerRevision.current ?? uploadRevision
            pickerRevision.current = null
            event.target.value = ''
            if (file) stageMedia(file, revision)
          }}/></label>
        {uploadRevision && <p className="qq-help">单个素材最多 32 MiB，共可暂存 8 个素材且合计最多 64 MiB。</p>}
        {uploads.length > 0 && <ul className="qq-sources" aria-label="已暂存的 QQ 素材">
          {uploads.map(item => {
            const expiry = new Date(item.expires_at * 1000)
            return <li key={item.id}>
              <div><strong>{item.name}</strong><code aria-label="素材 ID">{item.id}</code>
                <small>{new Intl.NumberFormat().format(item.size_bytes)} B · 有效至 <time dateTime={expiry.toISOString()}>{expiry.toLocaleString()}</time></small>
              </div>
              <button type="button" disabled={busy || !uploadRevision} aria-label={`移除 ${item.name}`}
                onClick={() => perform({ action: 'remove_qq_media', id: item.id }, 'QQ 素材已移除。')}>移除</button>
            </li>
          })}
        </ul>}
      </details>

      <form onSubmit={e => {
        e.preventDefault()
        if (canSave) saveConfiguration(form, 'QQ 配置已保存。')
      }}>
        <div className="qq-form-section">
          <h4>机器人账号</h4>
          <label>AppID<input value={form.appId} onChange={e => {
            const value = e.target.value
            if (qq && !replacingAccount && value.trim() !== qq.app_id) {
              originalAccountDraft.current = form
              change({ appId: value, secret: '', scopes: [], allGroupMentions: false, allowImages: false, eventIntents: [],
                privateReplies: 'all', replyStyle: '', notifyOwner: false })
            } else if (qq && replacingAccount && value.trim() === qq.app_id) {
              const previous = originalAccountDraft.current ?? saved
              setDraft({ ...previous, appId: value })
              originalAccountDraft.current = null
            } else change({ appId: value })
          }} inputMode="numeric" autoComplete="off" maxLength={32} disabled={busy} required/></label>
          <label>AppSecret<input type="password" value={form.secret} onChange={e => change({ secret: e.target.value })} disabled={busy} maxLength={1024}
            autoComplete="new-password" placeholder={qq && appId === qq.app_id ? '留空沿用已保存的密钥' : '输入机器人密钥'} required={!qq || appId !== qq.app_id}/></label>
          {replacingAccount && <p className="qq-help">新账号需要重新验证，并使用下方显示的回复和订阅设置。</p>}
          <div className="settings-actions">
            <button type="button" disabled={busy || !qq || dirty} onClick={() => perform({ action: 'verify_qq' }, '腾讯已签发此机器人的访问凭据。')}>验证凭据</button>
            {qq && <button type="button" disabled={busy} onClick={() => perform({ action: 'disconnect', provider: 'qq' }, '已断开并移除本机的 QQ 账号配置。', true)}>移除 QQ 账号</button>}
          </div>
        </div>

        <div className="qq-form-section">
          <h4>回复模型</h4>
          {services.length > 0 ? <p className="qq-help">授权来源的消息将发送给所选模型服务。QQ 对话使用独立历史。</p> :
            <p className="qq-help">在「模型服务」中添加服务后，即可为 QQ 回复选择模型。</p>}
          <div className="qq-fields">
            <label>QQ 模型服务<select ref={modelService} aria-label="QQ 模型服务" value={form.profile} disabled={busy} onChange={e => {
              const profile = models.find(item => item.id === e.target.value)
              change({ profile: profile?.id ?? '', model: profile?.models[0] ?? '' })
            }}><option value="">未选择</option>
              {form.profile && !selected?.models.length && <option value={form.profile} disabled>已保存的服务不可用</option>}
              {services.map(profile => <option key={profile.id} value={profile.id}>{profile.name}</option>)}
            </select></label>
            <label>QQ 回复模型<select aria-label="QQ 回复模型" value={form.model} disabled={busy || !selected?.models.length} onChange={e => change({ model: e.target.value })}>
              <option value="" disabled>请选择</option>
              {form.model && !validModel && <option value={form.model} disabled>{form.model}（不可用）</option>}
              {selected?.models.map(model => <option key={model} value={model}>{model}</option>)}
            </select></label>
          </div>
          {form.model && !validModel && <p className="qq-help">请选择其他回复模型。已保存的模型当前不可用。</p>}
          {defaultStyle && <>
            <label><span id="qq-reply-style-label">QQ 回复口吻</span><textarea aria-labelledby="qq-reply-style-label" value={form.replyStyle} rows={3} maxLength={8000} disabled={busy}
              placeholder="留空使用泠月喵的默认口吻" aria-describedby="qq-reply-style-help" onChange={e => change({ replyStyle: e.target.value })}/></label>
            <p className="qq-help" id="qq-reply-style-help">只应用于发往 QQ 的回复。</p>
            <details className="qq-disclosure"><summary><span>查看默认口吻</span><ChevronRight size={14} aria-hidden="true"/></summary>
              <p className="qq-help">{defaultStyle}</p></details>
          </>}
          {canNotifyOwner && <>
            <label className="check-field"><input type="checkbox" checked={form.notifyOwner} disabled={busy} aria-describedby="qq-owner-notices-help"
              onChange={e => change({ notifyOwner: e.target.checked })}/>让 Lunima 主动告诉我值得关注的 QQ 动态</label>
            <p className="qq-help" id="qq-owner-notices-help">Lunima 用所选模型判断已授权来源的消息和活动，在桌面通知里分享有趣、有用或重要的发现。</p>
          </>}
        </div>

        <div className="qq-form-section">
          <fieldset className="qq-subscriptions"><legend>事件订阅</legend>
            {events.map(({ kind, label }) => <label className="check-field" key={kind}>
              <input type="checkbox" checked={form.subscriptions.includes(kind)} disabled={busy} onChange={e => change({ subscriptions: e.target.checked ?
                [...form.subscriptions, kind] : form.subscriptions.filter(item => item !== kind) })}/>{label}
            </label>)}
          </fieldset>
          <p className="qq-help">QQ 私聊和群聊共用一个网关订阅，Lunima 只处理勾选的事件类型。</p>
          {!hasSubscription && <p className="qq-help">至少选择一种事件。</p>}
          {form.subscriptions.includes('group') && <>
            <label className="check-field"><input type="checkbox" checked={form.allGroupMentions} disabled={busy}
              onChange={e => change({ allGroupMentions: e.target.checked })}/>接收并回复所有群里的 @机器人</label>
            <p className="qq-help">未勾选时，仅保存回复名单内的群 @。选好模型后，机器人会在原群回复。桌面对话可查询本机收到的群 @ 和已观察到的群。</p>
          </>}
          {privateSubscribed && <div className="qq-private-replies">
            <label>私聊回复范围<select aria-label="私聊回复范围" value={form.privateReplies} disabled={busy}
              onChange={e => change({ privateReplies: e.target.value as QqPrivateReplies })}>
              <option value="all">所有发来私聊的人</option><option value="selected">仅已授权的联系人</option>
            </select></label>
            <p className="qq-help">{allPrivate ? '选好模型并启用连接后，机器人会从每个人发来的第一条私聊消息开始回复。' : '在回复名单中授权需要自动回复的联系人。'}</p>
          </div>}
          <details className="qq-disclosure"><summary><span>高级事件订阅</span><ChevronRight size={14} aria-hidden="true"/></summary>
            <p className="qq-help">在 QQ 开放平台开通相应权限。非对话活动的类型、事件 ID 和时间显示在「最近 QQ 事件」。</p>
            <fieldset className="qq-subscriptions" aria-label="附加平台事件">
              {advancedEvents.map(({ kind, label }) => <label className="check-field" key={kind}>
                <input type="checkbox" checked={form.eventIntents.includes(kind)} disabled={busy} onChange={e => change({ eventIntents: e.target.checked ?
                  [...form.eventIntents, kind] : form.eventIntents.filter(item => item !== kind) })}/>{label}
              </label>)}
            </fieldset>
          </details>
          <label className="check-field"><input type="checkbox" checked={form.allowImages} disabled={busy}
            onChange={e => change({ allowImages: e.target.checked })}/>将授权来源的图片发送给模型</label>
          {(sourceTypes.length > 0 || visibleScopes.length > 0) && <h4>回复名单</h4>}
          {sourceTypes.length > 0 && <p className="qq-help">可使用连接后发现的来源 ID，或手动添加来源。</p>}
          {visibleScopes.length > 0 && <ul className="qq-sources" aria-label="回复授权配置">
            {visibleScopes.map(scope => <li key={scopeKey(scope)}><span>{eventName(scope.kind)} <code>{scope.id}</code></span>
              <button type="button" disabled={busy} aria-label={`撤销 ${eventName(scope.kind)} ${scope.id}`}
                onClick={() => change({ scopes: form.scopes.filter(item => scopeKey(item) !== scopeKey(scope)) })}>撤销</button>
            </li>)}
          </ul>}
          {scopeOutsideSubscription && <p className="qq-help">请恢复对应事件订阅，或撤销该类来源的回复授权。</p>}
          {targets.length > 0 && <ul className="qq-sources" aria-label="发现的来源">
            {targets.map(target => <li key={scopeKey(target)}><span>{eventName(target.kind)} <code>{target.id}</code></span>
              <button type="button" disabled={!canAdd} aria-label={`授权 ${eventName(target.kind)} ${target.id}`}
                onClick={() => change({ scopes: [...form.scopes, target] })}>授权</button>
            </li>)}
          </ul>}
          {sourceKind && <div className="qq-fields qq-source-entry">
            <label>来源类型<select aria-label="来源类型" value={sourceKind} disabled={busy} onChange={e => setSource({ ...source, kind: e.target.value as QqEvent })}>
              {sourceTypes.map(({ kind, label }) => <option key={kind} value={kind}>{label}</option>)}
            </select></label>
            <label>来源 ID<input value={source.id} onChange={e => setSource({ ...source, id: e.target.value })} disabled={busy} maxLength={256} autoComplete="off"/></label>
            <button type="button" onClick={() => { change({ scopes: [...form.scopes, addSource] }); setSource({ kind: sourceKind, id: '' }) }}
              disabled={!canAdd || !/^[a-zA-Z0-9_-]{1,256}$/.test(scopeId) || keys.has(scopeKey(addSource))}>添加来源</button>
          </div>}
          {form.scopes.length >= 100 && <p className="qq-help">最多可授权 100 个来源。</p>}
        </div>
        <div className="settings-actions"><button type="submit" className="primary" disabled={busy || !canSave}>保存 QQ 配置</button>
          {dirty && <small className="qq-help">有未保存的更改</small>}</div>
      </form>
      <button type="button" className="disconnect" disabled={busy} onClick={() => perform({ action: 'remove_qq' }, 'QQ 机器人插件和本机配置已移除。', true)}>移除插件</button>
    </>}
  </>
}

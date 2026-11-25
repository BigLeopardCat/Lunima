import { Fragment } from 'react'
import type { ActionReview, ReviewChoice } from './client'
import type { FolderAccess } from './workspaceFiles'

const qqActions: Record<string, string> = {
  'c2c.send': '发送 QQ 私聊消息',
  'group.send': '发送 QQ 群消息',
  'channel.send': '发送 QQ 频道消息',
  'guild_dm.send': '发送 QQ 频道私信',
  'c2c.recall': '撤回 QQ 私聊消息',
  'group.recall': '撤回 QQ 群消息',
  'channel.recall': '撤回 QQ 频道消息',
  'guild_dm.recall': '撤回 QQ 频道私信',
  'channel.edit_message': '编辑 QQ 频道消息',
  'group.remove_members': '移出 QQ 群成员',
  'group.update_blacklist': '修改 QQ 群黑名单',
  'group.restrict_members': '修改 QQ 群成员的发言限制',
  'group.approve_join': '处理 QQ 入群申请',
  'group.create_join_strategy': '创建 QQ 入群审批规则',
  'group.update_join_strategy': '修改 QQ 入群审批规则',
  'group.delete_join_strategy': '删除 QQ 入群审批规则',
  'group.execute_join_strategy': '对待处理的 QQ 入群申请应用审批规则',
  'group.update_join_whitelist': '修改 QQ 入群白名单',
  'bot.update_menu': '替换 QQ 机器人的全局菜单',
  'bot.create_panel': '创建 QQ 指令面板',
  'bot.update_panel': '修改 QQ 指令面板',
  'bot.delete_panel': '删除 QQ 指令面板',
  'bot.update_panel_target': '修改 QQ 指令面板的可用范围',
  'bot.delete_media_image': '删除 QQ 图片素材',
  'channel.create': '创建 QQ 子频道',
  'channel.update': '修改 QQ 子频道',
  'channel.delete': '删除 QQ 子频道',
  'guild.remove_member': '移出 QQ 频道成员',
  'guild.create_role': '创建 QQ 频道身份组',
  'guild.update_role': '修改 QQ 频道身份组',
  'guild.delete_role': '删除 QQ 频道身份组',
  'guild.assign_role': '分配 QQ 频道身份组',
  'guild.remove_role': '移除成员的 QQ 频道身份组',
  'guild.mute': '修改 QQ 频道禁言设置',
  'guild.mute_member': '修改 QQ 频道成员的禁言设置',
  'channel.update_member_permissions': '修改成员的 QQ 子频道权限',
  'channel.update_role_permissions': '修改身份组的 QQ 子频道权限',
  'guild.announce': '发布 QQ 频道公告',
  'channel.announce': '发布 QQ 子频道公告',
  'guild.remove_announcement': '撤下 QQ 频道公告',
  'channel.remove_announcement': '撤下 QQ 子频道公告',
  'channel.clear_pins': '清除 QQ 子频道置顶消息',
  'channel.delete_schedule': '删除 QQ 子频道日程',
}
const targets: Record<string, string> = {
  user_openid: '用户', user_id: '用户', user_ids: '用户', user_openids: '用户',
  member_openid: '成员', member_openids: '成员', message_id: '消息', msg_id: '原消息',
  group_openid: '群', group_openids: '群', group_ids: '群', guild_id: '频道',
  channel_id: '子频道', role_id: '身份组', strategy_id: '审批规则', join_request_id: '入群申请',
  whitelist_users: '白名单用户', panel_id: '指令面板', image_id: '图片素材',
  schedule_id: '日程', upload_id: '待上传文件', to: '收件人', target: '目标',
}

function object(value: unknown): Record<string, unknown> | undefined {
  if (value && typeof value === 'object' && !Array.isArray(value)) return value as Record<string, unknown>
}

function parse(text: string) {
  try { return object(JSON.parse(text)) } catch { return undefined }
}

function browserForm(args: Record<string, unknown> | undefined) {
  const { url, action, fields } = args ?? {}
  const entries = Object.entries(object(fields) ?? {})
  if (typeof url !== 'string' || !url || typeof action !== 'string' || !action || !entries.length ||
      !entries.every((entry): entry is [string, string] => typeof entry[1] === 'string')) return undefined
  return { url, action, fields: entries }
}

function identifier(value: unknown): string | undefined {
  if (typeof value === 'string' && value.trim()) return value
  if (typeof value === 'number') return String(value)
  if (Array.isArray(value)) {
    const ids = value.filter(v => typeof v === 'string' || typeof v === 'number')
    if (ids.length) return ids.slice(0, 3).join('、') + (ids.length > 3 ? ` 等 ${ids.length} 项` : '')
  }
}

export interface ReviewControls {
  disabled: boolean
  submitted: boolean
  decide: (request: string, choice: ReviewChoice) => void
  stop: () => void
}

export default function PluginReview({ approval, controls, folderAccess }: {
  approval: ActionReview; controls?: ReviewControls; folderAccess?: FolderAccess | null
}) {
  const { action, request } = approval
  const input = parse(action.input)
  const binding = parse(action.resource)
  const plugin = identifier(binding?.plugin)
  const operation = identifier(input?.operation) ?? action.tool
  const args = object(input?.arguments)
  const body = object(args?.body)
  const qq = plugin === 'qq'
  const createDocument = plugin === 'workspace_files' && operation === 'create_document'
  const runCommand = plugin === 'workspace_files' && operation === 'run_command'
  const command = runCommand && typeof args?.command === 'string' ? args.command : undefined
  const workingFolder = folderAccess?.commands && folderAccess.revision === binding?.revision ? folderAccess.root : undefined
  const submitForm = plugin === 'browser' && operation === 'submit_form'
  const form = submitForm ? browserForm(args) : undefined
  const operationLabel = createDocument ? '新建文档' : qq && Object.hasOwn(qqActions, operation) ? qqActions[operation] : operation === 'send' ? '发送消息' : operation
  const fields = { ...args, ...object(args?.path), ...body }
  const destination = Object.entries(fields).flatMap(([key, value]) => {
    if (!Object.hasOwn(targets, key)) return []
    const id = identifier(value) ?? identifier(object(value)?.id)
    return id ? [`${targets[key]} ${id}`] : []
  }).join(' · ')
  const content = createDocument ? fields.text : fields.content ?? object(fields.markdown)?.content ?? fields.name
  const endpoint = createDocument ? '此对话的工作目录' : qq ? 'QQ' : plugin ?? action.tool
  const destinationLabel = createDocument ? identifier(fields.name) : destination || (!binding && action.resource) || endpoint
  const consequence = submitForm
    ? '确认后将向提交地址发送这些字段。发送新要求会撤回这次确认。'
    : fields.add_to_member_blacklist === true || fields.add_blacklist === true
      ? '执行后，相关成员也会被加入黑名单。'
      : `确认后将通过 ${endpoint} 执行。发送新要求会撤回这次确认。`
  const declined = approval.kind === 'action_declined'
  const canApprove = (!submitForm || Boolean(form)) && (!runCommand || Boolean(command && workingFolder))

  return <section className="plugin-review" aria-label={runCommand ? 'PowerShell 命令确认' : submitForm ? '表单提交确认' : '插件操作确认'}>
    <h3>{declined ? '已拒绝这次操作' : runCommand ? '确认 PowerShell 命令' : submitForm ? '确认表单内容' : '确认插件操作'}</h3>
    {runCommand ? <>
      <dl>
        <dt>工作目录</dt><dd className="plugin-review-verbatim">
          {workingFolder ?? (folderAccess === undefined ? '正在核对工作目录授权…' : '工作目录授权已变更或 PowerShell 已关闭。')}
        </dd>
      </dl>
      {command ? <pre aria-label="PowerShell 脚本" tabIndex={0}><code>{command}</code></pre> : <p role="alert">无法核对命令内容。</p>}
      <p>命令以当前 Windows 用户的权限运行，可读取或修改工作目录以外的内容。</p>
    </> : submitForm ? form ? <>
      <dl>
        <dt>网页地址</dt><dd className="plugin-review-verbatim">{form.url}</dd>
        <dt>提交地址</dt><dd className="plugin-review-verbatim">{form.action}</dd>
      </dl>
      <section aria-label="表单字段">
        <strong>表单字段</strong>
        <dl className="plugin-review-form-fields">
          {form.fields.map(([name, value]) => <Fragment key={name}>
            <dt className="plugin-review-verbatim">{name}</dt>
            <dd className="plugin-review-verbatim">{value || <small>（空值）</small>}</dd>
          </Fragment>)}
        </dl>
      </section>
    </> : <p role="alert">无法核对表单的地址或字段。</p> : <dl>
      <dt>操作</dt><dd>{operationLabel}</dd>
      <dt>目标</dt><dd>{destinationLabel}</dd>
      {typeof content === 'string' && content.length > 0 && <><dt>内容</dt><dd className="plugin-review-content">{content}</dd></>}
    </dl>}
    {declined ? <p>可以补充或调整本轮要求。</p> :
      controls?.submitted ? <p role="status">已提交决定，正在更新…</p> :
      controls && !runCommand && canApprove && <p>{consequence}</p>}
    <details>
      <summary>技术详情</summary>
      <dl>
        <dt>工具</dt><dd>{action.tool}</dd>
        <dt>操作代码</dt><dd>{operation}</dd>
        <dt>确认编号</dt><dd>{request}</dd>
      </dl>
      {action.input && <pre>{input ? JSON.stringify(input.arguments ?? input, null, 2) : action.input}</pre>}
    </details>
    {controls && <div className="card-actions">
      {declined ? <button type="button" disabled={controls.disabled} onClick={controls.stop}>结束本轮</button> :
        <>
          <button type="button" className="primary" disabled={controls.disabled || !canApprove}
            onClick={() => controls.decide(request, 'Approve')}>{runCommand ? '确认运行命令' : submitForm ? '确认提交表单' : '允许执行'}</button>
          <button type="button" className="quiet" disabled={controls.disabled}
            onClick={() => controls.decide(request, 'Decline')}>{runCommand ? '拒绝运行命令' : submitForm ? '拒绝提交表单' : '拒绝'}</button>
        </>}
    </div>}
  </section>
}

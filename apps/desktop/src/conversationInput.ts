import { chatRoom, modelForTurn, type ActionReview, type Command, type Snapshot, type SteeringMode, type Workspace } from './client'

const active = (task: Snapshot) => ['accepted', 'running', 'waiting'].includes(task.state)
const plain = (text: string) => text.trim().replace(/^请(?:帮我)?\s*/u, '').replace(/[。！.!]+$/u, '').trim()
const pendingQuestion = (task: Snapshot) => task.input_requests?.find(r => r.state === 'pending')
const pendingDelivery = (task: Snapshot) => task.delivery?.state === 'pending' ? task.delivery : undefined
export const review = (task: Snapshot) => task.waiting_on?.find((w): w is ActionReview => w.kind === 'action_approval' || w.kind === 'action_declined')
export const waitingReceipts = (task: Snapshot) => (task.pending_receipts ?? []).filter(p =>
  p.evidence || task.waiting_on?.some(w => 'operation' in w && w.operation === p.operation))
export const atCheckpoint = (task: Snapshot) => task.state === 'waiting' &&
  (task.waiting_on?.some(w => w.kind === 'before_dispatch') || task.problem?.startsWith('paused before'))
export const modelCall = (tool: string) => tool === 'model.reply' || tool === 'model.plan'
export function waitingOnlyOnModel(task: Snapshot | null) {
  if (task?.state !== 'waiting' || pendingQuestion(task) || pendingDelivery(task)) return false
  const receipts = task.pending_receipts ?? []
  const waits = task.waiting_on ?? []
  return receipts.length > 0 && waits.length > 0 &&
    receipts.every(r => r.version === task.version && Boolean(r.evidence) && modelCall(r.action.tool)) &&
    waits.every(w => w.kind === 'receipt_review' && receipts.some(r => r.operation === w.operation)) &&
    task.observations.every(o => modelCall(o.action.tool) || o.action.tool === 'plugin.read')
}

// Bind a draft to the task or request it was composed against. Moving between workers
// on the same goal is fine. Answering a different person, question or approval is not.
export function inputAddress(task: Snapshot | null, version: number) {
  if (!task || waitingOnlyOnModel(task) || (!active(task) && !pendingDelivery(task))) return 'message'
  return JSON.stringify([task.id, version, pendingQuestion(task)?.id, pendingDelivery(task)?.id, review(task)?.request,
    Boolean(atCheckpoint(task)), waitingReceipts(task).map(p => p.operation).sort()])
}

type Control = Extract<Command, { Cancel: unknown } | { Reply: unknown } |
  { Recheck: unknown } | { Prioritize: unknown } |
  { ChangePlan: unknown }>
type Intent =
  | { kind: 'control'; command: (commandId: string) => Control }
  | { kind: 'steer'; mode: SteeringMode }
  | { kind: 'status'; task: string; conversation: string }
  | { kind: 'chat' }
  | { kind: 'notice'; text: string }

const notice = (text: string): Intent => ({ kind: 'notice', text })
const control = (command: (id: string) => Control): Intent => ({ kind: 'control', command })
const replaces = (text: string) => !/[?？]$/u.test(text) &&
  /^(?:(?:把|将)?(?:原(?:来|先)?的?|当前的?)?(?:目标|任务|要求)(?:改成|改为|换成|换为)|(?:改成|改为|换成|换个目标[，,：:\s])|(?:不做原来的了|原计划作废)[，,：:\s]|新目标[：:])/u.test(text)
const cancelTask = /^(?:(?:取消|停止|终止)(?:当前|本轮|这项|这个|这次)?(?:的)?(?:任务|委托|回复|生成)|取消本轮|停止本轮)$/u
const progressQuestion = /^(?:(?:请问\s*)?(?:这个任务|这项任务|当前任务|本轮任务|任务)?(?:现在|当前|目前)?(?:的)?(?:进度(?:怎么样|如何|到哪(?:一步)?了)|进展(?:怎么样|如何|到哪(?:一步)?了)|(?:做|进行|处理)到哪(?:儿|里|一步)?了|做完了吗|完成了吗))$/u
const shortStatusQuestions = new Set(['进度', '现在什么情况', '有进展吗', '怎么样了', 'any progress', 'status'])
function asksStatus(raw: string) {
  const text = raw.trim()
  const question = text.replace(/[?？。！!]+$/u, '').trim().toLowerCase()
  return /^[?？]+$/u.test(text) || shortStatusQuestions.has(question) || progressQuestion.test(question)
}

export function canContinueChat(task: Snapshot, finding: boolean) {
  return Boolean(chatRoom(task) && (modelForTurn(task) || finding))
}

export function routeMessage(task: Snapshot | null, version: number, workspace: Workspace,
  useModel: boolean, raw: string, finding: boolean): Intent {
  const text = plain(raw)
  if (task) {
    const target = (command_id: string) => ({ task: task.id, version, command_id })
    const delivery = pendingDelivery(task)
    const running = active(task)
    const request = pendingQuestion(task)
    const conversation = chatRoom(task)
    if (running && (cancelTask.test(text) || (!request && !delivery && /^(?:不用继续了|先停一下|停下来|停止)$/u.test(text)))) {
      return control(id => ({ Cancel: target(id) }))
    }
    if (running && conversation && asksStatus(raw)) {
      return workspace.supports_task_status ? { kind: 'status', task: task.id, conversation } : notice('请重启 Lunima 后再次查看任务状态。')
    }
    if (!canContinueChat(task, finding)) return notice('这条历史记录仅供查看。可以新建对话继续。')
    if (delivery) return notice('这项交付需要在发起请求的宿主中核对。')
    if (running) {
      const approval = review(task)
      if (/^(?:优先处理(?:这项任务)?|把这项任务优先处理|恢复普通优先级)$/u.test(text) && workspace.supports_collaboration) {
        return control(id => ({ Prioritize: { target: target(id), urgent: text !== '恢复普通优先级' } }))
      }
      const check = /^(?:重新)?核(?:对|实)(?:一下)?(?:原|这次|这个)?操作(?:\s+([\w-]+))?$/u.exec(text)
      if (check && task.state === 'waiting') {
        const receipts = waitingReceipts(task)
        const receipt = check[1] ? receipts.find(p => p.operation === check[1]) : receipts.length === 1 ? receipts[0] : undefined
        return receipt ? control(() => ({ Recheck: { task: task.id, operation: receipt.operation } }))
          : notice(receipts.length ? '请在「核对操作」后写明要核实的操作编号。' : '当前没有等待核实的外部操作。')
      }
      const replace = replaces(text)
      if (approval || replace) {
        if (workspace.supports_steering) return { kind: 'steer', mode: replace ? 'replace' : 'append' }
        if (workspace.supports_collaboration) return control(id => ({ ChangePlan: {
          target: target(id), text: replace ? raw : task.goal + '\n\n' + raw,
        } }))
      }
      if (request) return control(id => ({ Reply: { target: target(id), request: request.id, text: raw } }))
      if (waitingOnlyOnModel(task)) return useModel ? { kind: 'chat' } : notice('请先选好本轮使用的模型。')
      if (workspace.supports_steering && (task.state !== 'waiting' ||
        task.delegates?.some(d => ['accepted', 'running', 'waiting'].includes(d.state)))) {
        return { kind: 'steer', mode: 'append' }
      }
      if (atCheckpoint(task)) return notice('这一步需要在发起请求的宿主中放行。')
      if (waitingReceipts(task).length) return notice('上一次操作的结果尚待核实。可以回复「核对原操作」或「取消本轮」。')
      return notice('当前执行器暂不能接收这项变更。可以取消本轮或新开对话。')
    }
  }
  if (useModel) return { kind: 'chat' }
  return notice('请先选好本轮使用的模型。')
}

import { invoke } from '@tauri-apps/api/core'
import type { ChatAttachment } from './chatAttachments'

export type TaskState = 'accepted' | 'running' | 'waiting' | 'completed' | 'cancelled' | 'failed'
export interface Context { tenant: string; subject: string; conversation: string; agent: string }
export interface Summary { id: string; goal: string; state: TaskState; version: number; context?: Context | null }
export type SteeringMode = 'append' | 'replace'
export interface SteeringReceipt {
  version: number; mode: SteeringMode; text: string
  in_flight: number; withdrawn_peers: number; retained_peers: number
}
interface InputRequest { id: string; question: string; state: 'pending' | 'answered' | 'withdrawn'; reply: string | null; choices?: {label: string; value: string}[] }
export interface StatusExchange { sequence: number; version: number; at_ms: number; question: string; reply: string }
export interface SentMessage { id: string; text: string; destination_conversation?: string; sent_at_ms: number; replaces_artifact?: boolean; delivery_note?: string }
export interface TurnActivity {
  tool: string; label?: string; status: string; count: number; exit_code?: number
}
export interface Turn { id: string; goal: string; state: TaskState; artifact: string | null; problem: string | null; grants: {tool: string; resource: string}[]; origin?: string; attachments?: ChatAttachment[]; original_goal?: string; steering?: SteeringReceipt[]; model_failure?: 'rejected' | 'undelivered'
  sent_at_ms?: number; answered_at_ms?: number; received_at_ms?: number; source_conversation?: string
  sent_messages?: SentMessage[]
  input_times?: Record<number, number>; steering_times?: Record<number, number>
  activity?: TurnActivity[]
  input_requests?: (InputRequest & { version: number; question_sequence?: number; reply_sequence?: number })[]; earlier_questions_omitted?: boolean
  status_exchanges?: StatusExchange[]; earlier_statuses_omitted?: boolean }
export function chatRoom(task?: Summary | null) {
  const c = task?.context
  if (c?.tenant === 'lunima-desktop' && c.subject === 'workspace-owner') return c.conversation
}
export function conversationKey(task: Summary) { return chatRoom(task) ?? task.id }
export type ConversationAction = 'pin' | 'unpin' | 'archive' | 'restore' | 'delete'
export type ConversationIndex = Record<string, { pinned: boolean; archived: boolean }>
export function modelForTurn(turn?: Pick<Turn, 'grants'> | null) {
  const grant = turn?.grants?.find(g => g.tool === 'model.reply' || g.tool === 'model.plan')
  if (grant) {
    try { const s: unknown = JSON.parse(grant.resource)
      if (s && typeof s === 'object' && 'model' in s && typeof s.model === 'string' && 'profile' in s && typeof s.profile === 'string')
        return {profile: s.profile, model: s.model}
    } catch { /* Older receipts may omit model information. */ }
  }
}
interface Action { tool: string; resource: string; input: string }
export interface Delivery {
  id: string; task: string; action: Action; purpose: string; required: boolean
  state: 'pending' | 'approved' | 'declined' | 'withdrawn'; executor: string | null; result: string | null
}
export interface ActionReview { kind: 'action_approval' | 'action_declined'; request: string; action: Action }
export type ReviewChoice = 'Approve' | 'Decline'
export interface Snapshot extends Summary {
  outcome?: 'not_sent'
  conversation_model?: {profile: string; model: string}
  grants: Turn['grants']
  artifact: string | null; problem: string | null; cursor: number; delivery?: Delivery
  observations: { action: Action; output: string }[]
  waiting_on?: ({ kind: 'receipt_review' | 'prior_operation'; operation: string } |
    ActionReview |
    { kind: 'before_dispatch' | 'delivery_approval' | 'delivery_declined' | 'user_input' | 'peer_replies' })[]
  pending_receipts?: { operation: string; version: number; action: Action; evidence?: string }[]
  answers?: { question: string; text: string; version: number }[]
  input_requests?: InputRequest[]
  delegates?: {task:string; agent:string; conversation:string; question:string; state:TaskState; reply:string|null}[]
  requested_by?: string
  progress?: string
  urgent?: boolean
}
export interface InboxEvent { cursor:number; task:string; sequence:number; conversation:string; agent:string; kind:string; subject:string; read:boolean }
export interface ScheduledFollowUp { conversation:string; agent:string; source:string; event_id:string; due_at_ms:number; goal:string }
export interface Workspace {
  workspace: string
  supports_scoped_memory?: boolean
  supports_workspace_actions?: boolean
  supports_conversation_messages?: boolean
  executor_notice?: string | null
  supports_chat?: boolean
  supports_collaboration?: boolean
  supports_attachments?: boolean
  supports_steering?: boolean
  supports_conversation_management?: boolean
  supports_task_status?: boolean
}
export interface Refresh { cursor: number; tasks?: Summary[]; selected?: Snapshot | null; turns?: Turn[]; inbox?:InboxEvent[]; conversations?: ConversationIndex }
type Target = { task: string; version: number; command_id: string }
export type MemoryScope = 'subject' | 'conversation'
export interface MemoryEntry {
  key: string; value: string; revision: number; source_task: string; source_conversation: string
}
type MemoryTarget = { task: string; topic: string; scope: MemoryScope; key: string; revision: number; command_id: string }
export type Command =
  | { Memories: { task: string; topic: string; scope: MemoryScope; after?: string } }
  | { Remember: { target: MemoryTarget; value: string } }
  | { Forget: { target: MemoryTarget } }
  | { ManageConversation: { task: string; action: ConversationAction } }
  | { Chat: { command_id: string; conversation: string; profile: string; model: string; text: string; anchor?:string; coordinated?:boolean; peer?:string[]; allow_follow_up?:boolean; attachment_ids?: string[]; memory_topic?: string[]; session_memory_topic?: string[]; workspace_actions?: boolean; allow_conversation_messages?: boolean } }
  | { TaskStatus: { task: string; conversation: string; command_id: string; text: string } }
  | { Refresh: { after: number | null; task: string | null } }
  | { Watch: {after: number | null} }
  | { Inbox:{before:number|null} } | 'FollowUps'
  | { ScheduleFollowUp:{id:string; due_at_ms:number; profile:string; model:string; text:string} }
  | { CancelFollowUp:{conversation:string; source:string; event_id:string} } | { MarkRead:{task:string;sequence:number} }
  | { ChangePlan:{target:Target;text:string} } | { Prioritize:{target:Target;urgent:boolean} }
  | { Steer: { target: Target; mode: SteeringMode; text: string } }
  | { Show: { task: string } }
  | { ReadDraft: { task: string; shared: boolean } }
  | { Reply: { target: Target; request: string; text: string } }
  | { ReviewAction: { target: Target; request: string; choice: ReviewChoice } }
  | { Cancel: Target }
  | { Recheck: { task: string; operation: string } }

export const connect = () => invoke<Workspace>('connect')
export const request = <T,>(command: Command) => invoke<T>('request', { command })
export const labels: Record<TaskState, string> = {
  accepted: '已接收', running: '执行中', waiting: '等你决定', completed: '已完成', cancelled: '已取消', failed: '执行失败',
}
export function source(task: Snapshot, name: string): { path: string; content: string } | undefined {
  const read = task.observations.find(o => o.action.tool === 'document.read' && o.action.resource === name)
  return read && JSON.parse(read.output)
}

export function title(goal: string) {
  if (goal.includes('先向我核实乙方案')) return '乙方案 · 离线核实'
  if (goal.startsWith('慢速复核')) return goal.includes('只比较') ? '慢速复核 · 离线能力' : '慢速复核 · 两份方案'
  if (goal.startsWith('将这份比较稿')) return '分享比较稿'
  if (goal.includes('只比较')) return '甲乙方案 · 离线能力'
  if (goal.includes('共享目录')) return '甲乙方案 · 共享交付'
  if (goal.includes('甲') && goal.includes('乙')) return '甲乙方案比较'
  return goal
}

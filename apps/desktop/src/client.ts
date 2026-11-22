import { invoke } from '@tauri-apps/api/core'

export type Goal = 'Private' | 'OfflinePrivate' | 'Share' | 'SlowComparison' | 'SlowOffline' | 'VerifyOffline'
export type TaskState = 'accepted' | 'running' | 'waiting' | 'completed' | 'cancelled' | 'failed'
export interface Summary { id: string; goal: string; state: TaskState; version: number }
interface Action { tool: string; resource: string; input: string }
export interface Delivery {
  id: string; task: string; action: Action; purpose: string; required: boolean
  state: 'pending' | 'approved' | 'declined' | 'withdrawn'; executor: string | null; result: string | null
}
export interface Snapshot extends Summary {
  artifact: string | null; problem: string | null; cursor: number; delivery?: Delivery
  observations: { action: Action; output: string }[]
  pending_receipts?: { operation: string; action: Action; evidence?: string }[]
  answers?: { question: string; text: string; version: number }[]
  input_requests?: { id: string; question: string; state: 'pending' | 'answered' | 'withdrawn'; reply: string | null }[]
}
export interface Workspace {
  workspace: string
  templates: { goal: Goal; title: string; prompt: string }[]
}
export interface Refresh { cursor: number; tasks?: Summary[]; selected?: Snapshot | null }
type Target = { task: string; version: number; command_id: string }
export type Command =
  | { Refresh: { after: number | null; task: string | null } }
  | { Show: { task: string } }
  | { Submit: { command_id: string; goal: Goal } }
  | { ReadDraft: { task: string; shared: boolean } }
  | { Reply: { target: Target; request: string; text: string } }
  | { Decide: { target: Target; request: string; choice: 'Approve' | 'Decline' } }
  | { Revise: { target: Target; goal: Goal | 'Full' } } | { Cancel: Target } | { Release: Target }
  | { Recheck: { task: string; operation: string } } | { Explain: Target }

export const connect = () => invoke<Workspace>('connect')
export const request = <T,>(command: Command) => invoke<T>('request', { command })
export const question = '为什么乙的日常离线能力待确认？'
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

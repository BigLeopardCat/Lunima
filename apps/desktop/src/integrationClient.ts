import { invoke } from '@tauri-apps/api/core'

export type Provider = 'qq' | 'gmail'
export type SettingsTab = Provider | 'models' | 'memory' | 'collaboration' | 'browser' | 'diagnostics' | 'about'
export interface ModelProfile { id: string; name: string; base_url: string; models: string[]; has_key: boolean; deepseek_web_available?: boolean; deepseek_web_enabled?: boolean }
export interface ModelChoice { profile: string; model: string }
export type MailAccess = { mailbox: 'none' | 'read' | 'manage'; send: boolean }
export type QqEvent = 'c2c' | 'group' | 'channel' | 'guild_direct'
export type QqEventIntent = 'guilds' | 'guild_members' | 'guild_messages' | 'guild_reactions' | 'message_audit' | 'forums' | 'audio' | 'interaction'
export type QqRecentEvent = { kind: string; event_id: string | null; received_at: number; source?: { kind: string; id: string } | null }
export type QqScope = { kind: QqEvent; id: string }
export type QqUpload = { id: string; name: string; size_bytes: number; expires_at: number }
export type QqConnectionState = 'disabled' | 'starting' | 'connecting' | 'connected' | 'reconnecting' | 'error'
export type QqPrivateReplies = 'all' | 'selected'
export type QqReplyState = 'disabled' | 'model_required' | 'model_unavailable' | 'awaiting_scope' | 'ready'
export type QqOwnerAssessment = { state: 'awaiting' | 'quiet' | 'suppressed' | 'published' | 'failed' | 'unavailable'; at_ms: number | null }
export type QqPrivateEventState = 'queued' | 'duplicate' | 'scope_denied' | 'model_required' | 'model_unavailable' | 'malformed' | 'unsupported_message' | 'queue_full' | 'legacy_ignored'
export interface QqConfiguration {
  app_id: string; verified_at: number | null; enabled: boolean; profile: string | null; model: string | null
  scopes: QqScope[]; subscriptions: QqEvent[]; allow_images: boolean; event_intents: QqEventIntent[]; recent_events: QqRecentEvent[]
  state: QqConnectionState; detail: string | null; updated_at: number | null
  all_group_mentions: boolean; last_group_mention: { state: QqPrivateEventState | 'subscription_disabled' | 'group_departed'; received_at: number } | null
  private_replies: QqPrivateReplies; reply_state: QqReplyState
  last_private_event: { state: QqPrivateEventState; received_at: number } | null
  targets: QqScope[]; uploads: QqUpload[]; upload_revision: string | null
  reply_style?: string | null; default_reply_style?: string; notify_owner?: boolean
  last_owner_assessment?: QqOwnerAssessment | null
}
export type QqCommand =
  | { action: 'install_qq' | 'remove_qq' | 'verify_qq' }
  | { action: 'set_qq_enabled'; enabled: boolean }
  | { action: 'stage_qq_media'; name: string; data: string; revision: string }
  | { action: 'remove_qq_media'; id: string }
  | { action: 'save_qq'; app_id: string; secret: string | null; profile: string | null; model: string | null; private_replies: QqPrivateReplies;
    all_group_mentions?: boolean; scopes?: QqScope[]; subscriptions?: QqEvent[]; allow_images?: boolean; event_intents?: QqEventIntent[];
    reply_style?: string; notify_owner?: boolean }
  | { action: 'disconnect'; provider: 'qq' }
export interface Connections {
  models: ModelProfile[]
  qq_available: boolean
  qq_installed: boolean
  qq: QqConfiguration | null
  qq_defaults?: { reply_style: string; notify_owner: boolean } | null
  gmail: { client_id: string; access: MailAccess; email: string | null; authorized: boolean } | null
  gmail_default_client: boolean
}
export type MailRow = { id: string; from: string; subject: string; unread: boolean }
export type MailDraft = { to: string; subject: string; body: string }
export type MailPreview = MailDraft & { id: string; from: string }

export interface BrowserLocation { endpoint: string; origin: string; allow_forms: boolean }
export interface BrowserAccess extends BrowserLocation { revision: string }
export const getBrowserAccess = (conversation: string) =>
  invoke<BrowserAccess | null>('browser_access', { conversation })
export const setBrowserAccess = (conversation: string, access: BrowserLocation | null, expected: string | null) =>
  invoke<BrowserAccess | null>('set_browser_access', { conversation, access, expected })

export type DiagnosticDomain = 'desktop' | 'executor' | 'task' | 'model' | 'qq' | 'plugin' | 'gmail' | 'files' | 'notifications'
export type DiagnosticLevel = 'debug' | 'info' | 'warn' | 'error'
export interface DiagnosticEntry {
  id: number; timestamp_ms: number; level: DiagnosticLevel; domain: DiagnosticDomain; event: string; process_id: number
  task_id: string | null; operation_id: string | null; correlation_id: string | null; action: string | null
  status: string | null; http_status: number | null; elapsed_ms: number | null; count: number | null
}
export interface DiagnosticPage {
  entries: DiagnosticEntry[]; next_before: number | null; file_path: string; max_entries: number; retention_days: number
}
type DiagnosticQuery = {
  domain: DiagnosticDomain | null; level: DiagnosticLevel | null; status: string | null
  identifier: string | null; before: number | null; limit: number
}
export const readDiagnostics = (query: DiagnosticQuery) => invoke<DiagnosticPage>('diagnostics', { query })

type Command = QqCommand
  | { action: 'save_model'; id: string | null; name: string; base_url: string; api_key: string | null; models: string[] | null }
  | { action: 'remove_model' | 'discover_models'; id: string }
  | { action: 'set_deepseek_web'; id: string; enabled: boolean }
  | { action: 'status' | 'inbox' }
  | { action: 'authorize_gmail'; client_json: string | null; access: MailAccess }
  | { action: 'save_gmail'; client_json: string | null; access: MailAccess }
  | { action: 'modify_message'; id: string; operation: 'archive' | 'read' }
  | ({ action: 'preview_mail' } & MailDraft) | { action: 'send_mail'; preview: string }
  | { action: 'cancel' | 'disconnect'; provider: 'gmail' }

export const integrate = <T,>(command: Command) => invoke<T>('integration', { command })

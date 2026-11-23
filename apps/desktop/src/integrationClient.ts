import { invoke } from '@tauri-apps/api/core'

export type Provider = 'qq' | 'gmail'
export type SettingsTab = Provider | 'models' | 'collaboration' | 'agent'
export interface ModelProfile { id: string; name: string; base_url: string; models: string[]; has_key: boolean }
export interface ModelChoice { profile: string; model: string }
export type MailAccess = { mailbox: 'none' | 'read' | 'manage'; send: boolean }
export interface Connections {
  instructions: { text: string; revision: string | null }
  models: ModelProfile[]
  qq: { app_id: string; verified_at: number | null } | null
  gmail: { client_id: string; access: MailAccess; email: string | null; authorized: boolean } | null
  gmail_default_client: boolean
}
export type MailRow = { id: string; from: string; subject: string; unread: boolean }
export type MailDraft = { to: string; subject: string; body: string }
export type MailPreview = MailDraft & { id: string; from: string }

type Command =
  | { action: 'save_instructions'; text: string; previous: string | null }
  | { action: 'save_model'; id: string | null; name: string; base_url: string; api_key: string | null; models: string[] | null }
  | { action: 'remove_model' | 'discover_models'; id: string }
  | { action: 'status' | 'verify_qq' | 'inbox' }
  | { action: 'authorize_gmail'; client_json: string | null; access: MailAccess }
  | { action: 'save_qq'; app_id: string; secret: string }
  | { action: 'try_qq'; phrase: string }
  | { action: 'save_gmail'; client_json: string | null; access: MailAccess }
  | { action: 'modify_message'; id: string; operation: 'archive' | 'read' }
  | ({ action: 'preview_mail' } & MailDraft) | { action: 'send_mail'; preview: string }
  | { action: 'cancel' | 'disconnect'; provider: Provider }

export const integrate = <T,>(command: Command) => invoke<T>('integration', { command })

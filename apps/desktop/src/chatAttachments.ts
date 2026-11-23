import { invoke } from '@tauri-apps/api/core'

export interface ChatAttachment {
  id: string
  name: string
  media_type: string
  size_bytes: number
  truncated: boolean
}

export interface DraftAttachment {
  id: string
  file: File
}

export interface Draft {
  text: string
  address?: string
  collaboration?: Collaboration
  attachments: DraftAttachment[]
  attachmentProblem: string
  pendingFiles: number
}

export interface Collaboration { peers: string[]; followUp: boolean }

export const emptyDraft: Draft = { text: '', attachments: [], attachmentProblem: '', pendingFiles: 0 }

const mebibyte = 1024 * 1024
const imageExtensions: Record<string, string> = {
  'image/png': 'png', 'image/jpeg': 'jpg',
}

export function imageAttachment(file: File) {
  return Boolean(imageExtensions[file.type]) || /\.(png|jpe?g)$/i.test(file.name)
}

export function clipboardImages(data: DataTransfer) {
  return Array.from(data.files).filter(file => file.type.startsWith('image/')).map(file => {
    if (file.name && file.name !== 'blob') return file
    const extension = imageExtensions[file.type] ?? 'image'
    return new File([file], `剪贴板图片.${extension}`, { type: file.type })
  })
}

export function withAttachments(draft: Draft, additions: DraftAttachment[]): Draft {
  const attachments = [...draft.attachments]
  let total = attachments.reduce((size, item) => size + item.file.size, 0)
  const problems = []
  for (const item of additions) {
    const { name, size } = item.file
    if (!size) problems.push(`${name} 是空文件。`)
    else if (size > 8 * mebibyte) problems.push(`${name} 超过单个附件的 8 MiB 上限。`)
    else if (attachments.length >= 4 || total + size > 16 * mebibyte) {
      problems.push(`${name} 超出每条消息最多 4 个附件、共 16 MiB 的上限。`)
    } else {
      attachments.push(item)
      total += size
    }
  }
  return { ...draft, attachments, attachmentProblem: problems.join(' ') }
}

export function fileBase64(file: File) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = reader.onabort = () => reject(Error(`无法读取 ${file.name}。`))
    reader.onload = () => {
      const result = String(reader.result)
      resolve(result.slice(result.indexOf(',') + 1))
    }
    reader.readAsDataURL(file)
  })
}

export async function stageChatAttachment(conversation: string, file: File) {
  return invoke<ChatAttachment>('stage_chat_attachment', { conversation, name: file.name, data: await fileBase64(file) })
}

import { useEffect, useRef } from 'react'
import { ArrowUp, Paperclip, Square } from 'lucide-react'
import type { ModelProfile } from './integrationClient'
import { DraftAttachments } from './AttachmentList'
import { clipboardImages, type Draft } from './chatAttachments'
import ModelPicker from './ModelPicker'
import ContextMeter from './ContextMeter'

interface Props {
  contextRoom: string | null
  contextRevision: string
  busy: boolean
  loading: boolean
  notice: string
  feedback: string
  awaitingReply: boolean
  reviewingAction: boolean
  controlsTask: boolean
  profiles: ModelProfile[]
  selectedModel: string
  chooseModel: (value: string) => void
  configureModel: () => void
  supportsAttachments: boolean
  draft: Draft
  onText: (text: string) => void
  onAttach: (files: File[]) => void
  onRemove: (id: string) => void
  expired: boolean
  onSend: () => Promise<void>
  stop?: () => void
}

export default function Composer({ contextRoom, contextRevision, busy, loading, notice, feedback, awaitingReply, reviewingAction, controlsTask, profiles, selectedModel,
  chooseModel, configureModel, supportsAttachments, draft, onText, onAttach, onRemove, expired, onSend, stop }: Props) {
  const input = useRef<HTMLTextAreaElement>(null)
  const picker = useRef<HTMLInputElement>(null)
  const composing = useRef(false)
  useEffect(() => { if (!loading) input.current?.focus() }, [loading])
  const { text, attachments, attachmentProblem, pendingFiles } = draft
  const attachmentBlock = !attachments.length || controlsTask ? '' :
    !supportsAttachments ? '当前后台执行器无法接收附件。' :
    draft.collaboration ? '发送附件前，请在设置的「本轮协作」中关闭委派。' : ''
  const ready = !busy && !loading && (controlsTask || Boolean(selectedModel)) && (expired || !attachmentBlock) &&
    (controlsTask ? Boolean(text.trim()) : !pendingFiles && Boolean(text.trim() || attachments.length))
  const showStop = stop && !text.trim()

  return <div className="bottom">
    {notice && <p className="notice" role="alert">{notice}</p>}
    {!notice && feedback && <p className="reply-status" role="status">{feedback}</p>}
    <form className="composer" onSubmit={e => { e.preventDefault(); if (ready) void onSend() }}>
      {attachments.length > 0 && <DraftAttachments items={attachments} remove={onRemove} busy={busy}/>}
      {attachmentProblem && <p className="attachment-notice" role="alert">{attachmentProblem}</p>}
      {attachmentBlock && <p className="attachment-notice" role="status">{attachmentBlock}</p>}
      {controlsTask && (attachments.length > 0 || pendingFiles > 0) &&
        <p className="attachment-notice" role="status">本轮变更只发送文字，附件留在草稿中。</p>}
      {pendingFiles > 0 && <p className="attachment-notice" role="status">正在读取附件…</p>}
      {expired && !loading && <p className="attachment-notice" role="status">原任务状态已变化。发送前将重新确认这段草稿的去向。</p>}
      <textarea ref={input} disabled={loading} aria-label="消息" rows={2}
        placeholder={awaitingReply ? '回复 Lunima 的问题…' : reviewingAction ? '补充或调整本轮要求…' : '给 Lunima 发消息…'}
        value={text} onChange={e => onText(e.target.value)} onCompositionStart={() => { composing.current = true }}
        onPaste={e => {
          const images = clipboardImages(e.clipboardData)
          if (!images.length) return
          if (!e.clipboardData.getData('text/plain')) e.preventDefault()
          onAttach(images)
        }}
        onCompositionEnd={() => { composing.current = false }} onKeyDown={e => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && !composing.current && e.nativeEvent.keyCode !== 229) {
            e.preventDefault(); if (ready && !e.repeat) void onSend()
          }
        }}/>
      <div className="composer-actions">
        <input ref={picker} type="file" multiple hidden onChange={e => {
          onAttach(Array.from(e.currentTarget.files ?? []))
          e.currentTarget.value = ''
          input.current?.focus()
        }}/>
        <button className="attach-control" type="button" aria-label="添加附件" title="添加附件" disabled={loading || busy}
          onClick={() => picker.current?.click()}><Paperclip size={17}/></button>
        <ContextMeter key={contextRoom ?? 'new-conversation'} room={contextRoom} revision={contextRevision} draft={text}/>
        <ModelPicker profiles={profiles} value={selectedModel} disabled={loading || (controlsTask && Boolean(stop || awaitingReply))} choose={chooseModel} configure={configureModel}/>
        {showStop ? <button className="send" type="button" onClick={stop} title="停止回复" aria-label="停止回复"
          disabled={busy}><Square size={13} fill="currentColor"/></button>
          : <button className="send" aria-label="发送消息" disabled={!ready}><ArrowUp size={18}/></button>}
      </div>
    </form>
  </div>
}

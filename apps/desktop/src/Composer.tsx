import { useEffect, useId, useRef, useState } from 'react'
import { ArrowUp, Paperclip, Plus, Square } from 'lucide-react'
import type { Summary, Workspace } from './client'
import type { ModelProfile } from './integrationClient'
import { DraftAttachments } from './AttachmentList'
import { clipboardImages, type Draft } from './chatAttachments'
import ModelPicker from './ModelPicker'

export default function Composer({ templates, busy, loading, notice, problem, awaitingReply, onSend, clearNotice,
  profiles, selectedModel, chooseModel, supportsChat, supportsAttachments, stop, collaboration, rooms, localTeam,
  draft, onText, onAttach, onRemove, appending, expiredInstruction, redirectDraft }: {
  templates: Workspace['templates']; busy: boolean; loading: boolean; notice: string; problem: string; awaitingReply: boolean
  profiles: ModelProfile[]; selectedModel: string; chooseModel: (value: string) => void; supportsChat: boolean
  onSend: (message: string, team:boolean, peers:string[], follow:boolean) => Promise<boolean>; clearNotice: () => void
  collaboration: boolean; rooms: Summary[]; localTeam: () => void; supportsAttachments: boolean
  draft: Draft; onText: (text: string) => void; onAttach: (files: File[]) => void; onRemove: (id: string) => void
  appending: boolean; expiredInstruction: boolean; redirectDraft: () => void
  stop?: () => void
}) {
  const [samples, setSamples] = useState(false)
  const [options, setOptions] = useState(false)
  const [team, setTeam] = useState(false)
  const [peers, setPeers] = useState<string[]>([])
  const [follow, setFollow] = useState(false)
  const sampleId = useId()
  const input = useRef<HTMLTextAreaElement>(null)
  const picker = useRef<HTMLInputElement>(null)
  const composing = useRef(false)
  useEffect(() => {
    if (!loading) input.current?.focus()
  }, [loading])
  const local = selectedModel === 'fixed'
  const { text, attachments, attachmentProblem, pendingFiles } = draft
  const newMessage = !stop && !awaitingReply
  const sendVisible = !stop || appending || awaitingReply
  const attachmentBlock = !attachments.length || appending ? '' : awaitingReply ? '当前问题只接受文字。移除附件后即可回复。' :
    !supportsAttachments ? '当前后台执行器无法接收附件。' : local ? '请从发送按钮旁选择已配置的模型来发送附件。' :
    team ? '发送附件前，请在「协作」中取消允许委派。' : ''
  const ready = sendVisible && !busy && !loading && !expiredInstruction && !attachmentBlock && (appending
    ? Boolean(text.trim()) : !pendingFiles && Boolean(text.trim() || attachments.length) && (awaitingReply || !local || templates.length > 0))

  async function send() {
    if (ready && await onSend(text, !local && team, !local && team ? peers : [], !local && team && follow)) setOptions(false)
  }
  function pick(prompt: string) {
    onText(prompt); setSamples(false); clearNotice(); input.current?.focus()
  }
  return <div className="bottom">
    {(notice || problem) && <p className="notice" role="alert">{notice || problem}</p>}
    <form className="composer" onSubmit={e => { e.preventDefault(); void send() }}>
      {attachments.length > 0 && <DraftAttachments items={attachments} remove={onRemove} busy={busy}/>}
      {attachmentProblem && <p className="attachment-notice" role="alert">{attachmentProblem}</p>}
      {attachmentBlock && <p className="attachment-notice" role="status">{attachmentBlock}</p>}
      {appending && (attachments.length > 0 || pendingFiles > 0) && <p className="attachment-notice" role="status">
        追加指令只发送文字，附件会保留在草稿中。</p>}
      {pendingFiles > 0 && <p className="attachment-notice" role="status">正在读取附件…</p>}
      {expiredInstruction && !loading && <p className="attachment-notice" role="status">原追加目标已变更。<button type="button" className="link redirect-draft" disabled={!sendVisible || busy}
        onClick={() => { redirectDraft(); input.current?.focus() }}>{appending ? '追加到当前任务' : awaitingReply ? '改作问题回复' : '改作新消息'}</button></p>}
      <textarea ref={input} disabled={loading} aria-label="消息" rows={2}
        placeholder={awaitingReply ? '回复 Lunima 的问题…' : appending ? '给当前任务追加指令…' : '给 Lunima 发消息…'}
        value={text} onChange={e => onText(e.target.value)} onCompositionStart={() => { composing.current = true }}
        onPaste={e => {
          const images = clipboardImages(e.clipboardData)
          if (!images.length) return
          if (!e.clipboardData.getData('text/plain')) e.preventDefault()
          onAttach(images)
        }}
        onCompositionEnd={() => { composing.current = false }} onKeyDown={e => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && !composing.current && e.nativeEvent.keyCode !== 229) {
            e.preventDefault(); void send()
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
        {!local && collaboration && newMessage && <button className="sample-toggle" type="button" aria-expanded={options}
          onClick={() => setOptions(!options)}>{team ? '协作模式' : '协作'}</button>}
        {local && newMessage && templates.length > 0 && <button className="sample-toggle" type="button" aria-expanded={samples} aria-controls={sampleId}
          onClick={() => setSamples(!samples)}><Plus size={17}/>示例任务</button>}
        <ModelPicker profiles={supportsChat ? profiles : []} value={selectedModel} disabled={!newMessage}
          choose={value => { setSamples(false); chooseModel(value) }}/>
        {stop && <button className={sendVisible ? 'stop-reply' : 'send'} type="button" onClick={stop} title="停止回复" aria-label="停止回复"
          disabled={busy}><Square size={13} fill="currentColor"/></button>}
        {sendVisible && <button className="send" aria-label={appending ? '追加指令' : '发送消息'} disabled={!ready}><ArrowUp size={18}/></button>}
      </div>
      {local && newMessage && samples && <div className="presets" id={sampleId} aria-label="示例任务">{templates.map(t =>
        <button type="button" key={t.goal} disabled={busy} onClick={() => pick(t.prompt)}>{t.title}</button>)}
        {collaboration && <button type="button" disabled={busy || attachments.length > 0 || pendingFiles > 0}
          onClick={() => {setSamples(false);localTeam()}}>多智能体协作复核</button>}</div>}
      {options && !local && newMessage && <fieldset className="team-options"><legend>协作范围</legend>
        <label><input type="checkbox" checked={team} onChange={e=>setTeam(e.target.checked)}/>允许委派给协作者</label>
        {team && <><p>默认由资料研究和独立复核分别处理，也可以指定已有对话。</p>
          {rooms.map(r=><label key={r.id}><input type="checkbox" checked={peers.includes(r.id)}
            onChange={e=>setPeers(e.target.checked?[...peers,r.id]:peers.filter(id=>id!==r.id))}/>{r.goal}</label>)}
          <label><input type="checkbox" checked={follow} onChange={e=>setFollow(e.target.checked)}/>允许本轮主动安排一次后续对话</label></>}
        <button type="button" onClick={()=>{setOptions(false);input.current?.focus()}}>完成</button></fieldset>}
    </form>
  </div>
}

import { useEffect, useRef } from 'react'
import Markdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

export interface DocumentData { title: string; path: string; body: string; approval?: { task: string; version: number; id: string } }

export default function DocumentView({ doc, close, openSource, confirm, busy }: {
  doc: DocumentData; close: () => void; openSource: (name: string) => void; confirm: () => void; busy: boolean
}) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => { const dialog = ref.current; dialog?.showModal(); return () => dialog?.close() }, [])
  return <dialog ref={ref} aria-labelledby="document-title" onCancel={close} className="document">
    <header><div><h2 id="document-title">{doc.title}</h2><small>{doc.path}</small></div>
      <button aria-label="关闭文档" onClick={close} className="quiet">关闭</button></header>
    {doc.approval ? <><article><p>将以下完整内容写入上方位置。</p><pre>{doc.body}</pre></article>
      <footer><button className="quiet" onClick={close}>返回对话</button>
        <button className="primary" disabled={busy} onClick={confirm}>确认写入</button></footer></> :
    <article><Markdown remarkPlugins={[remarkGfm]} components={{
      a({ href, children }) {
        const match = /^\.\.\/materials\/([AB])\.md(?:#.*)?$/.exec(href ?? '')
        return match ? <button className="link" onClick={() => openSource(match[1])}>{children}</button> : <span>{children}</span>
      },
    }}>{doc.body}</Markdown></article>}
  </dialog>
}

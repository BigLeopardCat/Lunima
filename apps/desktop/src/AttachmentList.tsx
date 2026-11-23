import { useEffect, useState } from 'react'
import { FileText, Image, X } from 'lucide-react'
import { imageAttachment, type ChatAttachment, type DraftAttachment } from './chatAttachments'
import Modal from './Modal'

function ImagePreview({ file }: { file: File }) {
  const [url, setUrl] = useState('')
  const [open, setOpen] = useState(false)

  useEffect(() => {
    const preview = URL.createObjectURL(file)
    setUrl(preview)
    return () => URL.revokeObjectURL(preview)
  }, [file])

  return <>
    <button className="attachment-thumbnail" type="button" aria-label={`预览 ${file.name}`} onClick={() => setOpen(true)}>
      {url ? <img src={url} alt=""/> : <Image size={15}/>}
    </button>
    {open && <Modal label={`预览 ${file.name}`} className="document attachment-preview" close={() => setOpen(false)}>
      <header><h2>{file.name}</h2><button type="button" onClick={() => setOpen(false)}>关闭预览</button></header>
      <img src={url} alt={file.name}/>
    </Modal>}
  </>
}

export function DraftAttachments({ items, remove, busy }: {
  items: DraftAttachment[]; remove: (id: string) => void; busy: boolean
}) {
  return <ul className="attachment-list draft-attachments" aria-label="待发送附件">{items.map(({ id, file }) =>
    <li key={id} className="attachment-item">
      {imageAttachment(file) ? <ImagePreview file={file}/> : <FileText size={16} aria-hidden="true"/>}
      <span className="attachment-name" title={file.name}>{file.name}</span>
      <button className="remove-attachment" type="button" aria-label={`移除 ${file.name}`} disabled={busy}
        onClick={() => remove(id)}><X size={14}/></button>
    </li>)}</ul>
}

export function SentAttachments({ items }: { items: ChatAttachment[] }) {
  return <ul className="attachment-list sent-attachments" aria-label="已发送附件">{items.map((item, index) =>
    <li key={`${item.id}:${index}`} className="attachment-item" title={item.name}>
      {item.media_type.startsWith('image/') ? <Image size={15} aria-hidden="true"/> : <FileText size={15} aria-hidden="true"/>}
      <span className="attachment-name">{item.name}</span>{item.truncated && <small>内容已截断</small>}
    </li>)}</ul>
}

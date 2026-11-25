import { useEffect, useRef, useState } from 'react'
import { ChevronDown, ChevronRight, File, Folder, FolderOpen, X } from 'lucide-react'
import { closeSourceFolder, getFolderAccess, listSourceFolder, openSourceFolder, readSourceFile, setFolderAccess, type FolderAccess, type SourceEntry, type SourceFolder } from './workspaceFiles'

interface EntryActions {
  disabled: boolean
  openFile: (path: string) => Promise<void>
}

function Entry({ entry, folderId, disabled, openFile }: EntryActions & { entry: SourceEntry; folderId: string }) {
  const [expanded, setExpanded] = useState(false)
  const [reading, setReading] = useState(false)
  if (entry.directory) {
    const Chevron = expanded ? ChevronDown : ChevronRight
    return <li>
      <button type="button" className="folder-row" title={entry.name} aria-expanded={expanded} onClick={() => setExpanded(value => !value)}>
        <Chevron size={13}/><Folder size={15}/><span>{entry.name}</span>
      </button>
      {expanded && <Entries folderId={folderId} path={entry.path} disabled={disabled} openFile={openFile}/>}
    </li>
  }
  return <li><button type="button" className="folder-row folder-file" aria-label={`添加 ${entry.name} 到消息`} title={entry.name}
    disabled={disabled || reading} onClick={async () => {
      setReading(true)
      try { await openFile(entry.path) } finally { setReading(false) }
    }}><File size={15}/><span>{entry.name}</span></button></li>
}

function Entries({ folderId, path, disabled, openFile }: EntryActions & { folderId: string; path: string }) {
  const [entries, setEntries] = useState<SourceEntry[]>()
  const [error, setError] = useState('')
  const [attempt, setAttempt] = useState(0)

  useEffect(() => {
    let active = true
    listSourceFolder(folderId, path).then(next => { if (active) setEntries(next) })
      .catch(problem => { if (active) setError(String(problem)) })
    return () => { active = false }
  }, [folderId, path, attempt])

  if (error) return <div className="folder-status"><small role="alert">{error}</small>
    <button type="button" onClick={() => { setError(''); setAttempt(value => value + 1) }}>重试</button></div>
  if (!entries) return <small className="folder-status" role="status">正在读取文件夹…</small>
  if (!entries.length) return <small className="folder-status">空文件夹</small>
  return <ul>{entries.map(entry => <Entry key={entry.path} entry={entry} folderId={folderId} disabled={disabled} openFile={openFile}/>)}</ul>
}

function ConversationFolder({ conversation, folder, disabled }: { conversation: string; folder: SourceFolder | null; disabled: boolean }) {
  const [access, setAccess] = useState<FolderAccess | null>()
  const [pending, setPending] = useState(false)
  const [error, setError] = useState('')
  useEffect(() => {
    let active = true
    getFolderAccess(conversation).then(value => { if (active) setAccess(value) })
      .catch(e => { if (active) setError(String(e)) })
    return () => { active = false }
  }, [conversation])
  async function change(id: string | null) {
    setPending(true)
    setError('')
    try { setAccess(await setFolderAccess(conversation, id, access?.revision ?? null)) }
    catch (e) {
      setError(String(e))
      try { setAccess(await getFolderAccess(conversation)) } catch { /* Keep the original error visible. */ }
    } finally { setPending(false) }
  }
  return <>
    {access && <div className="folder-heading"><span className="folder-row" title={access.name}>工作目录 · {access.name}</span>
      <button type="button" className="close-folder" aria-label="撤销此对话的目录授权" title="撤销此对话的目录授权" disabled={pending} onClick={() => void change(null)}><X size={14}/></button></div>}
    {folder && <button type="button" className="folder-row" disabled={disabled || pending || access === undefined}
      title="允许此对话读取目录内容；新建文档时确认" onClick={() => void change(folder.id)}>
      {access ? '将所选文件夹设为工作目录' : '设为此对话的工作目录'}
    </button>}
    {error && <small className="folder-status" role="alert">{error}</small>}
  </>
}

export default function WorkspaceFilesPanel({ attach, disabled, conversation }: { attach: (read: () => Promise<File | null>) => Promise<void>; disabled: boolean; conversation?: string }) {
  const [folder, setFolder] = useState<SourceFolder | null>(null)
  const [expanded, setExpanded] = useState(true)
  const [selecting, setSelecting] = useState(false)
  const [error, setError] = useState('')
  const picking = useRef(false)
  const currentFolder = useRef<SourceFolder | null>(null)

  async function open() {
    if (picking.current) return
    picking.current = true
    setSelecting(true)
    try {
      const next = await openSourceFolder()
      if (next) {
        currentFolder.current = next
        setFolder(next)
        setExpanded(true)
        setError('')
      }
    } catch (problem) { setError(String(problem)) }
    finally { picking.current = false; setSelecting(false) }
  }

  async function openFile(path: string) {
    if (!folder) return
    setError('')
    await attach(async () => {
      try {
        const file = await readSourceFile(folder.id, path)
        return currentFolder.current === folder ? file : null
      } catch (problem) {
        if (currentFolder.current === folder) setError(String(problem))
        return null
      }
    })
  }

  async function close() {
    if (!folder || picking.current) return
    picking.current = true
    setSelecting(true)
    currentFolder.current = null
    try {
      await closeSourceFolder(folder.id)
      setFolder(null)
      setError('')
    } catch (problem) {
      currentFolder.current = folder
      setError(String(problem))
    } finally { picking.current = false; setSelecting(false) }
  }

  return <section className="workspace-folders" aria-label="文件夹">
    <button type="button" className="history open-folder" disabled={selecting} onClick={() => void open()}><FolderOpen size={16}/>打开文件夹</button>
    {error && <small className="folder-status" role="alert">{error}</small>}
    {conversation && <ConversationFolder key={conversation} conversation={conversation} folder={folder} disabled={disabled || selecting}/>}
    {folder && <>
      <div className="folder-heading">
        <button type="button" className="folder-row" title={folder.name} aria-expanded={expanded} onClick={() => setExpanded(value => !value)}>
          {expanded ? <ChevronDown size={13}/> : <ChevronRight size={13}/>}<FolderOpen size={15}/><span>{folder.name}</span>
        </button>
        <button type="button" className="close-folder" aria-label="关闭文件夹" title="关闭文件夹" disabled={selecting}
          onClick={() => void close()}><X size={14}/></button>
      </div>
      {expanded && <div className="folder-entries" role="group" aria-label={`${folder.name} 的文件`}>
        <Entries key={folder.id} folderId={folder.id} path="" disabled={disabled || selecting} openFile={openFile}/>
      </div>}
    </>}
  </section>
}

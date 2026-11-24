import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { Archive, ArchiveRestore, ArrowLeft, Ellipsis, Link, MessageSquare, Pin, PinOff, Trash2 } from 'lucide-react'
import { chatRoom, conversationKey, title, type ConversationAction, type ConversationIndex, type Summary } from './client'
import Modal from './Modal'

interface Props {
  rooms: Summary[]
  index?: ConversationIndex
  selected?: string
  disabled: boolean
  choose: (id: string) => void
  manage: (row: Summary, action: ConversationAction) => Promise<void>
}

type Menu = { row: Summary; trigger: HTMLButtonElement; x: number; y: number }
const label = (row: Summary) => chatRoom(row) ? row.goal : title(row.goal)

export default function ConversationHistory({ rooms, index, selected, disabled, choose, manage }: Props) {
  const [archive, setArchive] = useState(false)
  const [menu, setMenu] = useState<Menu | null>(null)
  const [deleting, setDeleting] = useState<Summary | null>(null)
  const [error, setError] = useState('')
  const [copied, setCopied] = useState(false)
  const [saving, setSaving] = useState(false)
  const pending = useRef(false)
  const popup = useRef<HTMLDivElement>(null)
  const list = useRef<HTMLElement>(null)
  const active = rooms.filter(row => !index?.[conversationKey(row)]?.archived)
  const saved = rooms.filter(row => index?.[conversationKey(row)]?.archived)
  const pinned = active.filter(row => index?.[conversationKey(row)]?.pinned)
  const recent = active.filter(row => !index?.[conversationKey(row)]?.pinned)

  useEffect(() => {
    if (!copied) return
    const timer = window.setTimeout(() => setCopied(false), 2500)
    return () => window.clearTimeout(timer)
  }, [copied])

  useLayoutEffect(() => {
    if (!menu || !popup.current) return
    const panel = popup.current
    panel.style.left = Math.max(4, Math.min(menu.x, innerWidth - panel.offsetWidth - 4)) + 'px'
    panel.style.top = Math.max(4, Math.min(menu.y, innerHeight - panel.offsetHeight - 4)) + 'px'
    panel.querySelector('button')?.focus({ preventScroll: true })
  }, [menu])
  useEffect(() => {
    if (!menu) return
    const trigger = menu.trigger
    function outside(e: PointerEvent) {
      if (e.target instanceof Node && !popup.current?.contains(e.target) && !trigger.contains(e.target)) setMenu(null)
    }
    const dismiss = () => setMenu(null)
    const scroll = list.current
    document.addEventListener('pointerdown', outside)
    scroll?.addEventListener('scroll', dismiss)
    window.addEventListener('resize', dismiss)
    return () => {
      document.removeEventListener('pointerdown', outside)
      scroll?.removeEventListener('scroll', dismiss)
      window.removeEventListener('resize', dismiss)
    }
  }, [menu])

  function showMenu(row: Summary, trigger: HTMLButtonElement, x?: number, y?: number) {
    if (disabled || pending.current || !index) return
    const bounds = trigger.getBoundingClientRect()
    setCopied(false)
    setError('')
    setMenu({ row, trigger, x: x ?? bounds.left, y: y ?? bounds.bottom + 3 })
  }
  function closeMenu() {
    menu?.trigger.focus({ preventScroll: true })
    setMenu(null)
  }
  async function apply(row: Summary, action: ConversationAction) {
    if (pending.current) return
    pending.current = true
    setError('')
    setSaving(true)
    try {
      await manage(row, action)
      if (action === 'delete') setDeleting(null)
    } catch (e) { setError(String(e)) }
    finally { pending.current = false; setSaving(false) }
  }
  function act(action: ConversationAction) {
    if (!menu) return
    const row = menu.row
    closeMenu()
    if (action === 'delete') setDeleting(row)
    else void apply(row, action)
  }
  async function copyLink() {
    if (!menu) return
    const room = chatRoom(menu.row)
    if (!room) return
    closeMenu()
    try {
      await navigator.clipboard.writeText('lunima://conversation/' + encodeURIComponent(room))
      setCopied(true)
    } catch { setError('无法写入剪贴板，请重新复制。') }
  }
  function renderRow(row: Summary) {
    const key = conversationKey(row)
    const isSelected = key === selected
    return <div key={key} className={'history-row' + (isSelected ? ' selected' : '')} onContextMenu={e => {
      const trigger = e.currentTarget.querySelector<HTMLButtonElement>('.history-more')
      if (trigger) { e.preventDefault(); showMenu(row, trigger, e.clientX, e.clientY) }
    }} onKeyDown={e => {
      if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
        const trigger = e.currentTarget.querySelector<HTMLButtonElement>('.history-more')
        if (trigger) { e.preventDefault(); showMenu(row, trigger) }
      }
    }}>
      <button type="button" className="history" aria-current={isSelected ? 'page' : undefined}
        disabled={disabled} title={label(row)} onClick={() => choose(row.id)}>
        <MessageSquare size={14} aria-hidden="true"/><span>{label(row)}</span>
        {row.state === 'waiting' && <i className="waiting-dot" title="等待回应"/>}
      </button>
      {index && <button type="button" className="history-more" aria-label="更多操作" title="更多操作"
        aria-haspopup="menu" aria-expanded={menu?.row.id === row.id} disabled={disabled || saving}
        onClick={e => { if (menu?.row.id === row.id) closeMenu(); else showMenu(row, e.currentTarget) }}>
        <Ellipsis size={16}/></button>}
    </div>
  }
  const flags = menu && index?.[conversationKey(menu.row)]
  return <>
    <nav className="conversation-history" ref={list} aria-label={archive ? '已归档对话' : '最近对话'}>
      {archive ? <>
        <h2 className="rail-label">已归档</h2>
        {saved.length ? saved.map(renderRow) : <small className="no-history">没有已归档的对话</small>}
      </> : <>
        {pinned.length > 0 && <section aria-label="置顶对话"><h2 className="rail-label">置顶</h2>{pinned.map(renderRow)}</section>}
        <h2 className="rail-label">最近对话</h2>
        {recent.map(renderRow)}
        {!active.length && <small className="no-history">还没有对话</small>}
      </>}
    </nav>
    {index && <button type="button" className="archive-toggle" aria-label={archive ? '返回最近对话' : '已归档对话'}
      onClick={() => { setArchive(!archive); setMenu(null); setError('') }}>
      {archive ? <ArrowLeft size={15}/> : <Archive size={15}/>}<span>{archive ? '返回最近对话' : '已归档'}</span>
      {!archive && saved.length > 0 && <small>{saved.length}</small>}
    </button>}
    {error && !deleting && <p className="history-error" role="alert">{error}</p>}
    {copied && <p className="history-copy-notice" role="status">已复制会话链接</p>}
    {menu && createPortal(<div ref={popup} className="history-menu" role="menu" aria-label="会话操作"
      onBlur={e => { if (e.relatedTarget && e.relatedTarget !== menu.trigger && !e.currentTarget.contains(e.relatedTarget)) setMenu(null) }}
      onKeyDown={e => {
        if (e.key === 'Escape' || e.key === 'Tab') {
          if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation() }
          closeMenu(); return
        }
        const items = [...e.currentTarget.querySelectorAll('button')]
        const current = items.indexOf(document.activeElement as HTMLButtonElement)
        const next = { ArrowDown: (current + 1) % items.length, ArrowUp: (current - 1 + items.length) % items.length,
          Home: 0, End: items.length - 1 }[e.key]
        if (next !== undefined) { e.preventDefault(); items[next].focus() }
      }}>
      {!flags?.archived && <button type="button" role="menuitem" onClick={() => act(flags?.pinned ? 'unpin' : 'pin')}>
        {flags?.pinned ? <PinOff size={15}/> : <Pin size={15}/>} {flags?.pinned ? '取消置顶' : '置顶'}</button>}
      {!flags?.archived && chatRoom(menu.row) && menu.row.context?.agent === 'Lunima' && <button type="button" role="menuitem" onClick={() => void copyLink()}><Link size={15}/> 复制会话链接</button>}
      <button type="button" role="menuitem" onClick={() => act(flags?.archived ? 'restore' : 'archive')}>
        {flags?.archived ? <ArchiveRestore size={15}/> : <Archive size={15}/>} {flags?.archived ? '取消归档' : '归档'}</button>
      <button type="button" role="menuitem" className="delete-action" onClick={() => act('delete')}><Trash2 size={15}/> 删除</button>
    </div>, document.body)}
    {deleting && <Modal label="删除对话" className="delete-conversation" close={() => { if (!pending.current) { setDeleting(null); setError('') } }}>
      <h2>删除这段对话？</h2>
      <p>「{label(deleting)}」中的所有消息和聊天附件将永久删除。</p>
      {error && <p role="alert" className="history-error">{error}</p>}
      <div><button type="button" autoFocus disabled={saving} onClick={() => { setDeleting(null); setError('') }}>取消</button>
        <button type="button" className="confirm-delete" disabled={saving} onClick={() => void apply(deleting, 'delete')}>删除对话</button></div>
    </Modal>}
  </>
}

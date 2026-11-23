import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react'
import { Check, Search } from 'lucide-react'
import type { ModelProfile } from './integrationClient'

export default function ModelPicker({ profiles, value, choose, configure, disabled }: {
  profiles: ModelProfile[]; value: string; choose: (value: string) => void; disabled: boolean
  configure: () => void
}) {
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState('')
  const [cursor, setCursor] = useState(value)
  const root = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const filter = useRef<HTMLInputElement>(null)
  const list = useRef<HTMLDivElement>(null)
  const listId = useId()
  const groups = profiles.map(p => ({ name: p.name, id: p.id, options: p.models.map(name => ({ value: JSON.stringify([p.id, name]), name })) }))
  const all = groups.flatMap(group => group.options)
  const current = all.find(option => option.value === value)
  const searchable = all.length > 8
  const term = query.trim().toLowerCase()
  const visibleGroups = groups.map(group => ({ ...group, options: group.options.filter(option =>
    !term || (group.name + ' ' + option.name).toLowerCase().includes(term)) })).filter(group => group.options.length)
  const options = visibleGroups.flatMap(group => group.options)
  const activeIndex = Math.max(0, options.findIndex(option => option.value === cursor))
  const active = options[activeIndex]
  const optionId = (key: string) => listId + '-' + encodeURIComponent(key)

  useLayoutEffect(() => {
    if (open) (filter.current ?? list.current)?.focus({ preventScroll: true })
  }, [open])
  useEffect(() => {
    if (open && active) document.getElementById(optionId(active.value))?.scrollIntoView({ block: 'nearest' })
  }, [open, active?.value])
  useEffect(() => {
    if (!open) return
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false)
    }
    document.addEventListener('pointerdown', dismiss)
    return () => document.removeEventListener('pointerdown', dismiss)
  }, [open])
  function toggle() { setQuery(''); setCursor(value); setOpen(!open) }
  function finish(next?: string) {
    if (next) choose(next)
    setOpen(false)
    trigger.current?.focus({ preventScroll: true })
  }

  if (!all.length) return <button type="button" className="model-trigger" aria-label="配置模型服务" disabled={disabled} onClick={configure}>配置模型</button>
  return <div className="model-picker" ref={root} onBlur={e => {
    if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false)
  }}>
    <button ref={trigger} type="button" className="model-trigger" aria-label={current ? '切换模型，当前为' + current.name : '选择模型'}
      title={current?.name ?? '选择模型'} aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? listId : undefined}
      disabled={disabled} onClick={toggle} onKeyDown={e => {
        if (!open && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) { e.preventDefault(); toggle() }
      }}><span>{current?.name ?? '选择模型'}</span></button>
    {open && <div className="model-menu" onKeyDown={e => {
      if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); finish(); return }
      if (!active) return
      if (e.key === 'Enter' || (e.key === ' ' && !searchable)) { e.preventDefault(); finish(active.value); return }
      let index = activeIndex
      if (e.key === 'ArrowDown') index = (index + 1) % options.length
      else if (e.key === 'ArrowUp') index = (index - 1 + options.length) % options.length
      else if (e.key === 'Home' && !searchable) index = 0
      else if (e.key === 'End' && !searchable) index = options.length - 1
      else return
      e.preventDefault(); setCursor(options[index].value)
    }}>
      {searchable && <label className="model-filter"><Search size={15}/><input ref={filter} role="combobox" aria-label="搜索模型"
        aria-controls={listId} aria-expanded="true" aria-activedescendant={active && optionId(active.value)}
        placeholder="搜索模型…" value={query} onChange={e => setQuery(e.target.value)}/></label>}
      <div className="model-options" role="listbox" aria-label="对话模型" id={listId} ref={list}
        tabIndex={searchable ? undefined : -1} aria-activedescendant={active && optionId(active.value)}>
        {visibleGroups.map(group => <div role="group" aria-label={group.name} key={group.id}><div className="model-group" aria-hidden="true">{group.name}</div>
          {group.options.map(option => <div key={option.value} id={optionId(option.value)} role="option"
            aria-selected={value === option.value} data-active={active?.value === option.value} title={option.name}
            onMouseDown={e => e.preventDefault()} onClick={() => finish(option.value)}>
            <span>{option.name}</span>{value === option.value && <Check size={15}/>}</div>)}</div>)}
      </div>
      {!options.length && <p className="no-models" role="status">没有匹配的模型</p>}
    </div>}
  </div>
}

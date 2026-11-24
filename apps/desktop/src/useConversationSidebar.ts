import { useEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent } from 'react'

const defaultWidth = 218
const minimumWidth = 176
const maximumWidth = 432
const clamp = (width: number, maximum = maximumWidth) => Math.min(maximum, Math.max(minimumWidth, Math.round(width)))

export function useConversationSidebar(workspace?: string) {
  const [preferred, setPreferred] = useState(defaultWidth)
  const [viewport, setViewport] = useState(() => window.innerWidth)
  const [preview, setPreview] = useState<number | null>(null)
  const drag = useRef<{ pointer: number; x: number; width: number } | null>(null)
  const storageKey = workspace ? `sidebar-width:${workspace}` : undefined
  const maximum = clamp(viewport - 380)
  const width = viewport >= 720 ? clamp(preview ?? preferred, maximum) : preferred

  useEffect(() => {
    function measure() { setViewport(window.innerWidth) }
    window.addEventListener('resize', measure)
    return () => window.removeEventListener('resize', measure)
  }, [])

  useEffect(() => {
    let saved: string | null = null
    if (storageKey) {
      try { saved = localStorage.getItem(storageKey) } catch { /* Width still works for this window. */ }
    }
    const value = Number(saved)
    setPreferred(saved && Number.isFinite(value) ? clamp(value) : defaultWidth)
  }, [storageKey])

  function remember(next: number) {
    setPreferred(next)
    if (storageKey) {
      try { localStorage.setItem(storageKey, String(next)) } catch { /* Width still works for this window. */ }
    }
  }

  function handleKey(event: KeyboardEvent<HTMLDivElement>) {
    const values: Record<string, number> = { ArrowLeft: width - 16, ArrowRight: width + 16, Home: minimumWidth, End: maximum }
    if (!Object.hasOwn(values, event.key)) return
    event.preventDefault()
    const next = clamp(values[event.key], maximum)
    if (next !== width) remember(next)
  }

  function pointerWidth(event: PointerEvent<HTMLDivElement>) {
    const start = drag.current
    return start?.pointer === event.pointerId ? clamp(start.width + event.clientX - start.x, maximum) : undefined
  }

  function finishPointer(event: PointerEvent<HTMLDivElement>, commit: boolean) {
    if (drag.current?.pointer !== event.pointerId) return
    const next = pointerWidth(event)
    if (commit && next !== undefined && next !== drag.current.width) remember(next)
    drag.current = null
    setPreview(null)
  }

  return {
    style: { '--sidebar-width': `${width}px` } as CSSProperties,
    resizing: preview !== null,
    separator: {
      role: 'separator',
      tabIndex: 0,
      'aria-label': '调整会话侧栏宽度',
      'aria-controls': 'conversation-list',
      'aria-orientation': 'vertical' as const,
      'aria-valuemin': minimumWidth,
      'aria-valuemax': maximum,
      'aria-valuenow': width,
      'aria-valuetext': `${width} 像素`,
      title: '拖动或使用方向键调整宽度',
      onKeyDown: handleKey,
      onPointerDown(event: PointerEvent<HTMLDivElement>) {
        if (event.button !== 0 || !event.isPrimary) return
        event.preventDefault()
        event.currentTarget.focus({ preventScroll: true })
        event.currentTarget.setPointerCapture(event.pointerId)
        drag.current = { pointer: event.pointerId, x: event.clientX, width }
        setPreview(width)
      },
      onPointerMove(event: PointerEvent<HTMLDivElement>) {
        const next = pointerWidth(event)
        if (next !== undefined) setPreview(next)
      },
      onPointerUp: (event: PointerEvent<HTMLDivElement>) => finishPointer(event, true),
      onPointerCancel: (event: PointerEvent<HTMLDivElement>) => finishPointer(event, false),
      onLostPointerCapture: (event: PointerEvent<HTMLDivElement>) => finishPointer(event, false),
    },
  }
}

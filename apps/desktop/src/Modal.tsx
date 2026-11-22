import { useLayoutEffect, useRef, type ReactNode } from 'react'

export default function Modal({ label, className, close, children }: {
  label: string; className: string; close: () => void; children: ReactNode
}) {
  const ref = useRef<HTMLDialogElement>(null)
  const startedOutside = useRef(false)

  useLayoutEffect(() => {
    const dialog = ref.current!
    const opener = document.activeElement
    dialog.showModal()
    return () => {
      dialog.close()
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true })
    }
  }, [])

  function outside(x: number, y: number) {
    const rect = ref.current!.getBoundingClientRect()
    return x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom
  }

  return <dialog ref={ref} className={className} aria-label={label}
    onCancel={e => {
      if (e.target !== e.currentTarget) return
      e.preventDefault(); close()
    }}
    onPointerDown={e => { startedOutside.current = e.button === 0 && outside(e.clientX, e.clientY) }}
    onPointerCancel={() => { startedOutside.current = false }}
    onClick={e => {
      if (startedOutside.current && e.target === e.currentTarget && outside(e.clientX, e.clientY)) close()
      startedOutside.current = false
    }}>{children}</dialog>
}

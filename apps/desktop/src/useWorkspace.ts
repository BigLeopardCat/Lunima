import { useCallback, useEffect, useRef, useState } from 'react'
import { listen } from '@tauri-apps/api/event'
import { chatRoom, connect, request, type ConversationIndex, type InboxEvent, type Refresh, type Snapshot, type Summary, type Turn, type Workspace } from './client'

export function useWorkspace() {
  const [info, setInfo] = useState<Workspace>()
  const [id, setId] = useState<string | null>(null)
  const [tasks, setTasks] = useState<Summary[]>([])
  const [conversations, setConversations] = useState<ConversationIndex>()
  const [selected, setSelected] = useState<Snapshot | null>(null)
  const [turns, setTurns] = useState<Turn[]>([])
  const [inbox, setInbox] = useState<InboxEvent[]>([])
  const [connection, setConnection] = useState('连接中')
  const [problem, setProblem] = useState('')
  const reloadView = useRef<(full?: boolean) => void>(() => {})
  const selection = useRef<(id: string) => void>(() => {})

  useEffect(() => {
    let active = true
    let retry: ReturnType<typeof setTimeout>
    async function start() {
      try {
        const workspace = await connect()
        if (!active) return
        setId(localStorage.getItem('selected:' + workspace.workspace))
        setInfo(workspace)
        setProblem('')
      } catch (error) {
        if (!active) return
        setConnection('重连中')
        setProblem(String(error))
        retry = setTimeout(start, 2400)
      }
    }
    void start()
    return () => { active = false; clearTimeout(retry) }
  }, [])

  const select = useCallback((next: string | null) => {
    if (next !== id) { setSelected(null); setTurns([]) }
    setId(next)
    if (!info) return
    const key = 'selected:' + info.workspace
    if (next) localStorage.setItem(key, next)
    else localStorage.removeItem(key)
  }, [id, info])
  selection.current = select

  useEffect(() => {
    if (!info?.supports_collaboration) return
    let active = true
    const unsubscribe = listen<{ task: string; sequence: number }>('lunima-open-task', ({payload}) => {
      if (!active) return
      void request({ MarkRead: payload }).then(() => {
        if (active) { selection.current(payload.task); reloadView.current() }
      }).catch(e => { if (active) setProblem(String(e)) })
    })
    let retry: ReturnType<typeof setTimeout>
    async function watch() {
      let cursor: number | null = null
      while (active) {
        try {
          const next: number = await request({ Watch: { after: cursor } })
          if (!active) return
          if (next !== cursor) reloadView.current()
          cursor = next
        } catch {
          if (!active) return
          setConnection('重连中')
          try { await connect() } catch { /* The executor may still be restarting. */ }
          if (active) retry = setTimeout(watch, 1000)
          return
        }
      }
    }
    void unsubscribe.then(() => { if (active) void watch() }).catch(e => { if (active) setProblem(String(e)) })
    return () => {
      active = false
      clearTimeout(retry)
      void unsubscribe.then(remove => remove()).catch(() => {})
    }
  }, [info])

  useEffect(() => {
    if (!info) return
    const workspace = info
    let active = true
    let inFlight = false
    let queued = false
    let fullRefresh = false
    let running = false
    let cursor: number | null = null
    let followsRoom: boolean | undefined
    let timer: ReturnType<typeof setTimeout>

    async function poll() {
      if (!active) return
      if (inFlight) { queued = true; return }
      clearTimeout(timer)
      inFlight = true
      try {
        const after = fullRefresh ? null : cursor
        fullRefresh = false
        const view: Refresh = await request({ Refresh: { after, task: id } })
        if (!active) return
        cursor = view.cursor
        if (view.tasks) {
          setTasks(view.tasks)
          setConversations(view.conversations)
          setSelected(view.selected ?? null)
          setTurns(view.turns ?? [])
          if (view.inbox) setInbox(view.inbox)
          const room = chatRoom(view.selected)
          const newest = room && view.tasks.find(t => chatRoom(t) === room)?.id
          if (followsRoom === undefined) followsRoom = Boolean(id && newest === id)
          if (id && !view.selected) select(null)
          else if (followsRoom && newest && newest !== id && view.selected && ['completed', 'failed', 'cancelled'].includes(view.selected.state)) {
            select(newest)
          }
          running = view.tasks.some(t => t.state === 'running' || t.state === 'accepted')
        }
        setConnection('已连接')
        setProblem('')
      } catch (error) {
        if (!active) return
        setConnection('重连中')
        setProblem(String(error))
        try { await connect() } catch { /* The next poll will retry. */ }
        cursor = null
      } finally {
        inFlight = false
        if (active) {
          if (queued) { queued = false; void poll() }
          else if (!workspace.supports_collaboration || cursor === null) {
            timer = setTimeout(poll, document.hidden ? 3500 : running ? 250 : 1100)
          }
        }
      }
    }
    reloadView.current = full => { if (full) fullRefresh = true; void poll() }
    void poll()
    return () => { active = false; clearTimeout(timer) }
  }, [id, info, select])

  const reload = useCallback((full = false) => reloadView.current(full), [])
  return { info, id, tasks, conversations, turns, inbox, selected, connection, problem, select, reload }
}

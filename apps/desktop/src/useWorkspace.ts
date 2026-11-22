import { useCallback, useEffect, useState } from 'react'
import { connect, request, type Refresh, type Snapshot, type Summary, type Turn, type Workspace } from './client'

export function useWorkspace() {
  const [info, setInfo] = useState<Workspace>()
  const [id, setId] = useState<string | null>(null)
  const [tasks, setTasks] = useState<Summary[]>([])
  const [selected, setSelected] = useState<Snapshot | null>(null)
  const [turns, setTurns] = useState<Turn[]>([])
  const [connection, setConnection] = useState('连接中')
  const [problem, setProblem] = useState('')
  const [revision, refresh] = useState(0)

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

  useEffect(() => {
    if (!info) return
    let active = true
    let cursor: number | null = null
    let timer: ReturnType<typeof setTimeout>
    let running = false
    async function poll() {
      try {
        const view: Refresh = await request({ Refresh: { after: cursor, task: id } })
        if (!active) return
        cursor = view.cursor
        if (view.tasks) {
          setTasks(view.tasks)
          setSelected(view.selected ?? null)
          setTurns(view.turns ?? [])
          if (id && !view.selected) select(null)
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
      }
      if (active) timer = setTimeout(poll, document.hidden ? 3500 : running ? 250 : 1100)
    }
    void poll()
    return () => { active = false; clearTimeout(timer) }
  }, [id, info, revision, select])
  return { info, id, tasks, turns, selected, connection, problem, select, reload: () => refresh(n => n + 1) }
}

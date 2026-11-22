import { useEffect, useState } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { Copy, Minus, Moon, PanelLeft, Search, Settings, Square, Sun, X } from 'lucide-react'

const nativeWindow = getCurrentWindow()
export default function WindowBar({ rail, toggleRail, search, settings, error }: {
  rail: boolean; toggleRail: () => void; search: () => void; settings: () => void; error: (message: string) => void
}) {
  const [maximized, setMaximized] = useState(false)
  const [light, setLight] = useState(() => localStorage.getItem('theme') === 'light')
  useEffect(() => {
    document.documentElement.dataset.theme = light ? 'light' : 'dark'
    localStorage.setItem('theme', light ? 'light' : 'dark')
  }, [light])
  useEffect(() => {
    let active = true
    const resized = () => void nativeWindow.isMaximized().then(value => { if (active) setMaximized(value) }).catch(e => error(String(e)))
    resized()
    window.addEventListener('resize', resized)
    return () => { active = false; window.removeEventListener('resize', resized) }
  }, [error])
  const handle = (operation: Promise<unknown>) => void operation.catch(e => error(String(e)))
  return <header className="window-bar" aria-label="窗口标题栏" data-tauri-drag-region>
    <div className="window-brand" data-tauri-drag-region><i className="moon"/><span>Lunima</span></div>
    <button className="chrome-tool" title="切换侧栏" aria-label="会话列表" aria-expanded={rail} onClick={toggleRail}><PanelLeft size={16}/></button>
    <div className="drag-space" data-tauri-drag-region/>
    <button className="switcher-trigger" title="搜索或切换对话 (Ctrl+K)" onClick={search} aria-label="搜索对话">
      <Search size={14}/><span>搜索或切换对话</span><kbd>Ctrl K</kbd></button>
    <div className="drag-space" data-tauri-drag-region/>
    <button className="chrome-tool" aria-label="连接设置" title="连接设置" onClick={settings}><Settings size={15}/></button>
    <button className="chrome-tool theme-tool" aria-label={light ? '切换为深色' : '切换为浅色'} title={light ? '深色外观' : '浅色外观'}
      onClick={() => setLight(!light)}>{light ? <Moon size={15}/> : <Sun size={15}/>}</button>
    <div className="window-buttons">
      <button title="最小化" aria-label="最小化窗口" onClick={() => handle(nativeWindow.minimize())}><Minus size={15}/></button>
      <button title={maximized ? '还原' : '最大化'} aria-label={maximized ? '还原窗口' : '最大化窗口'}
        onClick={() => handle(nativeWindow.toggleMaximize())}>{maximized ? <Copy size={12}/> : <Square size={12}/>}</button>
      <button title="关闭窗口" aria-label="关闭窗口" className="window-close" onClick={() => handle(nativeWindow.close())}><X size={15}/></button>
    </div>
  </header>
}

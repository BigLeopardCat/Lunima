import { useEffect, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'

interface ReleaseInfo {
  desktop: string
  core: string
  local_executor: string
  tauri: string
  sqlite: string
  qq_adapter: string | null
  update_status: 'not_configured'
}

export default function AboutSettings() {
  const [release, setRelease] = useState<ReleaseInfo | null>(null)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    let active = true
    invoke<ReleaseInfo>('desktop_release_info').then(info => { if (active) setRelease(info) })
      .catch(() => { if (active) setFailed(true) })
    return () => { active = false }
  }, [])

  return <>
    <div className="provider-heading"><h3>关于 Lunima</h3></div>
    {failed ? <p className="field-help" role="alert">无法读取本机版本信息。</p> :
      !release ? <p className="field-help" role="status">正在读取本机版本信息…</p> : <>
        <dl className="release-versions" aria-label="本版内置组件">
          <div><dt>Lunima Desktop</dt><dd>{release.desktop}</dd></div>
          <div><dt>Lunima Core</dt><dd>{release.core}</dd></div>
          <div><dt>本地执行器</dt><dd>{release.local_executor}</dd></div>
          <div><dt>Tauri</dt><dd>{release.tauri}</dd></div>
          <div><dt>SQLite</dt><dd>{release.sqlite}</dd></div>
          {release.qq_adapter && <div><dt>QQ 协议适配器</dt><dd>{release.qq_adapter}</dd></div>}
        </dl>
        <section className="connection-tools" aria-label="软件更新">
          <h4>软件更新</h4>
          <p className="field-help" id="desktop-update-state">
            {release.update_status === 'not_configured' && '尚未配置更新源。'}
          </p>
          <button type="button" disabled aria-describedby="desktop-update-state">检查更新</button>
        </section>
      </>}
  </>
}

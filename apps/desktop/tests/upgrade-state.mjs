import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { testWindow, stopTestExecutor } from './webview.mjs'

const [step, binary, directory] = process.argv.slice(2)
assert.ok(['seed', 'verify'].includes(step) && binary && directory)
const workspace = path.join(directory, 'workspace')
const desktop = testWindow(binary, directory, workspace)
try {
  const page = await desktop.launch()
  const button = name => page.getByRole('button', { name, exact: true })
  const integrate = command => page.evaluate(c => window.__TAURI_INTERNALS__.invoke('integration', { command: c }), command)
  if (step === 'seed') {
    await integrate({ action: 'save_model', id: null, name: '升级测试', base_url: 'http://127.0.0.1:1/v1', api_key: 'upgrade-test-only', models: ['saved-model'] })
    await integrate({ action: 'save_qq', app_id: '100000041', secret: 'test-only' })
    await button('切换为浅色').click()
    await button('比较两份方案').click()
    await button('发送消息').click()
  }
  await button('打开草稿').click()
  const workspaceKey = await page.evaluate(async () => (await window.__TAURI_INTERNALS__.invoke('connect')).workspace)
  const snapshot = {
    draft: await page.getByRole('dialog').locator('article').innerText(),
    selected: await page.evaluate(key => localStorage.getItem(key), 'selected:' + workspaceKey),
    theme: await page.locator('html').getAttribute('data-theme'),
    connections: await integrate({ action: 'status' }),
  }
  assert.match(snapshot.draft, /每席每月 30 元/)
  assert.ok(snapshot.selected)
  assert.equal(snapshot.theme, 'light')
  assert.equal(snapshot.connections.models[0].has_key, true)
  const evidence = path.join(directory, 'before.json')
  if (step === 'seed') await writeFile(evidence, JSON.stringify(snapshot))
  else assert.deepEqual(snapshot, JSON.parse(await readFile(evidence, 'utf8')))
  await button('关闭文档').click()
  const closed = once(desktop.process, 'exit')
  await button('关闭窗口').click().catch(error => { if (!page.isClosed()) throw error })
  await closed
} finally {
  await desktop.closeWindow()
  await stopTestExecutor(workspace)
}

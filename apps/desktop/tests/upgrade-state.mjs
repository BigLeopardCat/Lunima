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
    await integrate({ action: 'save_gmail', client_json: JSON.stringify({
      installed: { client_id: 'upgrade-fixture.apps.googleusercontent.com', client_secret: 'upgrade-test-only' },
    }), access: { mailbox: 'manage', send: true } })
    await button('切换为浅色').click()
    await page.getByRole('textbox', { name: '消息' }).fill('比较两份方案')
    await button('发送消息').click()
  }
  await button('打开草稿').click()
  const workspaceKey = await page.evaluate(async () => (await window.__TAURI_INTERNALS__.invoke('connect')).workspace)
  const { models, qq, gmail } = await integrate({ action: 'status' })
  const snapshot = {
    draft: await page.getByRole('dialog').locator('article').innerText(),
    selected: await page.evaluate(key => localStorage.getItem(key), 'selected:' + workspaceKey),
    theme: await page.locator('html').getAttribute('data-theme'),
    connections: { models, qq, gmail },
  }
  assert.match(snapshot.draft, /每席每月 30 元/)
  assert.ok(snapshot.selected)
  assert.equal(snapshot.theme, 'light')
  assert.equal(snapshot.connections.models[0].has_key, true)
  const evidence = path.join(directory, 'before.json')
  if (step === 'seed') await writeFile(evidence, JSON.stringify(snapshot))
  else assert.deepEqual(snapshot, JSON.parse(await readFile(evidence, 'utf8')))
  await button('关闭文档').click()
  if (step === 'seed') {
    await button('新对话').click()
    await page.getByRole('textbox', { name: '消息' }).fill('核实乙的离线能力')
    await button('发送消息').click()
    await page.getByText('等你补充', {exact:true}).waitFor()
    await page.evaluate(({key, id}) => {
      localStorage.setItem('selected:' + key, id)
      localStorage.setItem('models:' + key, JSON.stringify({new:'fixed'}))
    }, {key:workspaceKey, id:snapshot.selected})
  } else {
    const input = page.getByRole('textbox', {name:'消息'})
    assert.equal(await input.count(), 0)
    await page.getByRole('navigation', {name:'最近对话'}).getByRole('button', {name:/^乙方案 · 离线核实/}).click()
    assert.equal(await input.count(), 0)
    await button('停止任务').click()
    await page.locator('.task-state').filter({hasText:'已取消'}).waitFor()
    await button('开始新对话').click()
    await button('切换模型，当前为saved-model').click()
    assert.equal(await page.getByRole('option').count(), 1)
    assert.equal(await page.getByRole('option', {name:'saved-model',exact:true}).count(), 1)
    await page.keyboard.press('Escape')
    await button('设置').click()
    await button('编辑 升级测试').waitFor()
    await button('Gmail').click()
    assert.equal(await button('使用 Google 账号登录').isEnabled(), true)
    await button('智能体').click()
    const instructions = page.getByRole('textbox', { name: '系统指令', exact: true })
    assert.equal(await instructions.inputValue(), '')
    const message = '升级后继续使用原工作区，请优先给出简短回复。'
    await instructions.fill(message)
    await button('保存系统指令').click()
    await page.getByText('系统指令已保存。', { exact: true }).waitFor()
    await button('关闭设置').click()
    await button('设置').click()
    await button('智能体').click()
    assert.equal(await instructions.inputValue(), message)
    await button('关闭设置').click()
    console.log('Historical drafts remain readable, waiting historical tasks can be stopped, and new chats use the saved API model. New system instructions survive reopening.')
  }
  const closed = once(desktop.process, 'exit')
  await button('关闭窗口').click().catch(error => { if (!page.isClosed()) throw error })
  await closed
} finally {
  await desktop.closeWindow()
  await stopTestExecutor(workspace)
}

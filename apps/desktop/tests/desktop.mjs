import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { access, mkdir, mkdtemp, readFile, readdir, writeFile } from 'node:fs/promises'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { setTimeout as sleep } from 'node:timers/promises'
import { chromium } from 'playwright-core'
import { testConnections } from './connections.mjs'

// Exercise the packaged Tauri window, its real IPC and its own isolated executor.
const repo = fileURLToPath(new URL('../../../', import.meta.url))
const binary = process.env.LUNIMA_DESKTOP_BINARY || path.join(repo, 'target/debug/lunima-desktop.exe')
await access(binary)
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-desktop-'))
const workspace = path.join(directory, '本地 工作区')
const screenshots = process.env.LUNIMA_SCREENSHOTS
if (screenshots) await mkdir(screenshots, { recursive: true })
const errors = []
let app, browser

async function launch() {
  const socket = net.createServer()
  socket.listen(0, '127.0.0.1')
  await once(socket, 'listening')
  const port = socket.address().port
  await new Promise(resolve => socket.close(resolve))
  app = spawn(binary, ['--workspace', workspace], {
    env: { ...process.env, WEBVIEW2_USER_DATA_FOLDER: path.join(directory, 'profile'),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + port },
    stdio: ['ignore', 'ignore', 'inherit'],
  })
  const deadline = Date.now() + 30000
  const url = 'http://127.0.0.1:' + port
  while (true) {
    if (app.exitCode !== null) throw Error('Desktop exited with code ' + app.exitCode)
    try {
      const response = await fetch(url + '/json/version')
      if (response.ok) break
    } catch { /* WebView2 is starting. */ }
    if (Date.now() > deadline) throw Error('WebView2 was not ready in ' + directory)
    await sleep(100)
  }
  browser = await chromium.connectOverCDP(url)
  const context = browser.contexts()[0]
  const page = context.pages()[0] || await context.waitForEvent('page')
  page.setDefaultTimeout(15000)
  page.on('pageerror', e => errors.push(e.message))
  await page.getByText('已连接', { exact: true }).waitFor()
  return page
}
async function closeWindow() {
  if (app && app.exitCode === null && app.signalCode === null) {
    const exited = once(app, 'exit')
    app.kill()
    await exited
  }
  await browser?.close().catch(() => {})
  browser = undefined
}
async function shot(page, name) {
  if (screenshots) await page.screenshot({ path: path.join(screenshots, name + '.png') })
}

try {
  const start = performance.now()
  let page = await launch()
  const launchMs = Math.round(performance.now() - start)
  const button = name => page.getByRole('button', { name, exact: true })
  const composer = () => page.getByRole('textbox', { name: '消息' })
  await shot(page, 'welcome')
  await button('最大化窗口').click()
  await button('还原窗口').click()
  await button('最大化窗口').waitFor()
  await button('切换为浅色').click()
  await page.waitForSelector('html[data-theme="light"]')
  await button('切换为深色').click()
  await page.waitForSelector('html[data-theme="dark"]')
  const windowTest = fileURLToPath(new URL('./window.ps1', import.meta.url))
  if (process.env.LUNIMA_TEST_NATIVE_DRAG === '1') {
    const point = await page.locator('.drag-space').first().evaluate(e => {
      const r = e.getBoundingClientRect()
      return [r.x + r.width / 2, r.y + r.height / 2].map(v => String(Math.round(v * devicePixelRatio)))
    })
    execFileSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', windowTest, '-ProcessId', String(app.pid), '-X', point[0], '-Y', point[1]], { timeout: 10000, windowsHide: true, stdio: 'inherit' })
  }
  await button('最小化窗口').click()
  try {
    execFileSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', windowTest, '-ProcessId', String(app.pid), '-Restore'], { timeout: 10000, windowsHide: true, stdio: 'inherit' })
  } catch (error) {
    console.error(await page.locator('[role="alert"]').allTextContents(), await page.evaluate(() => document.visibilityState))
    throw error
  }
  await button('比较两份方案').click()
  await composer().dispatchEvent('keydown', { key: 'Enter', isComposing: true })
  assert.equal(await page.locator('nav .history').count(), 0)
  await composer().press('Enter')
  await button('打开草稿').click()
  assert.match(await page.getByRole('dialog').innerText(), /每席每月 30 元/)
  await button('B#login · 乙方案 › 登录').click()
  assert.match(await page.getByRole('dialog').innerText(), /首次登录需要联网/)
  await button('关闭文档').click()
  await button('为什么乙的日常离线能力待确认？ ↗').click()
  await page.getByText(/它没有说明登录成功后断网/).waitFor()
  await button('拒绝分享').click()
  await page.getByText('私稿仍可打开，这项委托已完成。').waitFor()
  await assert.rejects(access(path.join(workspace, 'shared')), { code: 'ENOENT' })
  await page.keyboard.press('Control+k')
  await page.getByRole('dialog').getByRole('combobox').fill('比较')
  await page.getByRole('option', { name: /甲乙方案比较/ }).waitFor()
  await shot(page, 'search')
  await page.keyboard.press('Escape')
  await button('新对话').click()
  await button('生成并分享').click()
  await button('发送消息').click()
  await page.getByRole('heading', { name: '确认共享交付' }).waitFor()
  await shot(page, 'delivery')
  const closed = once(app, 'exit')
  await button('关闭窗口').click().catch(error => { if (!page.isClosed()) throw error })
  await Promise.race([closed, sleep(8000, null, { ref: false }).then(() => { throw Error('Window did not close') })])
  await closeWindow()
  page = await launch()
  await button('核对分享内容').click()
  const dialog = page.getByRole('dialog')
  const expected = await dialog.locator('pre').innerText()
  const destination = await dialog.locator('header small').innerText()
  assert.match(destination, /shared\/[\da-f-]+\.md$/)
  await button('确认写入').click()
  await button('打开共享副本').waitFor()
  assert.equal(await readFile(destination, 'utf8'), expected)
  assert.equal((await readdir(path.join(workspace, 'shared'))).length, 1)
  await page.locator('.task-state').filter({ hasText: '已完成' }).waitFor()
  await button('新对话').click()
  await button('生成并分享').click()
  await button('发送消息').click()
  await button('拒绝分享').click()
  await button('改为只交私稿').click()
  await page.locator('.task-state').filter({ hasText: '已完成' }).waitFor()
  assert.equal(await button('核对分享内容').count(), 0)
  assert.equal((await readdir(path.join(workspace, 'shared'))).length, 1)
  const timingDir = path.join(workspace, 'tool-timings')
  async function timings(predicate) {
    const until = performance.now() + 15000
    while (performance.now() < until) {
      const files = await readdir(timingDir).catch(error => { if (error.code === 'ENOENT') return []; throw error })
      const rows = await Promise.all(files.filter(f => f.endsWith('.json')).map(async f => JSON.parse(await readFile(path.join(timingDir, f), 'utf8'))))
      if (predicate(rows)) return rows
      await sleep(25)
    }
    throw Error('Timed out waiting for tool timing records in ' + timingDir)
  }

  const before = await readdir(path.join(workspace, 'drafts'))
  await button('新对话').click()
  await button('慢速复核两份方案').click()
  await button('发送消息').click()
  const [first] = await timings(rows => rows.length === 1 && rows[0].end_us === null)
  await button('新对话').click()
  await button('慢速复核离线能力').click()
  await button('发送消息').click()
  const active = await timings(rows => rows.length === 2 && rows.every(r => r.end_us === null))
  assert.equal(active[0].run, active[1].run)
  assert.notEqual(active[0].task, active[1].task)
  await button('慢速复核 · 两份方案').click()
  const cancelStart = performance.now()
  await button('取消委托').click()
  await page.locator('.task-state').filter({ hasText: '已取消' }).waitFor()
  const cancelMs = Math.round(performance.now() - cancelStart)
  await timings(rows => rows.length === 2 && rows.every(r => r.end_us === null))
  await shot(page, 'cancelled-during-overlap')
  await button('慢速复核 · 离线能力').click()
  await button('打开草稿').click()
  const delivered = await page.getByRole('dialog').innerText()
  assert.match(delivered, /首次登录需要联网/)
  assert.doesNotMatch(delivered, /每席每月/)
  await button('关闭文档').click()
  const traces = await timings(rows => rows.length === 2 && rows.every(r => r.end_us !== null))
  const overlapMs = (Math.min(...traces.map(r => r.end_us)) - Math.max(...traces.map(r => r.start_us))) / 1000
  assert.ok(overlapMs > 0)
  const drafts = (await readdir(path.join(workspace, 'drafts'))).filter(f => !before.includes(f))
  assert.equal(drafts.length, 1)
  const events = await page.evaluate(task => window.__TAURI_INTERNALS__.invoke('request', { command: { Events: {task, after:0} } }), first.task)
  assert.deepEqual(events.map(e => e.kind), ['accepted','dispatched','cancelled','observed'])
  await button('慢速复核 · 两份方案').click()
  await page.locator('.task-state').filter({ hasText: '已取消' }).waitFor()
  assert.equal(await button('打开草稿').count(), 0)
  const parallel = { workspace, traces, overlapMs, cancelMs, cancelledTask: first.task, cancelledEvents: events.map(e => e.kind), drafts }
  if (process.env.LUNIMA_PARALLEL_REPORT) await writeFile(process.env.LUNIMA_PARALLEL_REPORT, JSON.stringify(parallel, null, 2))
  console.log(JSON.stringify(parallel))

  await button('新对话').click()
  await button('核实乙的离线能力').click()
  await button('发送消息').click()
  await page.locator('.task-state').filter({ hasText: '等你补充' }).waitFor()
  const prompt = '乙的材料只写了首次登录需要联网。登录成功后断网，你实际试过哪些操作，结果怎样？'
  await page.getByText(prompt, { exact: true }).waitFor()
  const existingDrafts = await readdir(path.join(workspace, 'drafts'))
  await button('新对话').click()
  await button('只看离线能力').click()
  await button('发送消息').click()
  await button('打开草稿').click()
  assert.doesNotMatch(await page.getByRole('dialog').innerText(), /用户补充/)
  await button('关闭文档').click()
  assert.equal((await readdir(path.join(workspace, 'drafts'))).length, existingDrafts.length + 1)
  await page.getByRole('navigation', { name: '最近对话' }).getByRole('button', { name: /^乙方案 · 离线核实/ }).click()
  await page.getByText(prompt, { exact: true }).waitFor()
  await closeWindow()
  page = await launch()
  await page.getByText(prompt, { exact: true }).waitFor()
  assert.equal(await page.getByText(prompt, { exact: true }).count(), 1)
  const reply = '我登录后断开网络，能打开昨天的文档，编辑时提示只读。'
  await composer().fill(reply)
  await button('发送消息').click()
  await button('打开草稿').click()
  const verifiedDraft = page.getByRole('dialog')
  await verifiedDraft.getByRole('heading', { name: '用户补充' }).waitFor()
  assert.equal((await verifiedDraft.locator('pre code').innerText()).trim(), reply)
  await verifiedDraft.getByRole('button', { name: 'B#login · 乙方案 › 登录' }).click()
  assert.doesNotMatch(await page.getByRole('dialog').innerText(), /昨天的文档/)
  await button('关闭文档').click()
  assert.equal((await readdir(path.join(workspace, 'drafts'))).length, existingDrafts.length + 2)
  console.log(JSON.stringify({ inputRequest: 'restored', otherConversation: 'completed while waiting', reply: 'quoted in its own draft' }))
  page = await testConnections(page, workspace, async () => { await closeWindow(); return launch() })
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 420, height: 620, deviceScaleFactor: 1, mobile: false })
  if (await button('收起侧栏').isVisible()) await button('收起侧栏').press('Enter')
  await button('会话列表').click()
  await page.getByRole('navigation', { name: '最近对话' }).waitFor()
  await button('收起侧栏').press('Enter')
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
  await shot(page, 'narrow')
  await button('连接设置').click()
  await page.getByLabel('服务名称', {exact:true}).waitFor()
  assert.ok(await page.getByRole('dialog').evaluate(el => el.scrollWidth <= el.clientWidth))
  await shot(page, 'model-settings-narrow')
  await button('关闭连接设置').click()
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ launchAndConnectMs: launchMs, workspace, result: 'passed' }))
} finally {
  await closeWindow()
  // Only the executor started in the private, newly created test workspace.
  const endpoint = await readFile(path.join(workspace, 'endpoint.json'), 'utf8').catch(() => null)
  if (endpoint) {
    const { pid } = JSON.parse(endpoint)
    if (Number.isSafeInteger(pid) && pid > 1) {
      try { process.kill(pid) } catch (error) { if (error.code !== 'ESRCH') throw error }
    }
  }
}

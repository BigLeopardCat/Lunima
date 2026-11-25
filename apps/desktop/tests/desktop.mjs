import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { access, mkdir, mkdtemp } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { testWindow, stopTestExecutor } from './webview.mjs'
import { checkSettingsLayout, testConnections } from './connections.mjs'
import { testTeam } from './team.mjs'
import { testAttachments } from './attachments.mjs'
import { testSteering } from './steering.mjs'
import { testParallel } from './parallel.mjs'
import { testHistory } from './history.mjs'
import { testChatTimeout } from './chat-timeout.mjs'
import { testChatUndelivered } from './chat-undelivered.mjs'
import { testDesktopLayout } from './layout.mjs'
import { testMemory } from './memory.mjs'
import { testBrowserSettings } from './browser-settings.mjs'

// Exercise the packaged Tauri window, its real IPC and its own isolated executor.
const repo = fileURLToPath(new URL('../../../', import.meta.url))
const binary = process.env.LUNIMA_DESKTOP_BINARY || path.join(repo, 'target/debug/lunima-desktop.exe')
await access(binary)
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-desktop-'))
const workspace = path.join(directory, '本地 工作区')
const screenshots = process.env.LUNIMA_SCREENSHOTS
if (screenshots) await mkdir(screenshots, { recursive: true })
const errors = []
const desktop = testWindow(binary, directory, workspace, error => errors.push(error.message))
const { launch, closeWindow } = desktop
async function shot(page, name) {
  if (screenshots) await page.screenshot({ path: path.join(screenshots, name + '.png') })
}

try {
  const start = performance.now()
  let page = await launch()
  const launchMs = Math.round(performance.now() - start)
  page = await testDesktopLayout(page, async () => { await closeWindow(); return launch() }, () => desktop.process.pid, shot)
  const button = name => page.getByRole('button', { name, exact: true })
  const composer = () => page.getByRole('textbox', { name: '消息' })
  async function checkToolbar() {
    const model = page.getByRole('button', { name: /^(?:切换模型，当前为|配置模型服务)/ })
    const [a, b] = await Promise.all([model.boundingBox(), button('发送消息').boundingBox()])
    assert.ok(a && b && a.x + a.width <= b.x && b.x - a.x - a.width <= 12 && Math.abs(a.y - b.y) < 2)
    assert.equal(await model.locator('svg').count(), 0)
    assert.equal(await page.getByText(/Enter 发送/).count(), 0)
  }
  await checkToolbar()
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
    execFileSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', windowTest, '-ProcessId', String(desktop.process.pid), '-X', point[0], '-Y', point[1]], { timeout: 10000, windowsHide: true, stdio: 'inherit' })
  }
  await button('最小化窗口').click()
  try {
    execFileSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', windowTest, '-ProcessId', String(desktop.process.pid), '-Restore'], { timeout: 10000, windowsHide: true, stdio: 'inherit' })
  } catch (error) {
    console.error(await page.locator('[role="alert"]').allTextContents(), await page.evaluate(() => document.visibilityState))
    throw error
  }
  await composer().fill('第一行')
  await composer().press('Shift+Enter')
  assert.equal(await composer().inputValue(), '第一行\n')
  const unsent = '这条草稿等配好 API 再发送'
  await composer().fill(unsent)
  await composer().dispatchEvent('keydown', { key: 'Enter', isComposing: true })
  await composer().press('Enter')
  assert.ok(await button('发送消息').isDisabled())
  assert.equal(await page.locator('nav .history').count(), 0)
  assert.equal(await composer().inputValue(), unsent)
  await button('配置模型服务').click()
  await page.getByRole('heading', { name: '模型服务', exact: true }).waitFor()
  await button('关闭设置').click()
  assert.equal(await composer().inputValue(), unsent)
  assert.equal(await page.getByText('本地示例模型', {exact:true}).count(), 0)
  await page.evaluate(async () => {
    const {workspace} = await window.__TAURI_INTERNALS__.invoke('connect')
    localStorage.setItem('models:' + workspace, JSON.stringify({new:'fixed'}))
  })
  await closeWindow()
  page = await launch()
  await button('配置模型服务').waitFor()
  page = await testConnections(page, workspace, async () => { await closeWindow(); return launch() }, shot, desktop.process.pid)
  await page.keyboard.press('Control+k')
  const palette = page.getByRole('dialog', { name: '搜索对话' })
  await palette.getByRole('combobox').fill('远程面试')
  await page.getByRole('option', {name:/远程面试/}).waitFor()
  await shot(page, 'search')
  await page.keyboard.press('Escape')
  await palette.waitFor({state:'hidden'})
  const search = button('搜索对话')
  await search.click()
  const bounds = await palette.boundingBox()
  await page.mouse.click(bounds.x - 6, bounds.y + 15)
  await palette.waitFor({state:'hidden'})
  assert.ok(await search.evaluate(el => document.activeElement === el))
  await search.click()
  await button('关闭搜索').click()
  await palette.waitFor({state:'hidden'})
  await composer().focus()
  await page.keyboard.press('Control+k')
  await page.keyboard.press('Escape')
  await palette.waitFor({state:'hidden'})
  assert.ok(await composer().evaluate(el => document.activeElement === el))
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 420, height: 620, deviceScaleFactor: 1, mobile: false })
  if (await button('收起侧栏').isVisible()) await button('收起侧栏').press('Enter')
  await button('会话列表').click()
  await page.getByRole('navigation', { name: '最近对话' }).waitFor()
  await button('收起侧栏').press('Enter')
  await checkToolbar()
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
  const picker = page.getByRole('button', { name: /^切换模型，当前为/ })
  await picker.click()
  await page.getByRole('option', { name: /^fixture-long-/ }).click()
  await checkToolbar()
  await picker.click()
  const menu = await page.locator('.model-menu').boundingBox()
  assert.ok(menu.x >= 0 && menu.y >= 0 && menu.x + menu.width <= 420)
  await page.mouse.click(menu.x - 2, menu.y + 2)
  await page.locator('.model-menu').waitFor({state:'hidden'})
  await shot(page, 'narrow')
  await button('会话列表').click()
  await button('设置').click()
  const narrow = await checkSettingsLayout(page)
  assert.ok(narrow.x >= 0 && narrow.y >= 0 && narrow.x + narrow.width <= 420 && narrow.y + narrow.height <= 620)
  await button('编辑 本机协议测试').click()
  await shot(page, 'model-settings-narrow')
  await button('关闭设置').click()
  await cdp.send('Emulation.clearDeviceMetricsOverride')
  if(await button('会话列表').getAttribute('aria-expanded')==='false')await button('会话列表').click()
  await testTeam(page,shot)
  await testMemory(page)
  await testBrowserSettings(page, shot)
  await testAttachments(page, shot, desktop.process.pid, directory)
  await testSteering(page, shot)
  page = await testHistory(page, workspace, async () => { await closeWindow(); return launch() }, shot)
  page = await testChatTimeout(page, async () => { await closeWindow(); await stopTestExecutor(workspace); return launch() }, shot)
  await testChatUndelivered(page)
  await testParallel(page, workspace, closeWindow, launch, shot)
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ launchAndConnectMs: launchMs, workspace, result: 'passed' }))
} finally {
  await closeWindow()
  await stopTestExecutor(workspace)
}

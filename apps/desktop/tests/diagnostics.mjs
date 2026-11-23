import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { access, mkdir, mkdtemp } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { stopTestExecutor, testWindow } from './webview.mjs'

const [fixture] = process.argv.slice(2)
assert.ok(fixture, 'Pass the lunima-desktop test executable printed by Cargo --no-run.')
const binary = process.env.LUNIMA_DESKTOP_BINARY || fileURLToPath(new URL('../../../target/debug/lunima-desktop.exe', import.meta.url))
await Promise.all([access(fixture), access(binary)])
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-diagnostics-'))
const workspace = path.join(directory, 'workspace')
await mkdir(workspace)
const screenshots = process.env.LUNIMA_SCREENSHOTS
if (screenshots) await mkdir(screenshots, { recursive: true })
execFileSync(path.resolve(fixture), ['--ignored', '--exact', 'tests::diagnostics_webview_fixture'], {
  env: { ...process.env, LUNIMA_DIAGNOSTICS_TEST_ROOT: workspace },
  windowsHide: true, timeout: 15000, stdio: 'inherit',
})

const errors = []
const desktop = testWindow(binary, directory, workspace, error => errors.push(error.message))
try {
  const page = await desktop.launch()
  const button = name => page.getByRole('button', { name, exact: true })
  const field = name => page.getByLabel(name, { exact: true })
  const dialog = page.getByRole('dialog', { name: '设置', exact: true })
  const logs = dialog.getByRole('list', { name: '诊断记录' })
  const rows = logs.getByRole('listitem')
  const read = query => page.evaluate(value => window.__TAURI_INTERNALS__.invoke('diagnostics', { query: value }), query)
  const seeded = (await read({ limit: 200 })).entries
  const find = event => seeded.find(entry => entry.event === event)
  const plan = find('plugin_plan')
  const dispatch = find('plugin_dispatch')
  const receipt = find('plugin_receipt')
  assert.ok(plan && dispatch && receipt && find('model_request') && seeded.some(entry => entry.domain === 'qq'))
  assert.ok(dispatch.task_id)
  assert.equal(dispatch.task_id, receipt.task_id)

  await button('设置').click()
  const section = dialog.locator('section[aria-label="诊断日志设置"]')
  await section.evaluate(element => {
    const observer = new MutationObserver(() => {
      if (!element.hidden && element.textContent.includes('正在读取诊断日志…')) element.dataset.openedLoading = 'true'
    })
    observer.observe(element, { attributes: true, attributeFilter: ['hidden'] })
  })
  await button('诊断日志').click()
  const bounds = await dialog.boundingBox()
  await logs.getByText('工具规划', { exact: true }).waitFor()
  await logs.getByText('工具已调度', { exact: true }).waitFor()
  await logs.getByText('工具回执', { exact: true }).waitFor()
  await logs.getByText('发起模型请求', { exact: true }).waitFor()
  assert.equal(await section.getAttribute('data-opened-loading'), 'true')
  assert.ok(await rows.first().locator('time').getAttribute('datetime'))
  if (screenshots) await page.screenshot({ path: path.join(screenshots, 'settings-diagnostics.png') })

  await field('日志来源').selectOption('qq')
  await rows.first().locator('.diagnostic-origin').filter({ hasText: /^QQ$/ }).waitFor()
  await logs.getByText('结果待核实', { exact: true }).waitFor()
  assert.ok((await rows.locator('.diagnostic-origin').allTextContents()).every(source => source === 'QQ'))
  await field('日志来源').selectOption('plugin')
  await logs.getByText('工具回执', { exact: true }).waitFor()
  await logs.getByText('发起模型请求', { exact: true }).waitFor({ state: 'hidden' })
  await field('日志级别').selectOption(receipt.level)
  await field('日志状态').selectOption(receipt.status)
  await logs.getByText('工具已调度', { exact: true }).waitFor({ state: 'hidden' })
  const receiptRow = rows.filter({ hasText: '工具回执' }).first()
  await receiptRow.waitFor()
  assert.equal(await receiptRow.getByText(receipt.action, { exact: true }).isVisible(), true)

  // Intercept only this temporary browser's clipboard so the fixture preserves
  // whatever text already exists on the user's desktop clipboard.
  await page.evaluate(() => {
    Object.defineProperty(navigator.clipboard, 'writeText', { configurable: true, value: async text => { window.fixtureDiagnosticCopy = text } })
  })
  await button('复制筛选结果').click()
  await dialog.getByText('已复制筛选结果。', { exact: true }).waitFor()
  const copied = JSON.parse(await page.evaluate(() => window.fixtureDiagnosticCopy))
  assert.deepEqual(Object.keys(copied), ['entries'])
  assert.deepEqual(copied.entries.map(entry => entry.id), (await read({ domain: 'plugin', level: receipt.level, status: receipt.status, limit: 100 })).entries.map(entry => entry.id))
  assert.ok(copied.entries.every(entry => Object.keys(entry).sort().join() ===
    'action,correlation_id,count,domain,elapsed_ms,event,http_status,id,level,operation_id,process_id,status,task_id,timestamp_ms'))
  await page.evaluate(() => {
    Object.defineProperty(navigator.clipboard, 'writeText', { configurable: true, value: async () => { throw Error('fixture clipboard unavailable') } })
  })
  await button('复制筛选结果').click()
  await dialog.getByRole('alert').filter({ hasText: '无法访问剪贴板' }).waitFor()

  await receiptRow.getByRole('button', { name: `查看任务编号 ${receipt.task_id} 的全部日志`, exact: true }).click()
  await logs.getByText('工具已调度', { exact: true }).waitFor()
  assert.equal(await field('日志级别').inputValue(), '')
  assert.equal(await field('日志状态').inputValue(), '')
  assert.equal(await field('关联编号').inputValue(), receipt.task_id)
  await field('关联编号').fill(randomUUID())
  await button('查找').click()
  await dialog.getByText('没有符合筛选条件的诊断记录。', { exact: true }).waitFor()
  assert.ok(await button('复制筛选结果').isDisabled())
  await field('关联编号').fill('invalid identifier')
  await button('查找').click()
  await dialog.getByRole('alert').filter({ hasText: '无法读取诊断日志' }).waitFor()
  await button('清除编号').click()
  await logs.getByText('工具已调度', { exact: true }).waitFor()
  await button('刷新日志').click()
  await logs.getByText('工具回执', { exact: true }).waitFor()

  await button('QQ 机器人').click()
  await dialog.getByRole('heading', { name: 'QQ 机器人', exact: true }).waitFor()
  await button('诊断日志').click()
  await logs.getByText('工具回执', { exact: true }).waitFor()
  assert.deepEqual(await dialog.boundingBox(), bounds)
  assert.equal(page.context().pages().length, 1)

  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Emulation.setDeviceMetricsOverride', { width: 420, height: 620, deviceScaleFactor: 1, mobile: false })
  try {
    assert.ok(await page.locator('.settings-scroll').evaluate(el => el.scrollWidth <= el.clientWidth))
    if (screenshots) await page.screenshot({ path: path.join(screenshots, 'settings-diagnostics-narrow.png') })
  } finally { await cdp.send('Emulation.clearDeviceMetricsOverride'); await cdp.detach() }
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ result: 'passed', workspace, diagnosticLogs: 'timeline, filters, correlation, copy, empty and failure, refresh and narrow settings' }))
} finally {
  try { await desktop.closeWindow() } finally { await stopTestExecutor(workspace) }
}

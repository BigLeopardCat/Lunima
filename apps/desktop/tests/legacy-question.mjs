import assert from 'node:assert/strict'
import { EventEmitter, once } from 'node:events'
import { access, mkdtemp } from 'node:fs/promises'
import { createServer } from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { testWindow, stopTestExecutor, waitForIpc } from './webview.mjs'

const [previousBinary, currentBinary] = process.argv.slice(2)
assert.ok(previousBinary && currentBinary, 'provide the 0.6.4 and current desktop executables')
await Promise.all([access(previousBinary), access(currentBinary)])
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-legacy-question-'))
const workspace = path.join(directory, 'workspace')
const previous = testWindow(path.resolve(previousBinary), directory, workspace)
const current = testWindow(path.resolve(currentBinary), directory, workspace)
const original = '请整理旧版工作记录'
const marker = '？'
const answer = '旧版保存的工作回复。'
const received = []
const arrivals = new EventEmitter()
let release
const held = new Promise(resolve => { release = resolve })
const server = createServer(async (req, res) => {
  if (req.method !== 'POST' || req.url !== '/v1/chat/completions') return res.writeHead(404).end()
  const chunks = []
  for await (const part of req) chunks.push(part)
  const { messages } = JSON.parse(Buffer.concat(chunks))
  const text = messages.at(-1).content
  received.push(text)
  if (text === original) {
    arrivals.emit('original')
    await held
  }
  else if (text !== `${original}\n\n${marker}`) return res.writeHead(422).end()
  res.writeHead(200, { 'content-type': 'application/json' })
  res.end(JSON.stringify({ choices: [{ message: { content: text === original ? '旧版迟到的回复。' : answer } }] }))
})
server.listen(0, '127.0.0.1')
await once(server, 'listening')

try {
  let page = await previous.launch()
  const button = name => page.getByRole('button', { name, exact: true })
  const send = async text => {
    const input = page.getByRole('textbox', { name: '消息' })
    await input.fill(text)
    await input.press('Enter')
  }
  const selected = () => page.evaluate(async () => {
    const { workspace } = await window.__TAURI_INTERNALS__.invoke('connect')
    return localStorage.getItem('selected:' + workspace)
  })
  const hasStatus = () => page.evaluate(async () => (await window.__TAURI_INTERNALS__.invoke('connect')).supports_task_status === true)
  assert.equal(await hasStatus(), false)
  await page.evaluate(base => window.__TAURI_INTERNALS__.invoke('integration', { command: {
    action: 'save_model', id: null, name: '问号升级测试', base_url: base, api_key: null, models: ['legacy-question-api'],
  } }), `http://127.0.0.1:${server.address().port}/v1`)
  await button('设置').click()
  await button('编辑 问号升级测试').waitFor()
  await button('关闭设置').click()
  const originalCall = once(arrivals, 'original', { signal: AbortSignal.timeout(15000) })
  await send(original)
  await originalCall
  await button('停止回复').waitFor()
  const task = await selected()
  await send(marker)
  await page.getByText(answer, { exact: true }).waitFor()
  release()
  await waitForIpc(page, async id => {
    const saved = await window.__TAURI_INTERNALS__.invoke('request', { command: { Show: { task: id } } })
    return saved.version === 2 && saved.state === 'completed' && !saved.pending_receipts?.length
  }, task)
  await previous.closeWindow()
  await stopTestExecutor(workspace)

  page = await current.launch()
  assert.equal(await hasStatus(), true)
  await page.getByRole('heading', { name: original, exact: true, level: 1 }).waitFor()
  await page.getByText(answer, { exact: true }).waitFor()
  assert.equal(await selected(), task)
  assert.deepEqual(await page.locator('.chat-thread .user-message .bubble').allTextContents(), [original, marker])
  assert.equal(await page.locator('.steering-message .bubble').innerText(), marker)
  assert.equal(await page.locator('.task-status-exchange').count(), 0)
  assert.deepEqual(received, [original, `${original}\n\n${marker}`])
  console.log(JSON.stringify({ legacyQuestion: '0.6.4 steering restored at its original task and version', workspace }))
} finally {
  release()
  await previous.closeWindow()
  await current.closeWindow()
  await stopTestExecutor(workspace)
  server.closeAllConnections()
  await new Promise(resolve => server.close(resolve))
}

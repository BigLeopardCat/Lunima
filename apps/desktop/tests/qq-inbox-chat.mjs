import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { access, mkdir, mkdtemp } from 'node:fs/promises'
import { createServer } from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { waitForIpc, callTestExecutor, testWindow } from './webview.mjs'

const [binary, fixture, output] = process.argv.slice(2)
assert.ok(binary && fixture, 'Pass the desktop and desktop test executables.')
await Promise.all([access(binary), access(fixture)])
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-inbox-chat-'))
const workspace = path.join(directory, 'workspace')
await mkdir(workspace)
if (output) await mkdir(output, { recursive: true })
const cases = ['你现在用QQ聊了什么', '?']
const read = { action: 'use_plugin', plugin: 'qq', operation: 'inbox.recent', arguments: {} }
const invalid = { ...read, operation: 'describe_plugin', arguments: { plugin: 'qq', operation: 'inbox.recent' } }
const errors = []
const count = [0, 0]
const server = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/chat/completions')
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const payload = JSON.parse(Buffer.concat(chunks))
    assert.equal(payload.tools[0].function.name, 'lunima_decide')
    const state = JSON.parse(payload.messages.at(-1).content)
    const index = cases.indexOf(state.goal)
    assert.ok(index >= 0)
    count[index]++
    const result = state.plugin_results?.[0]?.result
    let message
    if (result) {
      const { messages } = JSON.parse(result)
      assert.equal(messages.length, 1)
      assert.match(messages[0].text, /F3B6/)
      const args = { action: 'answer', text: (index ? '核对结果：' : '最近收到：') + messages[0].text }
      message = { role: 'assistant', content: null, tool_calls: [{ id: 'decision', type: 'function',
        function: { name: 'lunima_decide', arguments: JSON.stringify(args) } }] }
    } else {
      const proposal = index && !state.decision_feedback ? invalid : read
      message = { role: 'assistant', content: '<' + JSON.stringify(proposal) + '>' }
    }
    res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ choices: [{ message }] }))
  } catch (error) {
    errors.push(String(error))
    res.writeHead(500).end()
  }
})
server.listen(0, '127.0.0.1')
await once(server, 'listening')
const worker = spawn(path.resolve(fixture), ['--ignored', '--exact',
  'integrations::qq::plugin::mailbox::tests::mailbox_http_fixture'], {
  env: { ...process.env, LUNIMA_TEST_QQ_MAILBOX_WORKSPACE: workspace }, windowsHide: true, stdio: 'ignore',
})
const desktop = testWindow(path.resolve(binary), directory, workspace, e => errors.push(e.message))
try {
  const deadline = Date.now() + 20000
  for (;;) {
    assert.equal(worker.exitCode, null, 'Fixture exited before serving the workspace')
    try { if (await callTestExecutor(workspace, 'Ping')) break } catch { /* startup */ }
    assert.ok(Date.now() < deadline, 'QQ mailbox fixture did not become ready')
    await sleep(60)
  }
  const page = await desktop.launch()
  await page.evaluate(async base => {
    await window.__TAURI_INTERNALS__.invoke('integration', { command: { action: 'save_model', id: null,
      name: '回环模型', base_url: base, api_key: null, models: ['fixture-flash'] } })
  }, 'http://127.0.0.1:' + server.address().port + '/v1')
  await page.reload()
  await page.getByRole('button', { name: '切换模型，当前为fixture-flash' }).waitFor()
  await page.evaluate(() => {
    window.testLeakedReply = false
    new MutationObserver(() => {
      if ([...document.querySelectorAll('.model-reply')].some(el => el.textContent.includes('"use_plugin"'))) {
        window.testLeakedReply = true
      }
    }).observe(document.body, { subtree: true, childList: true, characterData: true })
  })
  for (const [index, question] of cases.entries()) {
    await page.getByRole('textbox', { name: '消息' }).fill(question)
    await page.getByRole('button', { name: '发送消息' }).click()
    await page.locator('.model-reply').getByText(new RegExp((index ? '核对结果' : '最近收到') + '.*F3B6')).waitFor()
    const snapshot = await callTestExecutor(workspace, { Refresh: { after: null, task: null } })
    const id = snapshot.tasks.find(t => t.goal === question).id
    const turn = await callTestExecutor(workspace, { Show: { task: id } })
    assert.equal(turn.observations.filter(o => o.action.tool === 'plugin.read').length, 1)
    await waitForIpc(page, async id => {
      const { entries } = await window.__TAURI_INTERNALS__.invoke('diagnostics', { query: { identifier: id } })
      const dispatched = entries.find(e => e.event === 'plugin_dispatch' && e.action === 'inbox.recent')
      return dispatched?.operation_id && entries.some(e => e.event === 'plugin_receipt' && e.operation_id === dispatched.operation_id)
    }, id)
  }
  assert.deepEqual(count, [2, 3])
  assert.equal(await page.evaluate(() => window.testLeakedReply), false)
  if (output) await page.screenshot({ path: path.join(output, 'qq-inbox-chat.png') })
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ inbox: 'real local plugin and HTTP adapter', turns: 2, verifiedReadReceipts: 2,
    plannerRequests: count, malformedDecisionRepaired: true, controlJsonRendered: false }))
} finally {
  await desktop.closeWindow()
  if (worker.exitCode === null && worker.signalCode === null) {
    const done = once(worker, 'exit'); worker.kill(); await done
  }
  server.closeAllConnections()
  await new Promise(resolve => server.close(resolve))
}

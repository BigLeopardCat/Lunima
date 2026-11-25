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
const cases = ['你现在用QQ聊了什么', '?', '机器人见过哪些 QQ 群？']
const qqStyle = 'QQ 专用口吻 F3B6'
const source = 'QQ 私聊 · authorized-sender'
const finding = '有人主动分享了 F3B6 的验证观察，值得一起聊聊这个现象。'
const followup = '那条发现为什么值得聊？'
const followupReply = '因为它提供了一个可以重现的观察。'
const read = { action: 'use_plugin', plugin: 'qq', operation: 'inbox.recent', arguments: {} }
const groups = { ...read, operation: 'groups.observed' }
const noGroups = '本地暂时没有观察到群。'
const invalid = { ...read, operation: 'describe_plugin', arguments: { plugin: 'qq', operation: 'inbox.recent' } }
const answer = text => ({ role: 'assistant', content: null, tool_calls: [{ id: 'decision', type: 'function',
  function: { name: 'lunima_decide', arguments: JSON.stringify({ action: 'answer', text }) } }] })
const errors = []
const count = [0, 0, 0]
const ownerCalls = { judgment: 0, reply: 0 }
const server = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/chat/completions')
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const payload = JSON.parse(Buffer.concat(chunks))
    assert.equal(payload.model, 'fixture-flash')
    assert.ok(!payload.messages.some(message => message.content.includes(qqStyle)))
    if (!payload.tools) {
      ownerCalls.judgment++
      const evidence = JSON.parse(payload.messages.at(-1).content)
      assert.equal(evidence.source, 'QQ 私聊')
      assert.ok(!payload.messages.some(message => message.content.includes('authorized-sender')))
      assert.match(evidence.observation, /F3B6/)
      const content = JSON.stringify({ notify: true, message: finding })
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ choices: [{ message: { role: 'assistant', content } }] }))
      return
    }
    assert.equal(payload.tools[0].function.name, 'lunima_decide')
    const state = JSON.parse(payload.messages.at(-1).content)
    if (state.goal === followup) {
      ownerCalls.reply++
      assert.match(payload.messages[0].content, /桌面工作区的智能助手/)
      assert.ok(payload.messages.some(message => message.content.includes(source) && message.content.includes(finding)))
      res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ choices: [{ message: answer(followupReply) }] }))
      return
    }
    const index = cases.indexOf(state.goal)
    assert.ok(index >= 0)
    count[index]++
    const descriptions = state.plugin_descriptions.qq
    assert.deepEqual(Object.keys(descriptions), ['groups.observed', 'inbox.recent'])
    assert.match(descriptions['groups.observed'].arguments.after, /next_after/)
    assert.match(descriptions['inbox.recent'].arguments.include_replies, /confirmed by QQ/)
    assert.match(state.plugin_guide, /直接用 use_plugin/)
    const result = state.plugin_results?.[0]?.result
    let message
    if (index === 2) {
      if (result) {
        assert.deepEqual(JSON.parse(result).groups, [])
        message = answer(noGroups)
      } else {
        message = { role: 'assistant', content: JSON.stringify(groups) }
      }
    } else if (result) {
      const { messages } = JSON.parse(result)
      assert.equal(messages.length, 1)
      assert.match(messages[0].text, /F3B6/)
      message = answer((index ? '核对结果：' : '最近收到：') + messages[0].text)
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
  env: { ...process.env, LUNIMA_TEST_QQ_MAILBOX_WORKSPACE: workspace,
    LUNIMA_TEST_QQ_MAILBOX_MODEL_URL: 'http://127.0.0.1:' + server.address().port + '/v1' },
  windowsHide: true, stdio: 'ignore',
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
    const expected = index === 2 ? noGroups : new RegExp((index ? '核对结果' : '最近收到') + '.*F3B6')
    await page.locator('.model-reply').getByText(expected).waitFor()
    const summary = page.locator('.exchange').filter({ has: page.getByText(question, { exact: true }) })
      .locator('.chat-actions summary')
    await summary.filter({ hasText: index === 2 ? '已查看本地 QQ 群列表' : '已读取 QQ 收件箱' }).waitFor()
    assert.ok(!(await summary.textContent()).includes('authorized-sender'))
    const snapshot = await callTestExecutor(workspace, { Refresh: { after: null, task: null } })
    const id = snapshot.tasks.find(t => t.goal === question).id
    const turn = await callTestExecutor(workspace, { Show: { task: id } })
    assert.equal(turn.observations.filter(o => o.action.tool === 'plugin.read').length, 1)
    await waitForIpc(page, async ({ id, operation }) => {
      const { entries } = await window.__TAURI_INTERNALS__.invoke('diagnostics', { query: { identifier: id } })
      const dispatched = entries.find(e => e.event === 'plugin_dispatch' && e.action === operation)
      return dispatched?.operation_id && entries.some(e => e.event === 'plugin_receipt' && e.operation_id === dispatched.operation_id)
    }, { id, operation: index === 2 ? groups.operation : read.operation })
  }
  assert.deepEqual(count, [2, 3, 2])
  assert.equal(await page.evaluate(() => window.testLeakedReply), false)
  if (output) await page.screenshot({ path: path.join(output, 'qq-inbox-chat.png') })
  await page.getByRole('button', { name: '设置', exact: true }).click()
  const settings = page.getByRole('dialog', { name: '设置', exact: true })
  await settings.getByRole('button', { name: 'QQ 机器人', exact: true }).click()
  const assessment = settings.getByRole('status').filter({ hasText: '最近主动提醒评估' })
  await assessment.filter({ hasText: '已写入桌面通知' }).waitFor()
  assert.ok(!(await assessment.innerText()).includes('authorized-sender'))
  await settings.getByRole('button', { name: '关闭设置', exact: true }).click()
  await page.getByRole('button', { name: '通知与跟进', exact: true }).click()
  const notifications = page.getByRole('dialog', { name: '通知与跟进' })
  await notifications.getByRole('button').filter({ hasText: finding }).click()
  await notifications.waitFor({ state: 'hidden' })
  await page.locator('.model-reply').getByText(new RegExp(finding)).waitFor()
  assert.match(await page.locator('.model-reply').last().innerText(), /QQ 私聊 · authorized-sender/)
  const inbox = await callTestExecutor(workspace, { Inbox: { before: null } })
  const delivered = inbox.filter(item => item.kind === 'finding_published' && item.subject.includes(finding))
  assert.equal(delivered.length, 1)
  assert.equal(delivered[0].read, true)
  await page.getByRole('textbox', { name: '消息' }).fill(followup)
  await page.getByRole('button', { name: '发送消息' }).click()
  await page.locator('.model-reply').getByText(followupReply, { exact: true }).waitFor()
  assert.deepEqual(ownerCalls, { judgment: 1, reply: 1 })
  if (output) await page.screenshot({ path: path.join(output, 'qq-owner-finding.png') })
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ inbox: 'real local plugin and HTTP adapter', turns: 3, verifiedReadReceipts: 3,
    plannerRequests: count, malformedDecisionRepaired: true, controlJsonRendered: false,
    ownerFinding: 'reported once with source and continued in its desktop conversation' }))
} finally {
  await desktop.closeWindow()
  if (worker.exitCode === null && worker.signalCode === null) {
    const done = once(worker, 'exit'); worker.kill(); await done
  }
  server.closeAllConnections()
  await new Promise(resolve => server.close(resolve))
}

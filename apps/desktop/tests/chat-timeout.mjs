import assert from 'node:assert/strict'
import { EventEmitter, once } from 'node:events'
import { createServer } from 'node:http'
import { waitForIpc } from './webview.mjs'

// Exercise the composer with a delayed provider response and durable history.
export async function testChatTimeout(page, reopen, shot) {
  const original = '请准备六月活动的邀请文案'
  const firstQuestion = '初稿需要两个细节。'
  const firstReply = '面向设计志愿者，周五晚上前完成。'
  const addition = '请补充一句，欢迎第一次参与的人。'
  const nextQuestion = '需要在第一段加报名链接吗？'
  const nextReply = '请先保留链接的位置。'
  const completed = '已按周五截止的安排准备邀请文案。'
  const continued = '请确认文案的收件范围'
  const continuedAnswer = '已确认收件范围。'
  const timeoutFirst = '请在活动备忘中记下蓝色雨棚'
  const statusQuestion = '？'
  const timeoutFollowUp = '请再确认备忘是蓝色还是绿色？'
  const timeoutAnswer = '我看到了蓝色雨棚这条备忘。'
  const other = '独立的会话检查'
  const otherAnswer = '这是另一场会话的回复。'
  const model = 'timeout-history-fixture'
  const arrivals = new EventEmitter()
  const calls = []
  let expire
  const delayed = new Promise(resolve => { expire = resolve })
  const server = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') return res.writeHead(404).end()
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const payload = JSON.parse(Buffer.concat(chunks))
    const last = payload.messages.at(-1).content
    const plan = last.startsWith('{') ? JSON.parse(last) : undefined
    calls.push({ plan, messages: payload.messages, last })
    let content
    if (last === timeoutFirst) {
      res.writeHead(504, { 'content-type': 'application/json' })
      return res.end(JSON.stringify({ error: { message: 'Fixture gateway timeout' } }))
    }
    if (last === timeoutFollowUp) content = timeoutAnswer
    else if (last === other) content = otherAnswer
    else if (last === continued) content = continuedAnswer
    else if (plan?.goal === original && !plan.user_replies.some(r => r.state === 'answered')) {
      content = JSON.stringify({ action: 'ask', text: `${firstQuestion}\n\n1. **收件范围**\n2. 截止时间` })
    } else if (plan?.goal === original) {
      arrivals.emit('resumed')
      await delayed
      res.writeHead(504, { 'content-type': 'application/json' })
      return res.end(JSON.stringify({ error: { message: 'Fixture gateway timeout' } }))
    } else if (plan?.goal === `${original}\n\n${addition}`) {
      content = JSON.stringify(plan.user_replies.some(r => r.reply === nextReply)
        ? { action: 'answer', text: completed } : { action: 'ask', text: nextQuestion })
    } else return res.writeHead(422).end()
    res.writeHead(200, { 'content-type': 'application/json' })
    res.end(JSON.stringify({ choices: [{ message: { content } }] }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')

  const button = name => page.getByRole('button', { name, exact: true })
  const composer = () => page.getByRole('textbox', { name: '消息', exact: true })
  const send = async text => { await composer().fill(text); await composer().press('Enter') }
  const thread = () => page.locator('.chat-thread')
  const roomRow = name => page.getByRole('navigation', { name: '最近对话' }).locator('button.history')
    .filter({ has: page.getByText(name, { exact: true }) })
  const selected = () => page.evaluate(async () => {
    const { workspace } = await window.__TAURI_INTERNALS__.invoke('connect')
    return localStorage.getItem('selected:' + workspace)
  })
  const showTask = task => page.evaluate(id => window.__TAURI_INTERNALS__.invoke('request', {
    command: { Show: { task: id } },
  }), task)
  async function checkTranscript(markers) {
    await thread().getByText(nextQuestion, { exact: true }).waitFor()
    await thread().locator('.clarification strong').filter({ hasText: '收件范围' }).waitFor()
    assert.deepEqual(await thread().locator('.clarification ol li').allTextContents(), ['收件范围', '截止时间'])
    assert.deepEqual(await thread().locator('.exchange > .user-message .bubble, .clarification > p:first-child').allTextContents(), markers)
    assert.equal(await roomRow(original).count(), 1)
    assert.equal(await roomRow(addition).count(), 0)
    await page.getByRole('heading', { level: 1, name: original, exact: true }).waitFor()
  }

  try {
    const status = await page.evaluate(({ base, model }) => window.__TAURI_INTERNALS__.invoke('integration', { command: {
      action: 'save_model', id: null, name: '超时会话测试', base_url: base, api_key: null, models: [model],
    } }), { base: `http://127.0.0.1:${server.address().port}/v1`, model })
    await button('设置').click()
    await button('编辑 超时会话测试').waitFor()
    await button('关闭设置').click()
    await button('新对话').click()
    await page.getByRole('button', { name: /^切换模型/ }).click()
    await page.getByRole('option', { name: model, exact: true }).click()
    await send(other)
    await thread().getByText(otherAnswer, { exact: true }).waitFor()
    const profile = status.models.find(item => item.models.includes(model)).id
    const {task} = await page.evaluate(({ profile, model, original }) => window.__TAURI_INTERNALS__.invoke('request', {
      command: { Chat: { command_id: crypto.randomUUID(), conversation: crypto.randomUUID(),
        profile, model, text: original, coordinated: true } },
    }), { profile, model, original })
    await roomRow(original).click()
    await thread().getByText(firstQuestion, { exact: true }).waitFor()
    assert.equal(await selected(), task)
    const resumed = once(arrivals, 'resumed', { signal: AbortSignal.timeout(15000) })
    await send(firstReply)
    await resumed
    await button('停止回复').waitFor()
    await send(addition)
    const markers = [original, firstQuestion, firstReply, addition, nextQuestion]
    await checkTranscript(markers)
    const revisedRequest = calls.find(call => call.plan?.goal === `${original}\n\n${addition}`).plan
    assert.ok(revisedRequest.user_replies.some(r => r.version === 1 && r.state === 'answered' && r.reply === firstReply),
      'the original user reply reached the revised planner')
    assert.equal(await selected(), task)
    expire()
    await waitForIpc(page, async id => {
      const log = await window.__TAURI_INTERNALS__.invoke('diagnostics', { query: { domain: 'model', identifier: id } })
      return log.entries.some(entry => entry.http_status === 504)
    }, task)
    const priorReceipt = thread().getByRole('region', { name: '第 1 版模型规划回执' })
    await priorReceipt.getByText(/HTTP 504（网关超时）/).waitFor()
    const { operation } = (await showTask(task)).pending_receipts.find(p => p.version === 1 && p.action.tool === 'model.plan')
    await priorReceipt.getByRole('button', { name: '查看调用记录', exact: true }).click()
    const settings = page.getByRole('dialog', { name: '设置', exact: true })
    const logs = settings.getByRole('list', { name: '诊断记录' }).getByRole('listitem')
    await logs.filter({ hasText: 'HTTP 504' }).waitFor()
    assert.equal(await settings.getByRole('searchbox', { name: '关联编号' }).inputValue(), operation)
    assert.equal(await settings.getByLabel('日志来源').inputValue(), 'model')
    assert.ok((await logs.allTextContents()).every(row => row.includes(operation)))
    await settings.getByRole('button', { name: '关闭设置' }).click()
    await checkTranscript(markers)
    assert.equal(await selected(), task)
    assert.equal(calls.length, 4)
    await roomRow(other).click()
    await thread().getByText(otherAnswer, { exact: true }).waitFor()
    assert.equal(await thread().getByText(firstReply, { exact: true }).count(), 0)
    await roomRow(original).click()
    await checkTranscript(markers)
    await page.reload()
    await checkTranscript(markers)
    page = await reopen()
    await checkTranscript(markers)
    assert.equal(await selected(), task)
    assert.equal(calls.filter(call => call.plan?.goal === original).length, 2)
    assert.equal(calls.length, 4)
    await shot(page, 'chat-timeout-history')

    await send(nextReply)
    await thread().getByText(completed, { exact: true }).waitFor()
    await page.locator('main .task-state.state-completed').waitFor()
    await send(continued)
    await thread().getByText(continuedAnswer, { exact: true }).waitFor()
    await checkTranscript([...markers, nextReply, continued])
    assert.equal(await page.locator('.chat-thread .exchange').count(), 2)
    assert.notEqual(await selected(), task)

    await button('新对话').click()
    await send(timeoutFirst)
    await thread().getByRole('heading', { name: '模型回复的结果待核实' }).waitFor()
    const held = await showTask(await selected())
    assert.equal(held.state, 'waiting')
    assert.equal(held.pending_receipts.length, 1)
    assert.equal(await composer().inputValue(), '', 'an unverified HTTP outcome stays in the conversation')
    const beforeStatus = calls.length
    await send(statusQuestion)
    await thread().getByRole('status', { name: '任务状态回复' }).filter({ hasText: '模型回复结果待核实' }).waitFor()
    assert.equal(await selected(), held.id)
    assert.equal((await showTask(held.id)).version, held.version)
    assert.equal(calls.length, beforeStatus)
    await send(timeoutFollowUp)
    await thread().getByText(timeoutAnswer, { exact: true }).waitFor()
    const next = await showTask(await selected())
    assert.notEqual(next.id, held.id)
    assert.equal(next.context.conversation, held.context.conversation)
    assert.deepEqual((await showTask(held.id)).pending_receipts, held.pending_receipts)
    assert.equal(calls.filter(call => call.last === timeoutFirst).length, 1)
    const followUp = calls.find(call => call.last === timeoutFollowUp)
    assert.deepEqual(followUp.messages.filter(message => message.role !== 'system'), [
      { role: 'user', content: timeoutFirst }, { role: 'user', content: timeoutFollowUp },
    ])
    await thread().getByRole('button', { name: '打开待处理任务', exact: true }).click()
    await thread().getByRole('heading', { name: '模型回复的结果待核实' }).waitFor()
    assert.equal(await selected(), held.id)
    await button('返回最新消息').click()
    await thread().getByText(timeoutAnswer, { exact: true }).waitFor()
    await page.reload()
    await thread().getByText(timeoutAnswer, { exact: true }).waitFor()
    assert.deepEqual(await thread().locator('.user-message .bubble').allTextContents(), [timeoutFirst, statusQuestion, timeoutFollowUp])
    assert.equal(await roomRow(timeoutFirst).count(), 1)
    assert.equal(await roomRow(timeoutFollowUp).count(), 0)
    console.log(JSON.stringify({ chatTimeout: 'late HTTP 504 after steering', sameTaskThroughRevision: true,
      rendering: 'ordered Markdown questions and user replies', persistedAcrossExecutorRestart: true,
      continuedAfterTimeout: 'same room, original receipt preserved, one new model request', callRecord: 'read-only filter by operation' }))
    return page
  } finally {
    expire()
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

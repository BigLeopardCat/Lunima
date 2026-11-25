import assert from 'node:assert/strict'
import { EventEmitter, once } from 'node:events'
import { writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { setTimeout as sleep } from 'node:timers/promises'
import { waitForIpc, callTestExecutor } from './webview.mjs'

export async function testParallel(page, workspace, closeWindow, launch, shot) {
  const button = name => page.getByRole('button', {name, exact:true})
  const input = () => page.getByRole('textbox', {name:'消息'})
  const selected = () => page.evaluate(async () => {
    const {workspace} = await window.__TAURI_INTERNALS__.invoke('connect')
    return localStorage.getItem('selected:' + workspace)
  })
  const first = '比较两份方案'
  const second = '请单独复核交付日期'
  const followUp = '窗口关闭期间的跟进'
  const partial = '交付日期已'
  const done = '交付日期已复核。'
  const arrived = new EventEmitter()
  const calls = new Map()
  const server = createServer(async (req, res) => {
    if (req.url !== '/v1/chat/completions' || req.method !== 'POST') return res.writeHead(404).end()
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const payload = JSON.parse(Buffer.concat(chunks))
    assert.equal(payload.model, 'parallel-api')
    const input = payload.messages.at(-1).content
    const text = input.startsWith('{') ? JSON.parse(input).goal : input
    let release
    const gate = new Promise(resolve => { release = resolve })
    let startStream
    const partialGate = new Promise(resolve => { startStream = resolve })
    const call = {start:performance.now(), end:null, release, startStream}
    calls.set(text, call)
    arrived.emit(text)
    if (text === second) {
      assert.equal(payload.stream, true)
      assert.ok(payload.tools?.length, 'the planner has its decision tool')
      const delta = content => 'data: ' + JSON.stringify({ choices: [{ delta: { content } }] }) + '\n\n'
      const prefix = '{"action":"answer","text":"' + partial
      res.writeHead(200, { 'content-type': 'text/event-stream' })
      res.flushHeaders()
      await partialGate
      res.write(delta(prefix))
      await gate
      call.end = performance.now()
      res.end(delta(done.slice(partial.length) + '"}') + 'data: [DONE]\n\n')
      return
    }
    if (text === first) await gate
    call.end = performance.now()
    res.setHeader('content-type', 'application/json')
    res.end(JSON.stringify({choices:[{message:{content:text === first ? '已取消的迟到回复' : '到期后发起的 API 回复'}}]}))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    const profile = await page.evaluate(async base => {
      const status = await window.__TAURI_INTERNALS__.invoke('integration', {command:{
        action:'save_model', id:null, name:'并行协议验收', base_url:base, api_key:null, models:['parallel-api'],
      }})
      return status.models.find(p => p.models.includes('parallel-api')).id
    }, 'http://127.0.0.1:' + server.address().port + '/v1')
    await button('新对话').click()
    await button('设置').click()
    await button('编辑 并行协议验收').waitFor()
    await button('关闭设置').click()
    await page.getByRole('button', {name:/^切换模型/}).click()
    await page.getByRole('option', {name:'parallel-api',exact:true}).click()
    async function start(text) {
      const incoming = once(arrived, text, {signal:AbortSignal.timeout(15000)})
      await input().fill(text)
      await button('发送消息').click()
      await incoming
      await button('停止回复').waitFor()
      return selected()
    }
    const cancelled = await start(first)
    const incoming = once(arrived, second, {signal:AbortSignal.timeout(15000)})
    const {task: sibling} = await callTestExecutor(workspace, {Chat:{
      command_id:crypto.randomUUID(), conversation:crypto.randomUUID(), profile, model:'parallel-api',
      text:second, coordinated:true,
    }})
    await incoming
    await button(second).click()
    await button('停止回复').waitFor()
    assert.notEqual(cancelled, sibling)
    assert.equal(calls.get(first).end, null)
    assert.equal(calls.get(second).end, null)
    await button(first).click()
    await button('停止回复').waitFor()
    const waiting = page.getByRole('status', { name: '等待模型回复', exact: true })
    await waiting.waitFor()
    assert.equal(await waiting.innerText(), '')
    assert.equal(await waiting.locator('i').count(), 3)
    await page.locator('.composer input[type=file]').setInputFiles({ name: '状态草稿.png', mimeType: 'image/png',
      buffer: Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC', 'base64') })
    const draft = page.getByRole('list', { name: '待发送附件' }).getByText('状态草稿.png', { exact: true })
    await draft.waitFor()
    const startStatus = performance.now()
    const questions = ['?', '进度怎么样？']
    for (const [index, question] of questions.entries()) {
      await input().fill(question)
      await input().press('Enter')
      await page.getByRole('status', { name: '任务状态回复' }).nth(index).filter({ hasText: '模型回复请求已发出' }).waitFor({ timeout: 5000 })
    }
    const statusMs = Math.round(performance.now() - startStatus)
    assert.deepEqual(await page.locator('.task-status-exchange .bubble').allTextContents(), questions)
    await draft.waitFor()
    await button('移除 状态草稿.png').click()
    assert.equal((await callTestExecutor(workspace, { Show: { task: cancelled } })).version, 1)
    assert.equal(await selected(), cancelled)
    assert.equal(calls.size, 2)
    assert.equal(calls.get(first).end, null)
    assert.equal(calls.get(second).end, null)

    await button(second).click()
    await waiting.waitFor()
    calls.get(second).startStream()
    await page.getByText(partial, { exact: true }).waitFor()
    assert.equal(await waiting.count(), 0)
    assert.equal(await page.getByText(done, { exact: true }).count(), 0)
    assert.equal(calls.get(second).end, null)
    assert.equal((await callTestExecutor(workspace, { Show: { task: sibling } })).state, 'running')
    await button(first).click()
    await button('停止回复').waitFor()
    await input().fill('请停止当前任务。')
    const startCancel = performance.now()
    await input().press('Enter')
    await page.locator('.task-state').filter({hasText:'已取消'}).waitFor()
    const cancelMs = Math.round(performance.now() - startCancel)
    await shot(page, 'cancelled-during-overlap')
    calls.get(second).release()
    await button(second).click()
    await page.getByText(done, {exact:true}).waitFor()
    calls.get(first).release()
    await waitForIpc(page, async task => {
      const events = await window.__TAURI_INTERNALS__.invoke('request', {command:{Events:{task,after:0}}})
      return events.some(e => e.kind === 'observed')
    }, cancelled)
    const abandoned = await callTestExecutor(workspace, {Show:{task:cancelled}})
    assert.equal(abandoned.state, 'cancelled')
    assert.equal(abandoned.artifact, null)
    assert.equal((await callTestExecutor(workspace, {Show:{task:sibling}})).artifact, done)
    const overlapMs = Math.round(Math.min(calls.get(first).end, calls.get(second).end) - Math.max(calls.get(first).start, calls.get(second).start))
    assert.ok(overlapMs > 0)
    const results = {workspace, transport:'HTTP loopback', overlapMs, cancelMs, statusMs, cancelled, sibling,
      fullSlotsStatusQueries: questions.length, plannerTextVisibleBeforeCompletion: true}
    if (process.env.LUNIMA_PARALLEL_REPORT) await writeFile(process.env.LUNIMA_PARALLEL_REPORT, JSON.stringify(results, null, 2))
    console.log(JSON.stringify(results))
    await button('通知与跟进').click()
    const background = page.getByLabel('后台显示 Windows 通知')
    await background.check()
    await page.waitForFunction(() => window.__TAURI_INTERNALS__.invoke('notification_settings'))
    await background.uncheck()
    await waitForIpc(page, async () => !await window.__TAURI_INTERNALS__.invoke('notification_settings'))
    await button('关闭通知').click()
    await callTestExecutor(workspace, {ScheduleFollowUp:{id:crypto.randomUUID(), due_at_ms:Date.now()+1500, profile, model:'parallel-api', text:followUp}})
    await closeWindow()
    const deadline = Date.now()+15000
    let notification
    while (Date.now() < deadline) {
      notification = (await callTestExecutor(workspace, {Inbox:{before:null}})).find(n => n.subject === followUp)
      if (notification && calls.get(followUp)?.end) break
      await sleep(75)
    }
    assert.ok(notification && !notification.read && calls.get(followUp)?.end)
    page = await launch()
    await button('通知与跟进').click()
    await page.getByRole('button', {name:new RegExp('Lunima 主动跟进.*' + followUp)}).click()
    await page.getByText('到期后发起的 API 回复', {exact:true}).waitFor()
    console.log(JSON.stringify({closedWindowFollowUp:'API replied while closed; opened from inbox'}))
  } finally {
    for (const call of calls.values()) { call.startStream(); call.release() }
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

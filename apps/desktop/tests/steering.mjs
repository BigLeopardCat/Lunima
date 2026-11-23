import assert from 'node:assert/strict'
import { EventEmitter, once } from 'node:events'
import { createServer } from 'node:http'

export async function testSteering(page, shot) {
  const original = '请整理本轮范围。'
  const append = '再补充一点，把截止日放在首行，并解释「取消当前任务」这个词。'
  const appendedAnswer = '已按原范围整理，并把截止日放在首行。'
  const toReplace = '请产出待替换的结果。'
  const replacement = '改为只给我待办列表。'
  const replacedAnswer = '已按新目标给出待办列表。'
  const abandonedDraft = '这是原任务运行时写下的草稿。'
  const arrivals = new EventEmitter()
  const calls = []
  const gates = new Map()
  let firstReleased = false
  let replaceReleased = false
  const server = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') { res.writeHead(404).end(); return }
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const payload = JSON.parse(Buffer.concat(chunks))
    const text = payload.messages.at(-1).content
    if (typeof text !== 'string') { res.writeHead(422).end(); return }
    calls.push(text)
    let answer
    if (text === original || text === toReplace) {
      const held = new Promise(resolve => { gates.set(text, resolve) })
      arrivals.emit(text)
      await held
      answer = '旧版答复不应交付。'
    } else if (text.includes(append)) answer = appendedAnswer
    else if (text === replacement) {
      const held = new Promise(resolve => { gates.set(replacement, resolve) })
      arrivals.emit(replacement)
      await held
      answer = replacedAnswer
    }
    else answer = '意外的模型请求。'
    res.setHeader('content-type', 'application/json')
    res.end(JSON.stringify({ choices: [{ message: { content: answer } }] }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const arrived = text => once(arrivals, text, { signal: AbortSignal.timeout(15000) })
  const button = name => page.getByRole('button', { name, exact: true })
  const input = page.getByRole('textbox', { name: '消息' })
  const exchange = page.locator('.exchange')
  const ipc = command => page.evaluate(cmd => window.__TAURI_INTERNALS__.invoke('request', { command: cmd }), command)
  const selected = () => page.evaluate(async () => {
    const workspace = await window.__TAURI_INTERNALS__.invoke('connect')
    return localStorage.getItem('selected:' + workspace.workspace)
  })

  try {
    assert.equal(await page.evaluate(async () => (await window.__TAURI_INTERNALS__.invoke('connect')).supports_steering), true)
    await page.evaluate(base => window.__TAURI_INTERNALS__.invoke('integration', { command: {
      action: 'save_model', id: null, name: '指令测试服务', base_url: base, api_key: null, models: ['steering-fixture'],
    } }), `http://127.0.0.1:${server.address().port}/v1`)
    await button('设置').click()
    await button('编辑 指令测试服务').waitFor()
    await button('关闭设置').click()
    await button('新对话').click()
    await page.getByRole('button', { name: /^切换模型/ }).click()
    await page.getByRole('option', { name: 'steering-fixture', exact: true }).click()

    const firstCall = arrived(original)
    await input.fill(original)
    await button('发送消息').click()
    await firstCall
    const task = await selected()
    await button('停止回复').waitFor()
    assert.equal(await button('追加指令').count(), 0)
    assert.equal(await button('调整目标').count(), 0)
    assert.ok(await button('停止回复').isEnabled())
    await input.fill('请优先处理这项任务。'); await input.press('Enter')
    await page.getByRole('status').filter({hasText:'本轮将优先处理'}).waitFor()
    assert.equal((await ipc({Show:{task}})).urgent, true)
    await input.fill('恢复普通优先级'); await input.press('Enter')
    await page.getByRole('status').filter({hasText:'本轮已恢复普通优先级'}).waitFor()
    assert.equal((await ipc({Show:{task}})).urgent, false)
    await page.locator('.composer input[type=file]').setInputFiles({ name: '稍后发送.txt', mimeType: 'text/plain', buffer: Buffer.from('保留在草稿中') })
    await page.getByText('本轮变更只发送文字，附件留在草稿中。', { exact: true }).waitFor()
    await input.fill(append)
    await input.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
    assert.equal((await ipc({ Show: { task } })).version, 1)
    await input.press('Enter')
    await page.getByRole('status').filter({ hasText: '已追加指令 · 第 2 版 · 接收时有 1 项在途动作待回执' }).waitFor()
    await page.getByText(appendedAnswer, { exact: true }).waitFor()
    assert.equal(firstReleased, false)
    assert.equal(await selected(), task)
    assert.equal(await exchange.count(), 1)
    assert.equal((await ipc({ Show: { task } })).version, 2)
    assert.ok(calls[1].includes(original) && calls[1].includes(append))
    assert.equal(await exchange.first().locator('.bubble').first().innerText(), original)
    await page.getByRole('list', { name: '待发送附件' }).getByText('稍后发送.txt').waitFor()
    await shot(page, 'steering-append')
    firstReleased = true
    gates.get(original)()
    await button('移除 稍后发送.txt').click()

    const replaceCall = arrived(toReplace)
    await input.fill(toReplace)
    await button('发送消息').click()
    await replaceCall
    const replacementTask = await selected()
    await button('停止回复').waitFor()
    const newGoalReachedModel = arrived(replacement)
    await input.fill(replacement)
    await input.press('Enter')
    await newGoalReachedModel
    await page.getByRole('status').filter({ hasText: '已采用新目标 · 第 2 版 · 接收时有 1 项在途动作待回执' }).waitFor()
    await input.fill(abandonedDraft)
    gates.get(replacement)()
    await page.getByText(replacedAnswer, { exact: true }).waitFor()
    assert.equal(replaceReleased, false)
    assert.equal(await selected(), replacementTask)
    assert.equal(await exchange.count(), 2)
    assert.equal((await ipc({ Show: { task: replacementTask } })).version, 2)
    assert.deepEqual(calls.at(-1), replacement)
    await page.getByRole('status').filter({hasText:'原任务状态已变化'}).waitFor()
    assert.ok(await button('发送消息').isEnabled())
    await input.press('Enter')
    await page.getByRole('alert').filter({hasText:'再次发送将作为新的对话消息'}).waitFor()
    assert.equal(calls.length, 4)
    assert.equal(await input.inputValue(), abandonedDraft)
    await input.fill(abandonedDraft + '（给当前对话）')
    assert.ok(await button('发送消息').isEnabled())
    await input.fill('')
    replaceReleased = true
    gates.get(toReplace)()
    assert.equal((await ipc({ Show: { task: replacementTask } })).artifact, replacedAnswer)
    await page.reload()
    await page.getByText(replacedAnswer, { exact: true }).waitFor()
    assert.deepEqual(await page.locator('.steering-message .bubble').allTextContents(), [append, replacement])
    assert.equal(await page.getByText('旧版答复不应交付。', { exact: true }).count(), 0)
    console.log(JSON.stringify({ inFlightSteering: 'append and replace', sameTask: true, overlappingModelRequests: true, expiredDraft: 'explicitly redirected' }))
  } finally {
    for (const release of gates.values()) release()
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

import assert from 'node:assert/strict'
import { EventEmitter, once } from 'node:events'
import { createServer as httpServer } from 'node:http'
import { createServer as tcpServer } from 'node:net'

export async function testChatUndelivered(page) {
  const planned = '请规划周五的试听活动'
  const followUp = '帮我筛选两首开场歌曲'
  const newer = '这段新草稿还在编辑'
  const rejected = '请整理入场时间'
  const refused = '请确认彩排时间'
  const resumed = '彩排时间已确认。'
  const plannerGoal = '请安排另一次试听活动。'
  const answer = '已拟好试听活动方案。'
  const tlsModel = 'undelivered-tls-fixture'
  const httpModel = 'undelivered-http-fixture'
  const arrivals = new EventEmitter()
  const sockets = new Set()
  const calls = []
  let handshakes = 0
  const tls = tcpServer(socket => {
    sockets.add(socket)
    socket.on('error', () => {})
    socket.once('close', () => sockets.delete(socket))
    let hello = Buffer.alloc(0)
    const acceptClientHello = bytes => {
      hello = Buffer.concat([hello, bytes])
      if (hello.length < 5 || hello.length < 5 + hello.readUInt16BE(3)) return
      socket.off('data', acceptClientHello)
      assert.equal(hello[0], 22, 'the failed connection only reaches a TLS ClientHello')
      handshakes += 1
      arrivals.emit('handshake', () => socket.end(Buffer.from([21, 3, 3, 0, 2, 2, 40])))
    }
    socket.on('data', acceptClientHello)
  })
  const http = httpServer(async (req, res) => {
    const chunks = []
    for await (const data of req) chunks.push(data)
    const call = JSON.parse(Buffer.concat(chunks))
    calls.push(call)
    if (call.messages.at(-1).content === rejected) {
      res.writeHead(400, { 'content-type': 'application/json' })
      return res.end(JSON.stringify({ error: { message: 'fixture refusal' } }))
    }
    res.writeHead(200, { 'content-type': 'application/json' })
    const content = call.messages.at(-1).content === refused ? resumed : answer
    res.end(JSON.stringify({ choices: [{ message: { content } }] }))
  })
  await Promise.all([tls, http].map(server => {
    server.listen(0, '127.0.0.1')
    return once(server, 'listening')
  }))

  const button = name => page.getByRole('button', { name, exact: true })
  const composer = page.getByRole('textbox', { name: '消息', exact: true })
  const thread = page.locator('.chat-thread')
  const inputIs = value => page.waitForFunction(expected => document.querySelector('textarea[aria-label="消息"]')?.value === expected, value)
  const save = (scheme, server, model) => page.evaluate(({ base, model }) => window.__TAURI_INTERNALS__.invoke('integration', {
    command: { action: 'save_model', id: null, name: model, base_url: base, api_key: null, models: [model] },
  }), { base: scheme + '://127.0.0.1:' + server.address().port + '/v1', model })
  const chooseModel = async model => {
    await page.getByRole('button', { name: /^切换模型/ }).click()
    await page.getByRole('option', { name: model, exact: true }).click()
  }
  const submit = async text => { await composer.fill(text); await composer.press('Enter') }
  const nextHandshake = () => once(arrivals, 'handshake', { signal: AbortSignal.timeout(15000) })
  try {
    const tlsStatus = await save('https', tls, tlsModel)
    const tlsProfile = tlsStatus.models.find(item => item.models.includes(tlsModel)).id
    await save('http', http, httpModel)
    await button('新对话').click()
    await button('设置').click()
    await button('编辑 ' + tlsModel).waitFor()
    await button('关闭设置').click()
    await chooseModel(tlsModel)

    const first = nextHandshake()
    await submit(planned)
    const [failFirst] = await first
    await thread.locator('.user-message').getByText(planned, { exact: true }).waitFor()
    failFirst()
    await thread.getByText('消息未送达模型', { exact: true }).waitFor()
    await thread.getByText(/model\.reply failed: 与模型 API 的 TLS 握手失败/).waitFor()
    await inputIs(planned)
    assert.equal(await thread.locator('.user-message .bubble').count(), 0)
    assert.equal(handshakes, 1)
    await chooseModel(httpModel)
    assert.equal(calls.length, 0)
    await composer.press('Enter')
    await thread.getByText(answer, { exact: true }).waitFor()
    assert.deepEqual(await thread.locator('.user-message .bubble').allTextContents(), [planned])
    assert.equal(calls.length, 1)
    const outbound = calls[0].messages.filter(message => message.role === 'user')
    assert.equal(outbound.length, 1)
    assert.equal(outbound[0].content, planned)

    await chooseModel(tlsModel)
    await page.locator('.composer input[type=file]').setInputFiles({
      name: 'fixture.txt', mimeType: 'text/plain', buffer: Buffer.from('isolated attachment fixture'),
    })
    const second = nextHandshake()
    await submit(followUp)
    const [failSecond] = await second
    await thread.getByText(followUp, { exact: true }).waitFor()
    await composer.fill(newer)
    failSecond()
    await thread.locator('.user-message').getByText(followUp, {exact:true}).waitFor({state:'hidden'})
    await thread.getByText(/model\.reply failed: 与模型 API 的 TLS 握手失败/).last().waitFor()
    assert.equal(await composer.inputValue(), newer)
    assert.deepEqual(await thread.locator('.user-message .bubble').allTextContents(), [planned])
    assert.equal(await button('恢复未送达的草稿').count(), 0)
    await composer.fill('')
    await button('恢复未送达的草稿').last().click()
    await inputIs(followUp)
    await page.getByRole('list', { name: '待发送附件' }).getByText('fixture.txt').waitFor()
    assert.equal(handshakes, 2)
    assert.equal(calls.length, 1)
    await page.reload()
    await thread.getByText(answer, { exact: true }).waitFor()
    await button('恢复未送达的草稿').last().click()
    await inputIs(followUp)
    await page.getByText('已恢复文字。发送前请重新添加原附件。', { exact: true }).waitFor()
    assert.equal(calls.length, 1)
    await chooseModel(httpModel)
    await submit(rejected)
    await thread.getByText(/model\.reply failed: 模型服务返回 HTTP 400/).waitFor()
    await inputIs('')
    const copy = button('复制到输入框')
    await copy.waitFor()
    await composer.fill(newer)
    await copy.waitFor({ state: 'hidden' })
    assert.equal(await composer.inputValue(), newer)
    await composer.fill('')
    await copy.click()
    await inputIs(rejected)
    assert.deepEqual(await thread.locator('.user-message .bubble').allTextContents(), [planned, rejected])
    assert.equal(calls.length, 2)

    const port = http.address().port
    http.closeAllConnections()
    await new Promise(resolve => http.close(resolve))
    await submit(refused)
    await thread.getByText(/model\.reply failed: 无法连接模型 API/).waitFor()
    await inputIs(refused)
    http.listen(port, '127.0.0.1')
    await once(http, 'listening')
    assert.equal(calls.length, 2)
    await composer.press('Enter')
    await thread.getByText(resumed, { exact: true }).waitFor()
    assert.equal(calls.length, 3)
    assert.equal(calls.at(-1).messages.filter(message => message.role === 'user' && message.content === refused).length, 1)

    const plannerHandshake = nextHandshake()
    await page.evaluate(({ tlsProfile, tlsModel, plannerGoal }) => window.__TAURI_INTERNALS__.invoke('request', {
      command: { Chat: { command_id: crypto.randomUUID(), conversation: crypto.randomUUID(),
        profile: tlsProfile, model: tlsModel, text: plannerGoal, coordinated: true } },
    }), { tlsProfile, tlsModel, plannerGoal })
    const [failPlanner] = await plannerHandshake
    await page.getByRole('navigation', { name: '最近对话' }).getByRole('button', { name: plannerGoal, exact: true }).click()
    failPlanner()
    await thread.getByText(/model\.plan failed: 与模型 API 的 TLS 握手失败/).waitFor()
    await button('恢复未送达的草稿').click()
    await inputIs(plannerGoal)
    assert.equal(handshakes, 3)
    console.log(JSON.stringify({ chatUndelivered: 'first TLS failure restores an editable draft',
      sentByExplicitAction: true, newerDraftPreserved: true, attachmentRestored: true,
      persistedFailureEvidence: true, duplicateModelHistory: false, rejectedHistoryManuallyCopied: true,
      plannerFailureRecoverable: true }))
  } finally {
    for (const socket of sockets) socket.destroy()
    http.closeAllConnections()
    await Promise.all([tls, http].map(server => new Promise(resolve => server.close(resolve))))
  }
}

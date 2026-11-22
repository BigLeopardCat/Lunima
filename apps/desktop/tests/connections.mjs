import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import path from 'node:path'

export async function testConnections(initialPage, workspace, reopen) {
  let page = initialPage
  const button = name => page.getByRole('button', { name, exact: true })
  const field = name => page.getByLabel(name, { exact: true })
  const calls = []
  const modelKey = 'fixture-model-only-5d7d'
  const qqKey = 'fixture-qq-only-37a0'
  const gmailKey = 'fixture-gmail-only-e439'
  const models = ['fixture-alpha', 'fixture-beta', 'fixture-denied', 'fixture-interrupted']
  let discoveries = 0
  const server = createServer(async (req, res) => {
    res.setHeader('content-type', 'application/json')
    if (req.headers.authorization !== 'Bearer ' + modelKey) { res.writeHead(403).end('{}'); return }
    if (req.method === 'GET' && req.url === '/v1/models') {
      discoveries++
      res.end(JSON.stringify({ data: models.map(id => ({ id })) })); return
    }
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') { res.writeHead(404).end('{}'); return }
    let body = ''
    for await (const chunk of req) body += chunk
    const payload = JSON.parse(body)
    calls.push(payload)
    if (payload.model === 'fixture-denied') { res.writeHead(401).end('{}'); return }
    if (payload.model === 'fixture-interrupted') { res.destroy(); return }
    res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '回执 ' + payload.model + ' ' + calls.length } }] }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    await button('新对话').click()
    await field('对话模型').selectOption('configure')
    await field('服务名称').fill('本机协议测试')
    await field('API 基础地址').fill('http://127.0.0.1:' + server.address().port + '/v1')
    await field('API Key').fill(modelKey)
    await button('保存模型服务').click()
    await button('获取模型列表').click()
    await page.getByText('已获取 4 个模型。保存后即可在对话中选择。').waitFor()
    assert.equal(await field('模型 ID').inputValue(), models.join('\n'))
    assert.equal(discoveries, 1)
    await button('保存模型服务').click()
    await page.getByText('模型服务已保存。').waitFor()
    assert.equal(await field('API Key').inputValue(), '')
    await button('QQ 机器人').click()
    await field('AppID').fill('100000042')
    await field('AppSecret').fill(qqKey)
    await button('保存 QQ 配置').click()
    await page.getByText('QQ 配置已保存。').waitFor()
    assert.equal(await field('AppSecret').inputValue(), '')
    assert.equal(await button('开始私聊测试').isDisabled(), true)
    await button('Gmail').click()
    await field('OAuth 客户端 JSON').setInputFiles({ name: 'desktop-client.json', mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({ installed: { client_id: 'fixture.apps.googleusercontent.com', client_secret: gmailKey } })) })
    await field('邮箱权限').selectOption('manage')
    await field('允许核对后代发邮件').check()
    await button('保存 Gmail 配置').click()
    await page.getByText('待授权', { exact: true }).waitFor()
    await button('关闭连接设置').click()
    const picker = () => field('对话模型')
    const send = async text => { await field('消息').fill(text); await button('发送消息').click() }
    await picker().selectOption({ label: models[0] })
    await send('记下本次会话的测试代号')
    await page.getByText('回执 fixture-alpha 1', { exact: true }).waitFor()
    await picker().selectOption({ label: models[1] })
    await send('沿用刚才的代号')
    await page.getByText('回执 fixture-beta 2', { exact: true }).waitFor()
    assert.deepEqual(calls[0], { model:models[0], stream:false, messages:[{role:'user',content:'记下本次会话的测试代号'}] })
    assert.deepEqual(calls[1].messages, [...calls[0].messages, {role:'assistant',content:'回执 fixture-alpha 1'}, {role:'user',content:'沿用刚才的代号'}])
    assert.equal(calls[1].model, models[1])
    assert.equal(await page.locator('nav .history').filter({ hasText: '记下本次会话的测试代号' }).count(), 1)
    page = await reopen()
    await page.getByText('回执 fixture-beta 2', { exact: true }).waitFor()
    assert.deepEqual(JSON.parse(await picker().inputValue()).at(-1), models[1])
    await button('连接设置').click()
    await field('API Key').waitFor()
    assert.equal(await field('API Key').inputValue(), '')
    await button('QQ 机器人').click()
    assert.equal(await field('AppID').inputValue(), '100000042')
    await button('移除本机连接').click()
    await page.getByText('未配置', { exact: true }).waitFor()
    await button('Gmail').click()
    assert.equal(await field('邮箱权限').inputValue(), 'manage')
    assert.equal(await field('允许核对后代发邮件').isChecked(), true)
    await button('关闭连接设置').click()
    await button('新对话').click()
    await send('这是另一场会话')
    await page.getByText('回执 fixture-beta 3', { exact: true }).waitFor()
    assert.deepEqual(calls[2].messages, [{role:'user',content:'这是另一场会话'}])
    await picker().selectOption({ label: models[2] })
    await send('检查明确拒绝')
    await page.locator('.task-state').filter({hasText:'执行失败'}).waitFor()
    assert.match(await page.locator('.model-reply').last().innerText(), /401/)
    await picker().selectOption({ label: models[3] })
    await send('检查回执不确定')
    await button('核对原操作').click()
    await button('取消本轮').click()
    await page.locator('.task-state').filter({hasText:'已取消'}).waitFor()
    assert.deepEqual(calls.map(c => c.model), [models[0], models[1], models[1], models[2], models[3]])
    assert.equal(calls[4].messages.some(m => m.content === '检查明确拒绝'), false)
    const status = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('integration', { command:{action:'status'} }))
    const vault = await readFile(path.join(workspace, 'connections.sqlite'))
    for (const secret of [modelKey, gmailKey, qqKey]) {
      assert.equal(vault.includes(Buffer.from(secret)), false)
      assert.equal(JSON.stringify(status).includes(secret), false)
    }
    await picker().selectOption('fixed')
    console.log(JSON.stringify({ modelRequests: calls.length, modelSwitch: 'alpha to beta', history: 'restored and isolated',
      uncertainRequest: 'no replay', qq: 'save and disconnect', gmail: 'configuration ready for OAuth', credentials: 'encrypted' }))
    return page
  } finally {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

export async function checkSettingsLayout(page) {
  const panel = page.getByRole('dialog', { name: '设置', exact: true })
  const original = await panel.elementHandle()
  const geometry = async () => Promise.all([panel, page.locator('.settings-sidebar'), page.getByRole('button', { name: '关闭设置' }), page.locator('.settings-scroll')].map(el => el.boundingBox()))
  const before = await geometry()
  for (const name of ['智能体', 'QQ 机器人', 'Gmail', '模型服务']) {
    await panel.getByRole('button', { name, exact: true }).click()
    await panel.getByRole('heading', { name, exact: true }).waitFor()
    assert.deepEqual(await geometry(), before)
    assert.ok(await original.evaluate(el => el === document.querySelector('dialog[open]')))
  }
  assert.equal(page.context().pages().length, 1)
  assert.ok(await panel.evaluate(el => el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight))
  await original.dispose()
  return before[0]
}

export async function testConnections(initialPage, workspace, reopen, shot, desktopPid) {
  let page = initialPage
  const button = name => page.getByRole('button', { name, exact: true })
  const field = name => page.getByLabel(name, { exact: true })
  const calls = []
  const modelKey = 'fixture-model-only-5d7d'
  const qqKey = 'fixture-qq-only-37a0'
  const gmailKey = 'fixture-gmail-only-e439'
  const models = ['fixture-alpha', 'fixture-beta', 'fixture-denied', 'fixture-interrupted', 'fixture-long-' + 'context-'.repeat(20),
    'fixture-embed', 'fixture-text', 'fixture-audio', 'fixture-large']
  const firstQuestion = '下周有一场远程面试，可以陪我练习吗？'
  const firstAnswer = '可以。你更想练项目介绍，还是跨时区协作？'
  const secondAnswer = '那就从一个具体问题开始。\n\n**你下班时，另一时区的同事刚上线。一个问题还没解决，你会怎样交接？**'
  let releaseFirst
  const firstReply = new Promise(resolve => { releaseFirst = resolve })
  const picker = () => page.getByRole('button', { name: /^切换模型，当前为/ })
  const pick = async name => {
    await picker().click()
    await page.getByRole('option', { name, exact: true }).click()
  }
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
    if (payload.model === 'fixture-denied') { res.writeHead(401).end(JSON.stringify({error:{message:'Fixture access denied ' + modelKey}})); return }
    if (payload.model === 'fixture-interrupted') { res.destroy(); return }
    if (calls.length === 1) {
      assert.equal(payload.stream,true)
      res.setHeader('content-type','text/event-stream')
      const delta = content => 'data: ' + JSON.stringify({choices:[{delta:{content}}]}) + '\n\n'
      res.write(delta('可以。'))
      await firstReply
      res.end(delta(firstAnswer.slice(3)) + 'data: [DONE]\n\n')
      return
    }
    const content = calls.length === 1 ? firstAnswer : calls.length === 2 ? secondAnswer : '回执 ' + payload.model + ' ' + calls.length
    res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content } }] }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    await button('新对话').click()
    await field('消息').fill('未发送的草稿')
    const rail = page.getByRole('navigation', { name: '活动栏' })
    const gear = rail.getByRole('button', { name: '设置' })
    const beforeGear = await gear.boundingBox()
    await button('会话列表').click()
    assert.equal(await page.getByRole('complementary', {name:'会话侧栏'}).count(), 0)
    assert.deepEqual(await gear.boundingBox(), beforeGear)
    await shot(page, 'activity-rail')
    assert.ok(beforeGear.x < 15 && await gear.evaluate(el => innerHeight - el.getBoundingClientRect().bottom < 18))
    await gear.click()
    const wide = await checkSettingsLayout(page)
    await field('搜索设置').fill('邮箱')
    await button('Gmail').waitFor()
    assert.equal(await button('QQ 机器人').count(), 0)
    await field('搜索设置').press('Enter')
    await page.getByRole('heading', { name: 'Gmail' }).waitFor()
    await field('搜索设置').fill('')
    await button('模型服务').click()
    await button('添加模型服务').click()
    await field('服务名称').fill('本机协议测试')
    await field('API 基础地址').fill('http://127.0.0.1:' + server.address().port + '/v1')
    await button('QQ 机器人').click()
    await button('模型服务').click()
    assert.equal(await field('服务名称').inputValue(), '本机协议测试')
    await field('API Key').fill('invalid-fixture-key')
    await button('保存模型服务').click()
    await page.getByRole('alert').filter({hasText:'403'}).waitFor()
    const status = () => page.evaluate(() => window.__TAURI_INTERNALS__.invoke('integration', { command:{action:'status'} }))
    assert.equal((await status()).models.length, 0)
    await field('API Key').fill(modelKey)
    await button('保存模型服务').click()
    await button('编辑 本机协议测试').waitFor()
    assert.equal(discoveries, 1)
    assert.deepEqual((await status()).models[0].models, models)
    await button('编辑 本机协议测试').click()
    assert.equal(await field('API Key').inputValue(), '')
    assert.equal(await field('模型 ID').inputValue(), models.join('\n'))
    await button('保存模型服务').click()
    await page.getByText('模型服务已保存。').waitFor()
    assert.equal(discoveries, 1)
    assert.deepEqual(await page.getByRole('dialog', { name: '设置' }).boundingBox(), wide)
    await shot(page, 'settings-models')
    await button('QQ 机器人').click()
    await field('AppID').fill('100000042')
    await field('AppSecret').fill(qqKey)
    await button('保存 QQ 配置').click()
    await page.getByText('QQ 配置已保存。').waitFor()
    assert.equal(await field('AppSecret').inputValue(), '')
    assert.equal(await button('开始私聊测试').isDisabled(), true)
    await button('Gmail').click()
    await shot(page, 'gmail-login')
    await page.getByText('自定义 OAuth 客户端', {exact:true}).click()
    await field('允许核对后代发邮件').check()
    const fileInput = field('OAuth 客户端 JSON')
    await fileInput.evaluate(el => el.addEventListener('cancel', e => { el.dataset.cancelled = String(e.isTrusted) }, {once:true}))
    const helper = fileURLToPath(new URL('./window.ps1', import.meta.url))
    await Promise.all([promisify(execFile)('powershell.exe', ['-NoProfile','-File',helper,'-ProcessId',String(desktopPid),'-CancelFilePicker'],
      {windowsHide:true,timeout:18000}), fileInput.click()])
    await page.waitForFunction(() => document.querySelector('dialog[open] input[type=file]')?.dataset.cancelled === 'true')
    await page.getByRole('heading', {name:'Gmail',exact:true}).waitFor()
    assert.equal(await field('允许核对后代发邮件').isChecked(), true)
    assert.equal((await status()).gmail, null)
    await field('OAuth 客户端 JSON').setInputFiles({ name: 'desktop-client.json', mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify({ installed: { client_id: 'fixture.apps.googleusercontent.com', client_secret: gmailKey } })) })
    await field('邮箱权限').selectOption('manage')
    await field('允许核对后代发邮件').check()
    assert.equal(await button('使用 Google 账号登录').isEnabled(), true)
    // Seed a profile through the command available to older desktops. The native OAuth
    // tests complete the consent, token exchange and identity lookup on loopback.
    await page.evaluate(({secret}) => window.__TAURI_INTERNALS__.invoke('integration', { command:{action:'save_gmail',
      client_json:JSON.stringify({installed:{client_id:'fixture.apps.googleusercontent.com',client_secret:secret}}),access:{mailbox:'manage',send:true}} }), {secret:gmailKey})
    await shot(page, 'settings-gmail')
    await button('关闭设置').click()
    await button('会话列表').click()
    assert.equal(await field('消息').inputValue(), '未发送的草稿')
    const send = async text => { await field('消息').fill(text); await button('发送消息').click() }
    assert.equal(await picker().innerText(), models[0])
    await picker().click()
    assert.equal(await page.getByRole('option', {name:'本地示例模型'}).count(), 0)
    await field('搜索模型').fill('does-not-exist')
    await page.getByText('没有匹配的模型').waitFor()
    await page.keyboard.press('Escape')
    assert.equal(await picker().getAttribute('aria-expanded'), 'false')
    await picker().press('ArrowDown')
    await field('搜索模型').fill('alpha')
    await page.keyboard.press('Escape')
    assert.equal(await picker().innerText(), models[0])
    await send(firstQuestion)
    await button('停止回复').waitFor()
    await page.getByText('可以。',{exact:true}).waitFor()
    await button('切换为浅色').click()
    await shot(page, 'chat-pending-light')
    releaseFirst()
    await page.getByText(firstAnswer, { exact: true }).waitFor()
    await picker().click()
    await shot(page, 'chat-models')
    await page.getByRole('option', { name: models[1], exact: true }).click()
    await send('先练跨时区协作。')
    await page.locator('.model-reply strong').filter({hasText:'你下班时'}).waitFor()
    await shot(page, 'conversation-light')
    await button('切换为深色').click()
    await field('消息').fill('我想先练一次项目交接。')
    await shot(page.locator('form.composer'), 'composer-dark')
    await shot(page, 'conversation-dark')
    await field('消息').fill('')
    assert.deepEqual(calls[0], { model:models[0], stream:true, messages:[{role:'user',content:firstQuestion}] })
    assert.deepEqual(calls[1].messages, [...calls[0].messages, {role:'assistant',content:firstAnswer}, {role:'user',content:'先练跨时区协作。'}])
    assert.equal(calls[1].model, models[1])
    assert.equal(await page.locator('nav .history').filter({ hasText: firstQuestion }).count(), 1)
    const instructions = '先区分事实与推测，再回答。'
    await button('设置').click()
    await button('智能体').click()
    await field('系统指令').fill(instructions)
    await button('保存系统指令').click()
    await page.getByText('系统指令已保存。').waitFor()
    await button('关闭设置').click()
    page = await reopen()
    await page.locator('.model-reply strong').filter({hasText:'你下班时'}).waitFor()
    assert.equal(await picker().innerText(), models[1])
    await button('设置').click()
    await button('智能体').click()
    assert.equal(await field('系统指令').inputValue(), instructions)
    await button('模型服务').click()
    await button('编辑 本机协议测试').click()
    await field('API Key').waitFor()
    assert.equal(await field('API Key').inputValue(), '')
    await button('QQ 机器人').click()
    assert.equal(await field('AppID').inputValue(), '100000042')
    await button('移除本机连接').click()
    await page.getByText('未配置', { exact: true }).waitFor()
    await button('Gmail').click()
    assert.equal(await field('邮箱权限').inputValue(), 'manage')
    assert.equal(await field('允许核对后代发邮件').isChecked(), true)
    await button('关闭设置').click()
    await button('新对话').click()
    await send('这是另一场会话')
    await page.getByText('回执 fixture-beta 3', { exact: true }).waitFor()
    assert.deepEqual(calls[2].messages, [{role:'system',content:instructions},{role:'user',content:'这是另一场会话'}])
    await button('设置').click()
    await button('智能体').click()
    await field('系统指令').fill('')
    await button('保存系统指令').click()
    await page.getByText('系统指令已保存。').waitFor()
    await button('关闭设置').click()
    await pick(models[2])
    await send('检查明确拒绝')
    await page.locator('.task-state').filter({hasText:'执行失败'}).waitFor()
    const problem = await page.locator('.model-reply').last().innerText()
    assert.match(problem, /401.*Fixture access denied/)
    assert.ok(!problem.includes(modelKey))
    await pick(models[3])
    await send('检查回执不确定')
    await page.getByText(/的结果待核实。可回复/).waitFor()
    await send('核对原操作')
    await send('取消本轮')
    await page.locator('.task-state').filter({hasText:'已取消'}).waitFor()
    assert.deepEqual(calls.map(c => c.model), [models[0], models[1], models[1], models[2], models[3]])
    assert.equal(calls[4].messages.some(m => m.content === '检查明确拒绝'), false)
    const stored = await status()
    const vault = await readFile(path.join(workspace, 'connections.sqlite'))
    for (const secret of [modelKey, gmailKey, qqKey]) {
      assert.equal(vault.includes(Buffer.from(secret)), false)
      assert.equal(JSON.stringify(stored).includes(secret), false)
    }
    await page.evaluate(async () => {
      const workspace = await window.__TAURI_INTERNALS__.invoke('connect')
      const key = 'models:' + workspace.workspace
      const preferences = JSON.parse(localStorage.getItem(key) || '{}')
      preferences.new = JSON.stringify(['removed-provider', 'missing-model'])
      localStorage.setItem(key, JSON.stringify(preferences))
    })
    page = await reopen()
    await button('新对话').click()
    await button('选择模型').waitFor()
    await field('消息').fill('保留草稿，等我选择服务')
    await field('消息').press('Enter')
    assert.ok(await button('发送消息').isDisabled())
    assert.equal(await field('消息').inputValue(), '保留草稿，等我选择服务')
    await button('选择模型').click()
    await page.getByRole('option', {name:models[0], exact:true}).click()
    assert.ok(await button('发送消息').isEnabled())
    assert.equal(calls.length, 5)
    await field('消息').fill('')
    console.log(JSON.stringify({ modelRequests: calls.length, modelSwitch: 'alpha to beta', history: 'restored and isolated',
      settingsBounds: wide, uncertainRequest: 'no replay', qq: 'save and disconnect', gmail: 'configuration ready for OAuth', credentials: 'encrypted' }))
    return page
  } finally {
    releaseFirst()
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

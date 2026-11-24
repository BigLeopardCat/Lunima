import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import path from 'node:path'
import { callTestExecutor, testWindow, stopTestExecutor } from './webview.mjs'
import { runtimeFixture } from './upgrade-runtime.mjs'

const [step, binary, directory, previousPid] = process.argv.slice(2)
assert.ok(['seed', 'verify'].includes(step) && binary && directory)
const workspace = path.join(directory, 'workspace')
const desktop = testWindow(binary, directory, workspace)
const evidence = path.join(directory, 'before.json')
const runtime = process.env.LUNIMA_UPGRADE_RUNTIME === '1' ? runtimeFixture(directory, workspace) : null
const before = step === 'verify' ? JSON.parse(await readFile(evidence, 'utf8')) : null
const apiKey = 'upgrade-test-only'
const instruction = '本工作区采用简明的检查清单。每次回复都先列出下一步。'
const draftPrompt = '起草一份升级后的工作区检查清单。'
const draftTitle = '升级核对草稿'
const draftMarkdown = '# ' + draftTitle + '\n\n- 保留历史对话\n- 核对机器人配置'
const followup = '接着完善上一份草稿。'
const followupReply = '下一步：核对原来的工作区设置。'
const requests = []
let modelServer
let leaveExecutorForInstaller = false
async function executorPid() {
  const endpoint = JSON.parse(await readFile(path.join(workspace, 'endpoint.json'), 'utf8'))
  assert.ok(Number.isSafeInteger(endpoint.pid) && endpoint.pid > 1)
  assert.equal(await callTestExecutor(workspace, 'Ping'), true)
  return endpoint.pid
}

async function openModelServer(port = 0) {
  modelServer = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions' || req.headers.authorization !== 'Bearer ' + apiKey) {
      res.writeHead(404).end()
      return
    }
    try {
      let body = ''
      for await (const chunk of req) body += chunk
      const request = JSON.parse(body)
      if (runtime && await runtime.handle(request, res)) return
      requests.push(request)
      const content = step === 'seed' ? draftMarkdown : followupReply
      res.writeHead(200, { 'content-type': 'application/json' })
      res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content } }] }))
    } catch {
      res.writeHead(400).end()
    }
  })
  modelServer.listen(port, '127.0.0.1')
  await once(modelServer, 'listening')
  return 'http://127.0.0.1:' + modelServer.address().port + '/v1'
}

try {
  const page = await desktop.launch()
  if (step === 'verify') {
    assert.match(previousPid, /^\d+$/)
    assert.notEqual(await executorPid(), Number(previousPid), 'the upgraded application reused the old executor')
  }
  const button = name => page.getByRole('button', { name, exact: true })
  const textBox = name => page.getByRole('textbox', { name, exact: true })
  const integrate = command => page.evaluate(c => window.__TAURI_INTERNALS__.invoke('integration', { command: c }), command)
  const status = () => integrate({ action: 'status' })
  // The API-only desktop introduced persistent system instructions alongside the
  // removal of the built-in demo model. Preserve a separate fixture for 0.5.0.
  const connection = await status()
  const mode = before?.mode ?? (connection.instructions ? 'api' : connection.qq_defaults ? 'scoped' : 'demo')
  assert.ok(['demo', 'api', 'scoped'].includes(mode))
  const voice = mode === 'scoped' ? 'QQ 回复使用简短语句。' : ''
  const workspaceKey = await page.evaluate(async () => (await window.__TAURI_INTERNALS__.invoke('connect')).workspace)

  async function send(text) {
    await textBox('消息').fill(text)
    await button('发送消息').click()
  }

  async function saveInstructions(text) {
    await button('智能体').click()
    await textBox('系统指令').fill(text)
    await button('保存系统指令').click()
    await page.getByText('系统指令已保存。', { exact: true }).waitFor()
  }

  async function seed() {
    if (mode === 'scoped' && !connection.qq_installed) await integrate({ action: 'install_qq' })
    await integrate({ action: 'save_qq', app_id: '100000041', secret: 'test-only',
      ...(mode === 'scoped' ? { reply_style: voice } : {}) })
    await integrate({ action: 'save_gmail', client_json: JSON.stringify({
      installed: { client_id: 'upgrade-fixture.apps.googleusercontent.com', client_secret: apiKey },
    }), access: { mailbox: 'manage', send: true } })
    await button('切换为浅色').click()
    if (mode === 'demo') {
      await integrate({ action: 'save_model', id: null, name: '升级测试', base_url: 'http://127.0.0.1:1/v1', api_key: apiKey, models: ['saved-model'] })
      await send('比较两份方案')
      return
    }
    const baseUrl = await openModelServer()
    await button('设置').click()
    await button('添加模型服务').click()
    await textBox('API 基础地址').fill(baseUrl)
    await page.getByLabel('API Key', { exact: true }).fill(apiKey)
    await textBox('服务名称').fill('升级测试')
    await page.getByRole('radio', { name: '手动填写', exact: true }).check()
    await textBox('模型 ID').fill('saved-model')
    await button('保存模型服务').click()
    await button('编辑 升级测试').waitFor()
    if (mode === 'api') await saveInstructions(instruction)
    await button('关闭设置').click()
    await button('切换模型，当前为saved-model').waitFor()
    await send(draftPrompt)
  }

  async function captureDraft() {
    if (mode === 'demo') {
      await button('打开草稿').click()
      const draft = await page.getByRole('dialog').locator('article').innerText()
      assert.match(draft, /每席每月 30 元/)
      await button('关闭文档').click()
      return draft
    }
    await page.locator('.user-message').getByText(draftPrompt, { exact: true }).waitFor()
    const reply = page.locator('.model-reply').filter({ has: page.getByRole('heading', { name: draftTitle, exact: true }) })
    await reply.getByText('核对机器人配置', { exact: true }).waitFor()
    return reply.innerText()
  }

  if (step === 'seed') await seed()
  const draft = await captureDraft()
  const { models, qq, qq_installed, gmail, instructions } = await status()
  const snapshot = {
    mode, draft,
    selected: await page.evaluate(key => localStorage.getItem(key), 'selected:' + workspaceKey),
    theme: await page.locator('html').getAttribute('data-theme'),
    connections: { models, qq: qq && { app_id: qq.app_id, verified_at: qq.verified_at,
      private_replies: qq.private_replies ?? 'selected' }, gmail },
  }
  assert.ok(snapshot.selected)
  assert.equal(snapshot.theme, 'light')
  assert.equal(models[0].has_key, true)
  const draftMessages = [{ role: 'system', content: instruction }, { role: 'user', content: draftPrompt }]

  if (step === 'seed') {
    assert.equal(qq.app_id, '100000041')
    assert.equal(gmail.client_id, 'upgrade-fixture.apps.googleusercontent.com')
    if (mode === 'api') {
      assert.ok(instructions.revision)
      assert.equal(instructions.text, instruction)
      assert.equal(requests.length, 1)
      assert.equal(requests[0].model, 'saved-model')
      assert.deepEqual(requests[0].messages, draftMessages)
    } else if (mode === 'scoped') {
      assert.equal(qq.reply_style, voice)
      assert.equal(requests.length, 1)
      const [system, ...history] = requests[0].messages
      assert.match(system.content, /桌面工作区的智能助手/)
      assert.ok(!system.content.includes(voice))
      assert.deepEqual(history, [draftMessages[1]])
    } else {
      await button('新对话').click()
      await send('核实乙的离线能力')
      await page.getByText('等你补充', { exact: true }).waitFor()
      await page.evaluate(({ key, id }) => {
        localStorage.setItem('selected:' + key, id)
        localStorage.setItem('models:' + key, JSON.stringify({ new: 'fixed' }))
      }, { key: workspaceKey, id: snapshot.selected })
    }
    const retired = mode === 'api' ? { text: instructions.text, revision: instructions.revision } : null
    await writeFile(evidence, JSON.stringify({ ...snapshot, instructions: retired }))
    console.log(`${mode === 'demo' ? 'Historic demo draft and waiting task' : 'API conversation and draft reply'} seeded.`)
  } else {
    // Keep the retired instructions as a comparison marker outside retained settings.
    const { instructions: retiredInstructions, ...previous } = before
    // Older profiles predate the opt-in web tools. The loopback fixture is not a DeepSeek service.
    previous.connections.models = previous.connections.models.map(model => ({
      deepseek_web_available: false, deepseek_web_enabled: false, ...model,
    }))
    assert.deepEqual(snapshot, previous)
    assert.equal(instructions, undefined)
    assert.equal(qq_installed, true)
    assert.equal(qq.enabled, false)
    assert.equal(qq.state, 'disabled')
    assert.equal(qq.reply_state, 'disabled')
    assert.equal(qq.private_replies, before.connections.qq.private_replies)
    assert.deepEqual(qq.subscriptions, ['c2c'])
    assert.deepEqual(qq.scopes, [])
    assert.equal(qq.allow_images, false)
    assert.deepEqual(qq.event_intents, [])
    assert.deepEqual(qq.uploads, [])
    assert.equal(qq.upload_revision, null)
    assert.equal(qq.reply_style, voice)
    assert.match(qq.default_reply_style, /泠月喵/)
    assert.ok(!qq.default_reply_style.includes(retiredInstructions?.text ?? instruction))
    assert.equal(qq.notify_owner, false)

    if (mode === 'demo') {
      assert.equal(await textBox('消息').count(), 0)
      await page.getByRole('navigation', { name: '最近对话' }).getByRole('button', { name: /^乙方案 · 离线核实/ }).click()
      assert.equal(await textBox('消息').count(), 0)
      await button('停止任务').click()
      await page.locator('.task-state').filter({ hasText: '已取消' }).waitFor()
      await button('开始新对话').click()
    }
    await button('切换模型，当前为saved-model').click()
    assert.equal(await page.getByRole('option').count(), 1)
    assert.equal(await page.getByRole('option', { name: 'saved-model', exact: true }).count(), 1)
    await page.keyboard.press('Escape')
    await button('设置').click()
    await button('编辑 升级测试').waitFor()
    assert.equal(await button('智能体').count(), 0)
    await button('QQ 机器人').click()
    assert.equal(await textBox('AppID').inputValue(), '100000041')
    assert.equal(await page.getByLabel('AppSecret', { exact: true }).inputValue(), '')
    assert.ok(await button('启用并连接').isDisabled())
    assert.equal(await page.getByLabel('私聊回复范围', { exact: true }).inputValue(), before.connections.qq.private_replies)
    assert.equal(await textBox('QQ 回复口吻').inputValue(), voice)
    assert.equal(await page.getByLabel('让 Lunima 主动告诉我值得关注的 QQ 动态', { exact: true }).isChecked(), false)
    await button('Gmail').click()
    assert.ok(await button('使用 Google 账号登录').isEnabled())
    await button('关闭设置').click()

    if (mode === 'demo') {
      console.log('Historical demo draft restored and historical waiting task cancelled.')
    } else {
      const endpoint = new URL(models[0].base_url)
      assert.equal(endpoint.hostname, '127.0.0.1')
      assert.equal(await openModelServer(Number(endpoint.port)), endpoint.href.replace(/\/$/, ''))
      await send(followup)
      await page.getByText(followupReply, { exact: true }).waitFor()
      assert.equal(requests.length, 1)
      assert.equal(requests[0].model, 'saved-model')
      const [system, ...history] = requests[0].messages
      assert.equal(system.role, 'system')
      assert.match(system.content, /桌面工作区的智能助手/)
      assert.ok(!system.content.includes(retiredInstructions?.text ?? instruction))
      assert.deepEqual(history, [draftMessages[1], { role: 'assistant', content: draftMarkdown }, { role: 'user', content: followup }])
      if (runtime) await runtime.verify()
      console.log('The restored conversation used the previous API key and model, retained history, and applied the current desktop persona.')
    }
  }

  const closed = once(desktop.process, 'exit')
  await button('关闭窗口').click().catch(error => { if (!page.isClosed()) throw error })
  await closed
  if (step === 'seed') {
    if (runtime) await runtime.seed(models[0].id)
    const pid = await executorPid()
    leaveExecutorForInstaller = true
    console.log(`The closed old window left fixture executor ${pid} running.`)
  }
} finally {
  await desktop.closeWindow()
  if (!leaveExecutorForInstaller) await stopTestExecutor(workspace)
  if (modelServer?.listening) {
    modelServer.closeAllConnections()
    await new Promise(resolve => modelServer.close(resolve))
  }
}

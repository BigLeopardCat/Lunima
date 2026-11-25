import assert from 'node:assert/strict'
import { once } from 'node:events'
import { createServer } from 'node:http'

export async function testBrowserSettings(page, shot) {
  const first = '浏览器授权测试对话'
  const second = '浏览器授权隔离对话'
  const model = 'browser-settings-fixture'
  const profile = '浏览器授权测试模型'
  const answers = new Map([[first, '浏览器授权测试已开始。'], [second, '隔离对话已开始。']])
  const server = createServer(async (request, response) => {
    if (request.method !== 'POST' || request.url !== '/v1/chat/completions') return response.writeHead(404).end()
    const chunks = []
    for await (const chunk of request) chunks.push(chunk)
    const { messages } = JSON.parse(Buffer.concat(chunks))
    const input = messages.at(-1).content
    const goal = input.startsWith('{') ? JSON.parse(input).goal : input
    const content = answers.get(goal)
    if (!content) return response.writeHead(422).end()
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ choices: [{ message: { content } }] }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')

  const base = `http://127.0.0.1:${server.address().port}`
  const endpoint = base + '/mcp'
  const origin = 'https://example.test'
  const button = name => page.getByRole('button', { name, exact: true })
  const section = page.getByRole('region', { name: '浏览器工具设置', exact: true })
  const endpointField = section.getByRole('textbox', { name: '本机 Playwright MCP 地址', exact: true })
  const originField = section.getByRole('textbox', { name: '允许的网站来源', exact: true })
  const forms = section.getByRole('checkbox', { name: '允许填写和提交表单', exact: true })
  const save = section.getByRole('button', { name: '保存浏览器授权', exact: true })
  const revoke = section.getByRole('button', { name: '撤销浏览器授权', exact: true })
  const history = page.getByRole('navigation', { name: '最近对话', exact: true })
  const close = () => button('关闭设置').click()
  async function open() {
    await button('设置').click()
    await button('浏览器工具').click()
    await endpointField.waitFor()
  }
  async function send(text) {
    await page.getByRole('textbox', { name: '消息', exact: true }).fill(text)
    await button('发送消息').click()
    await page.locator('main').getByText(answers.get(text), { exact: true }).waitFor()
    return page.evaluate(async () => {
      const { workspace } = await window.__TAURI_INTERNALS__.invoke('connect')
      const task = localStorage.getItem('selected:' + workspace)
      const { context } = await window.__TAURI_INTERNALS__.invoke('request', { command: { Show: { task } } })
      return context.conversation
    })
  }
  const access = conversation => page.evaluate(conversation =>
    window.__TAURI_INTERNALS__.invoke('browser_access', { conversation }), conversation)

  try {
    await button('新对话').click()
    await page.evaluate(({ base, model, profile }) => window.__TAURI_INTERNALS__.invoke('integration', { command: {
      action: 'save_model', id: null, name: profile, base_url: base + '/v1', api_key: null, models: [model],
    } }), { base, model, profile })
    await open()
    await section.getByText('未授权', { exact: true }).waitFor()
    await section.getByText('仅「新对话」', { exact: false }).waitFor()
    assert.equal(await forms.isChecked(), false)
    await endpointField.fill('https://example.test/mcp')
    await originField.fill(origin)
    await save.click()
    await section.getByRole('alert').waitFor()
    await section.getByText('未授权', { exact: true }).waitFor()
    await endpointField.fill(endpoint)
    await save.click()
    await section.getByRole('status').filter({ hasText: '已保存此对话的浏览器授权。' }).waitFor()
    await shot(page, 'settings-browser-access')
    await close()
    await page.getByRole('button', { name: /^切换模型/ }).click()
    await page.getByRole('option', { name: model, exact: true }).click()
    const firstConversation = await send(first)
    const firstAccess = await access(firstConversation)
    assert.equal(firstAccess?.endpoint, endpoint)
    assert.equal(firstAccess?.origin, origin)
    assert.equal(firstAccess?.allow_forms, false)
    await open()
    assert.equal(await forms.isChecked(), false)
    assert.equal(await save.isDisabled(), true)
    await forms.check()
    await save.click()
    await section.getByRole('status').filter({ hasText: '已保存此对话的浏览器授权。' }).waitFor()
    const formsAccess = await access(firstConversation)
    assert.equal(formsAccess?.allow_forms, true)
    assert.notEqual(formsAccess?.revision, firstAccess?.revision)
    await close()

    await button('新对话').click()
    await open()
    await section.getByText('未授权', { exact: true }).waitFor()
    assert.equal(await endpointField.inputValue(), '')
    assert.equal(await originField.inputValue(), '')
    assert.equal(await forms.isChecked(), false)
    await close()
    const secondConversation = await send(second)
    assert.notEqual(secondConversation, firstConversation)
    assert.equal(await access(secondConversation), null)

    await history.getByRole('button', { name: new RegExp('^' + first) }).click()
    await page.getByRole('heading', { name: first, exact: true }).waitFor()
    await open()
    assert.equal(await endpointField.inputValue(), endpoint)
    assert.equal(await originField.inputValue(), origin)
    assert.equal(await forms.isChecked(), true)
    const nextOrigin = 'https://other.example.test'
    await originField.fill(nextOrigin)
    await save.click()
    await section.getByRole('status').filter({ hasText: '已保存此对话的浏览器授权。' }).waitFor()
    const updated = await access(firstConversation)
    assert.equal(updated?.origin, nextOrigin)
    assert.equal(updated?.allow_forms, true)
    assert.notEqual(updated?.revision, formsAccess?.revision)
    await close()
    await open()
    await forms.uncheck()
    await save.click()
    await section.getByRole('status').filter({ hasText: '已保存此对话的浏览器授权。' }).waitFor()
    const readOnly = await access(firstConversation)
    assert.equal(readOnly?.origin, nextOrigin)
    assert.equal(readOnly?.allow_forms, false)
    assert.notEqual(readOnly?.revision, updated?.revision)
    await revoke.click()
    await section.getByRole('status').filter({ hasText: '已撤销此对话的浏览器授权。' }).waitFor()
    assert.equal(await access(firstConversation), null)
    await close()
    await open()
    await section.getByText('未授权', { exact: true }).waitFor()
    assert.equal(await revoke.count(), 0)
    assert.equal(await forms.isChecked(), false)
    await close()
  } finally {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

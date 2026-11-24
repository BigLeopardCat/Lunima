import assert from 'node:assert/strict'
import { once } from 'node:events'
import { createServer } from 'node:http'

export async function testMemory(page) {
  const model = 'desktop-memory-fixture'
  const profileName = '桌面记忆测试'
  const source = '先准备这一段会话的私人偏好'
  const recall = '开始一次独立的同会话检查'
  const unrelated = '请在另一个会话完成独立检查'
  const afterEdit = '请按调整后的内容继续'
  const sharedRecall = '在另一个会话读取共享偏好'
  const afterForget = '请执行忘记后的同会话检查'
  const privateValue = '初版测试偏好 PRIVATE-FIXTURE-F14'
  const correctedValue = '修正版测试偏好 PRIVATE-FIXTURE-N29'
  const sharedValue = '已明确共享的桌面偏好 SHARED-FIXTURE-K26'
  const topic = 'desktop.preferences'
  const conversationFact = value => ({ scope: 'conversation', topic, value })
  const sharedFact = { scope: 'subject', topic, value: sharedValue }
  const explicit = '请替我留个备忘：面试先练自我介绍。'
  const inferred = '每次练习我总是先挑短题，今天也想这样。'
  const ambiguous = '刚才说的那个不需要留着了，忘了吧。'
  const decline = '每周复盘时我好像更喜欢用表格。'
  const directForget = '把面试先练自我介绍这条忘掉。'
  const previous = '我下个月要搬去成都。'
  const rememberPrevious = '以后在别的对话中也记住刚才这件事。'
  const recentForget = '不用了，忘记刚保存的那条。'
  const decisions = new Map([
    [rememberPrevious, { action: 'remember', request: rememberPrevious, value: '下个月搬去成都', scope: 'subject', scope_request: '在别的对话中也记住' }],
    [recentForget, { action: 'forget_memory', request: recentForget, recent: true }],
    [explicit, { action: 'remember', request: explicit, value: '面试先练自我介绍' }],
    [inferred, { action: 'suggest_memory', value: '先练短题', text: '今天可以先做一道短题。' }],
    [ambiguous, { action: 'forget_memory', request: ambiguous }],
    [decline, { action: 'suggest_memory', value: '复盘用表格' }],
    [directForget, { action: 'forget_memory', request: directForget, reference: '面试先练自我介绍' }],
  ])
  const calls = new Map()
  const response = text => '已完成：' + text
  const server = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') return res.writeHead(404).end()
    const chunks = []
    for await (const data of req) chunks.push(data)
    const payload = JSON.parse(Buffer.concat(chunks))
    const text = payload.messages.at(-1).content
    calls.set(text, [...(calls.get(text) ?? []), payload])
    res.writeHead(200, { 'content-type': 'application/json' })
    if (text === rememberPrevious) assert.ok(payload.messages.some(m => m.role === 'user' && m.content === previous))
    let decision = decisions.get(text)
    if (text.startsWith('{') && JSON.parse(text).latest_reply === '以后就只在咱们现在这段聊里用吧') {
      assert.deepEqual(payload.tools[0].function.parameters.properties.action.enum, ['choose_memory'])
      decision = { action: 'choose_memory', choice: '仅此对话', request: '只在咱们现在这段聊里用' }
    }
    const message = decision ? { content: null, tool_calls: [{ id: 'memory-call', type: 'function',
      function: { name: 'lunima_decide', arguments: JSON.stringify(decision) } }] } : { content: response(text) }
    res.end(JSON.stringify({ choices: [{ message }] }))

  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')

  const button = name => page.getByRole('button', { name, exact: true })
  const input = page.getByRole('textbox', { name: '消息', exact: true })
  const thread = page.locator('main .chat-thread')
  const settings = page.getByRole('dialog', { name: '设置', exact: true })
  const section = settings.getByRole('region', { name: '记忆设置', exact: true })
  const editor = section.getByRole('textbox', { name: /^记忆内容/ })
  const scope = section.getByRole('combobox', { name: /^使用范围/ })
  const history = page.getByRole('navigation', { name: '最近对话', exact: true })
  const ipc = command => page.evaluate(command => window.__TAURI_INTERNALS__.invoke('request', { command }), command)
  const saved = (task, scope = 'conversation') => ipc({ Memories: { task, topic, scope } })
  const close = () => settings.getByRole('button', { name: '关闭设置', exact: true }).click()
  async function currentTask() {
    return page.evaluate(async () => {
      const { workspace } = await window.__TAURI_INTERNALS__.invoke('connect')
      return localStorage.getItem('selected:' + workspace)
    })
  }
  async function send(text) {
    await input.fill(text)
    await button('发送消息').click()
    await thread.getByText(response(text), { exact: true }).waitFor()
    const [payload, ...duplicates] = calls.get(text)
    assert.equal(duplicates.length, 0)
    assert.equal(payload.model, model)
    assert.ok(payload.tools[0].function.parameters.properties.action.enum.includes('remember'))
    const task = await ipc({ Show: { task: await currentTask() } })
    assert.equal(task.observations.filter(o => o.action.tool === 'model.reply').length, 1)
    assert.ok(task.grants.some(g => g.tool === 'memory.recall_conversation' && g.resource === topic))
    assert.ok(task.grants.some(g => g.tool === 'memory.recall' && g.resource === topic))
    const memory = payload.messages.find(message => message.role === 'user' && message.content.startsWith('本轮获准参考的用户记忆'))
    return { task, facts: memory ? JSON.parse(memory.content.split('\n', 2)[1]) : [], payload }
  }
  async function openMemory() {
    await button('设置').click()
    await settings.getByRole('button', { name: '记忆', exact: true }).click()
    await section.getByRole('heading', { name: '记忆', exact: true }).waitFor()
  }
  async function saveEntry() {
    await section.getByRole('button', { name: '保存记忆', exact: true }).click()
    await section.getByText('已保存记忆。', { exact: true }).waitFor()
  }
  async function forgetEntry(value) {
    await section.getByText(value, { exact: true }).waitFor()
    await section.getByRole('button', { name: '忘记这条记忆', exact: true }).click()
    await section.getByRole('button', { name: '确认忘记', exact: true }).click()
    await section.getByText('已忘记，下次召回时生效。', { exact: true }).waitFor()
    await section.getByText(value, { exact: true }).waitFor({ state: 'hidden' })
  }
  try {
    await page.evaluate(({ base, model, profileName }) => window.__TAURI_INTERNALS__.invoke('integration', { command: {
      action: 'save_model', id: null, name: profileName, base_url: base, api_key: null, models: [model],
    } }), { base: `http://127.0.0.1:${server.address().port}/v1`, model, profileName })
    await button('新对话').click()
    await button('设置').click()
    await settings.getByRole('button', { name: '编辑 ' + profileName, exact: true }).waitFor()
    await close()
    await page.getByRole('button', { name: /^切换模型/ }).click()
    await page.getByRole('option', { name: model, exact: true }).click()

    const first = await send(source)
    assert.deepEqual(first.facts, [])
    await thread.locator('.user-message').filter({ hasText: source })
      .getByRole('button', { name: '保存为记忆', exact: true }).click()
    await editor.waitFor()
    assert.equal(await editor.inputValue(), source)
    assert.equal(await scope.inputValue(), 'conversation')
    await editor.fill(privateValue)
    await saveEntry()
    await section.getByText(privateValue, { exact: true }).waitFor()
    const [created, ...extra] = await saved(first.task.id)
    assert.equal(extra.length, 0)
    assert.equal(created.revision, 1)
    assert.equal(created.value, privateValue)
    await close()

    const same = await send(recall)
    assert.equal(same.task.context.conversation, first.task.context.conversation)
    assert.deepEqual(same.facts, [conversationFact(privateValue)])
    await button('新对话').click()
    const other = await send(unrelated)
    assert.notEqual(other.task.context.conversation, first.task.context.conversation)
    assert.deepEqual(other.facts, [])
    assert.ok(!JSON.stringify(other.payload).includes(privateValue))
    assert.deepEqual(await saved(other.task.id), [])
    await openMemory()
    await section.getByRole('button', { name: '添加记忆', exact: true }).waitFor()
    assert.equal(await section.getByText(privateValue, { exact: true }).count(), 0)
    await close()

    await history.getByRole('button', { name: source, exact: true }).click()
    await thread.getByText(response(recall), { exact: true }).waitFor()
    await openMemory()
    await section.getByRole('button', { name: '编辑记忆', exact: true }).click()
    assert.equal(await editor.inputValue(), privateValue)
    await editor.fill(correctedValue)
    await saveEntry()
    await section.getByText(correctedValue, { exact: true }).waitFor()
    const [changed] = await saved(first.task.id)
    assert.equal(changed.key, created.key)
    assert.equal(changed.revision, 2)
    await close()

    const revised = await send(afterEdit)
    assert.deepEqual(revised.facts, [conversationFact(correctedValue)])
    assert.ok(!JSON.stringify(revised.payload).includes(privateValue))
    await openMemory()
    await scope.selectOption({ label: '我的桌面对话' })
    await section.getByRole('button', { name: '添加记忆', exact: true }).click()
    await editor.fill(sharedValue)
    await saveEntry()
    await section.getByText(sharedValue, { exact: true }).waitFor()
    await close()

    await history.getByRole('button', { name: unrelated, exact: true }).click()
    await thread.getByText(response(unrelated), { exact: true }).waitFor()
    const shared = await send(sharedRecall)
    assert.equal(shared.task.context.conversation, other.task.context.conversation)
    assert.deepEqual(shared.facts, [sharedFact])
    assert.ok(!JSON.stringify(shared.payload).includes(privateValue))
    assert.ok(!JSON.stringify(shared.payload).includes(correctedValue))
    const [sharedEntry, ...otherEntries] = await saved(shared.task.id, 'subject')
    assert.equal(otherEntries.length, 0)
    assert.equal(sharedEntry.value, sharedValue)
    assert.equal(sharedEntry.revision, 1)

    await history.getByRole('button', { name: source, exact: true }).click()
    await thread.getByText(response(afterEdit), { exact: true }).waitFor()
    await openMemory()
    await forgetEntry(correctedValue)
    assert.deepEqual(await saved(first.task.id), [])
    await close()

    const forgotten = await send(afterForget)
    assert.deepEqual(forgotten.facts, [sharedFact])
    assert.ok(!JSON.stringify(forgotten.payload).includes(privateValue))
    assert.ok(!JSON.stringify(forgotten.payload).includes(correctedValue))
    await openMemory()
    await scope.selectOption({ label: '我的桌面对话' })
    await forgetEntry(sharedValue)
    assert.deepEqual(await saved(first.task.id, 'subject'), [])
    await close()
    assert.equal(calls.size, 6)
    assert.equal([...calls.values()].flat().length, 6)
    async function say(text) {
      await input.fill(text)
      await input.press('Enter')
    }
    const savedPrivate = '已保存记忆（仅此对话，修订 1）。'
    await say(explicit)
    await thread.getByText(savedPrivate, { exact: true }).waitFor()
    const natural = await currentTask()
    assert.equal((await saved(natural))[0].value, '面试先练自我介绍')
    await say(previous)
    await thread.getByText(response(previous), { exact: true }).waitFor()
    await say(rememberPrevious)
    await thread.getByText('已保存记忆（我的桌面对话，修订 1）。', { exact: true }).waitFor()
    assert.equal((await saved(natural, 'subject'))[0].value, '下个月搬去成都')
    await say(recentForget)
    await thread.getByText('已忘记这条记忆（我的桌面对话，修订 2）。', { exact: true }).waitFor()
    assert.deepEqual(await saved(natural, 'subject'), [])
    assert.equal((await saved(natural)).length, 1)
    await say(inferred)
    await thread.getByText(/要记住「先练短题」吗/).waitFor()
    assert.deepEqual(await saved(natural, 'subject'), [])
    await thread.getByRole('button', { name: '我的桌面对话', exact: true }).click()
    await thread.getByText('已保存记忆（我的桌面对话，修订 1）。', { exact: true }).nth(1).waitFor()
    assert.equal((await saved(natural, 'subject'))[0].value, '先练短题')
    await say(decline)
    await thread.getByText(/要记住「复盘用表格」吗/).waitFor()
    await thread.getByRole('button', { name: '不保存', exact: true }).click()
    await thread.getByText('本次没有更改记忆。', { exact: true }).waitFor()
    assert.equal((await saved(natural)).length, 1)
    assert.equal((await saved(natural, 'subject')).length, 1)
    await say(ambiguous)
    const pick = thread.getByLabel('Lunima 的问题').filter({ hasText: '你想忘记哪一条' })
    await pick.waitFor()
    assert.equal((await saved(natural, 'subject')).length, 1)
    await pick.getByRole('button', { name: '先练短题（我的桌面对话）', exact: true }).click()
    await thread.getByText('已忘记这条记忆（我的桌面对话，修订 2）。', { exact: true }).nth(1).waitFor()
    assert.deepEqual(await saved(natural, 'subject'), [])
    await say(decline)
    await thread.getByRole('button', { name: '仅此对话', exact: true }).waitFor()
    await say('以后就只在咱们现在这段聊里用吧')
    await thread.getByText(savedPrivate, { exact: true }).nth(1).waitFor()
    assert.ok((await saved(natural)).some(e => e.value === '复盘用表格'))
    await say(directForget)
    await thread.getByText('已忘记这条记忆（仅此对话，修订 2）。', { exact: true }).waitFor()
    assert.deepEqual((await saved(natural)).map(e => e.value), ['复盘用表格'])
    assert.ok([...decisions.keys()].every(key => calls.get(key)?.length === (key === decline ? 2 : 1)))
    console.log(JSON.stringify({ desktopMemory: 'explicit and proposed memories, scope choices, conversation references, edits and forgetting',
      revisions: [created.revision, changed.revision], privateRecallInOtherConversation: false,
      explicitSharedRecallInOtherConversation: true, distinctInputs: calls.size, observedModelCalls: [...calls.values()].flat().length }))
  } finally {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

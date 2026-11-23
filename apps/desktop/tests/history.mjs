import assert from 'node:assert/strict'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { randomUUID } from 'node:crypto'
import { waitForIpc, callTestExecutor } from './webview.mjs'

// Exercise whole-room actions against durable executor data through the packaged sidebar.
export async function testHistory(page, workspace, reopen, shot) {
  const server = createServer(async (req, res) => {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const { messages } = JSON.parse(Buffer.concat(chunks))
    res.writeHead(200, { 'content-type': 'application/json' })
    res.end(JSON.stringify({ choices: [{ message: { content: '回执 ' + messages.at(-1).content } }] }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const first = '六月旅行笔记'
  const follow = '抵达时间是周二'
  const other = '项目周报草稿'
  const button = name => page.getByRole('button', { name, exact: true })
  const nav = name => page.getByRole('navigation', { name, exact: true })
  const recent = () => nav('最近对话')
  const archived = () => nav('已归档对话')
  const row = (list, name) => list.locator('.history-row').filter({ has: button(name) })
  const action = name => page.getByRole('menuitem', { name, exact: true }).click()
  async function menu(list, name) {
    const target = row(list, name)
    await target.hover()
    await target.getByRole('button', { name: '更多操作', exact: true }).click()
  }
  try {
    const profile = await page.evaluate(async base => {
      const result = await window.__TAURI_INTERNALS__.invoke('integration', { command: {
        action: 'save_model', id: null, name: '会话管理测试', base_url: base, api_key: null, models: ['history-api'],
      } })
      return result.models.find(p => p.models.includes('history-api')).id
    }, 'http://127.0.0.1:' + server.address().port + '/v1')
    const chat = async (conversation, text, anchor) => {
      const result = await callTestExecutor(workspace, { Chat: {
        command_id: randomUUID(), conversation, text, profile, model: 'history-api', anchor,
      } })
      await waitForIpc(page, async id => {
        const task = await window.__TAURI_INTERNALS__.invoke('request', { command: { Show: { task: id } } })
        return task.state === 'completed'
      }, result.task)
      return result.task
    }
    const room = randomUUID()
    const turn1 = await chat(room, first)
    const turn2 = await chat(room, follow, turn1)
    const keep = await chat(randomUUID(), other)

    await recent().getByRole('button', { name: first, exact: true }).click({ button: 'right' })
    await page.keyboard.press('Escape')
    await page.getByRole('menu', { name: '会话操作' }).waitFor({ state: 'hidden' })
    await menu(recent(), first)
    await shot(page, 'conversation-actions')
    await action('置顶')
    const pinned = () => page.getByRole('region', { name: '置顶对话' })
    await pinned().getByRole('button', { name: first, exact: true }).waitFor()
    page = await reopen()
    await pinned().getByRole('button', { name: first, exact: true }).waitFor()
    await menu(recent(), first)
    await action('取消置顶')
    await pinned().waitFor({ state: 'hidden' })
    await button(first).click()
    await page.getByText('回执 ' + follow, { exact: true }).waitFor()
    await menu(recent(), first)
    await action('归档')
    await recent().getByRole('button', { name: first, exact: true }).waitFor({ state: 'hidden' })
    page = await reopen()
    await button('已归档对话').click()
    await row(archived(), first).waitFor()
    await page.keyboard.press('Control+k')
    const search = page.getByRole('dialog', { name: '搜索对话' })
    await search.getByRole('combobox').fill(first)
    await search.getByRole('option', { name: new RegExp(first + '.*已归档') }).click()
    await page.getByText('这段对话已归档。').waitFor()
    await page.getByText('回执 ' + first, { exact: true }).waitFor()
    await button('取消归档').click()
    await row(archived(), first).waitFor({ state: 'hidden' })
    await button('返回最近对话').click()
    await row(recent(), first).waitFor()
    await menu(recent(), first)
    await action('删除')
    const dialog = page.getByRole('dialog', { name: '删除对话' })
    assert.ok(await dialog.getByRole('button', { name: '取消' }).evaluate(el => el === document.activeElement))
    await dialog.getByRole('button', { name: '取消' }).click()
    assert.equal((await callTestExecutor(workspace, { Show: { task: turn2 } })).state, 'completed')
    await menu(recent(), first)
    await action('删除')
    await dialog.getByRole('button', { name: '删除对话', exact: true }).click()
    await dialog.waitFor({ state: 'hidden' })
    await row(recent(), first).waitFor({ state: 'hidden' })
    page = await reopen()
    await row(recent(), other).waitFor()
    await page.keyboard.press('Control+k')
    const searchAfter = page.getByRole('dialog', { name: '搜索对话' })
    await searchAfter.getByRole('combobox').fill(first)
    await searchAfter.getByText('没有匹配的会话').waitFor()
    await page.keyboard.press('Escape')
    const refresh = await callTestExecutor(workspace, { Refresh: { after: null, task: null } })
    assert.ok(!refresh.tasks.some(task => task.id === turn1 || task.id === turn2))
    assert.ok(refresh.tasks.some(task => task.id === keep))
    console.log(JSON.stringify({ history: 'pin, unpin, archive, restore and confirmed deletion',
      turnsDeleted: 2, siblingPreserved: true, persistedAcrossRestart: true }))
    return page
  } finally {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

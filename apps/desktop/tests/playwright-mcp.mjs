// Optional Windows acceptance with the official MCP server and a fresh Edge profile.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { access, mkdir, mkdtemp, readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { stopTestExecutor, testWindow } from './webview.mjs'

const repo = fileURLToPath(new URL('../../../', import.meta.url))
const cli = path.resolve(process.env.LUNIMA_PLAYWRIGHT_MCP_CLI ||
  path.join(repo, 'target/playwright-mcp-acceptance/node_modules/@playwright/mcp/cli.js'))
const binary = process.env.LUNIMA_DESKTOP_BINARY || path.join(repo, 'target/release/lunima-desktop.exe')
await Promise.all([access(cli), access(binary)])
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-browser-'))
const workspace = path.join(directory, 'workspace')
const project = path.join(directory, 'documents')
await mkdir(project)
const marker = 'Verified reference ' + randomUUID()
const delivered = '网页核对完成，已创建来源笔记。'
const filename = '来源笔记.md'
const button = (page, name) => page.getByRole('button', {name, exact:true})
const errors = []
const desktop = testWindow(binary, directory, workspace, e => errors.push(e.message))
const writes = []
const receiptId = randomUUID()
const website = createServer(async (req, res) => {
  if (req.method === 'GET' && req.url === '/form') {
    return res.writeHead(200, {'content-type':'text/html; charset=utf-8'}).end(
      '<form method="post" action="/receipt"><label>主题<input name="subject" type="text"></label>' +
      '<label>备注<textarea name="message"></textarea></label><button type="submit">提交</button></form>')
  }
  if (req.method === 'POST' && req.url === '/receipt') {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    writes.push([...new URLSearchParams(Buffer.concat(chunks).toString('utf8'))])
    return res.writeHead(201, {'content-type':'text/html; charset=utf-8'}).end('<p>登记回执 ' + receiptId + '</p>')
  }
  if (req.url === '/frame') return res.writeHead(200, {'content-type':'text/html'}).end('<p>Frame-only marker</p>')
  if (req.url !== '/reference') return res.writeHead(404).end()
  res.writeHead(200, {'content-type':'text/html; charset=utf-8'})
  res.end('<main><h1>Public reference</h1><p>' + marker + '</p></main><iframe src="/frame"></iframe>' +
    '<script>document.querySelector("main").textContent = "Script-only marker"</script>')
})
async function listen(server) {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  return server.address().port
}
const origin = 'http://127.0.0.1:' + await listen(website)
const url = origin + '/reference'
const goal = '读取 ' + url + ' ，把核对到的参考编号和来源网址存为来源笔记.md。'
const formUrl = origin + '/form'
const formAction = origin + '/receipt'
const formFields = {subject:'资料复核', message:'明细 + 预览\n保留 & 符号'}
const formGoal = '在 ' + formUrl + ' 填写资料复核和明细，提交前给我看。'
const declineGoal = '准备第二份资料复核，我要检查后拒绝。'
function formDecision(state, last) {
  assert.ok(state.plugins.browser.includes('prepare_form'))
  assert.ok(state.plugins.browser.includes('submit_form'))
  if (!last) return {action:'use_plugin',plugin:'browser',operation:'prepare_form',arguments:{url:formUrl,fields:{}}}
  const evidence = JSON.parse(last.result)
  if (last.request === 'prepare_form' && !evidence.draft_id) {
    assert.deepEqual(evidence.fields.map(field => field.name).sort(), ['message','subject'])
    return {action:'use_plugin',plugin:'browser',operation:'prepare_form',arguments:{url:formUrl,fields:formFields}}
  }
  if (last.request === 'prepare_form') {
    const {draft_id, url, action, fields} = evidence
    assert.equal(url, formUrl)
    assert.equal(action, formAction)
    assert.deepEqual(fields, formFields)
    return {action:'use_plugin',plugin:'browser',operation:'submit_form',arguments:{draft_id,url,action,fields}}
  }
  assert.equal(last.request, 'submit_form')
  assert.equal(evidence.status, 201)
  assert.equal(evidence.url, formAction)
  assert.ok(evidence.snapshot.includes(receiptId))
  return {action:'answer',text:evidence.snapshot.trim()}
}
const steps = []
const model = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/chat/completions')
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const messages = JSON.parse(Buffer.concat(chunks)).messages
    const state = JSON.parse(messages.at(-1).content)
    const last = state.plugin_results[0]
    let action
    if ([formGoal,declineGoal].includes(state.goal)) {
      action = formDecision(state, last)
    } else if (!last) {
      assert.equal(state.goal, goal)
      assert.deepEqual(state.plugins.browser, ['navigate'])
      action = {action:'use_plugin',plugin:'browser',operation:'navigate',arguments:{url}}
    } else if (last.request === 'navigate') {
      assert.equal(last.plugin, 'browser')
      const evidence = JSON.parse(last.result)
      assert.equal(evidence.url, url)
      assert.doesNotMatch(evidence.snapshot, /Frame-only marker|Script-only marker/)
      const observed = evidence.snapshot.split('\n').find(line => line.includes(marker))
      assert.ok(observed, 'the random reference must come from the page read by Edge')
      action = {action:'use_plugin',plugin:'workspace_files',operation:'create_document',
        arguments:{name:filename,text:observed.trim() + '\n\n' + evidence.url + '\n'}}
    } else {
      assert.equal(last.plugin, 'workspace_files')
      assert.equal(JSON.parse(last.result).created, filename)
      action = {action:'answer',text:delivered}
    }
    steps.push(action.operation ?? action.action)
    res.writeHead(200, {'content-type':'application/json'}).end(JSON.stringify({
      choices:[{message:{role:'assistant',tool_calls:[{id:randomUUID(),type:'function',
        function:{name:'lunima_decide',arguments:JSON.stringify(action)}}]}}]
    }))
  } catch (error) {
    errors.push(String(error))
    res.writeHead(500).end()
  }
})
let mcp
try {
  const modelPort = await listen(model)
  const probe = net.createServer()
  const port = await listen(probe)
  await new Promise(resolve => probe.close(resolve))
  const endpoint = 'http://127.0.0.1:' + port + '/mcp'
  mcp = spawn(process.execPath, [cli, '--config', path.join(repo, 'apps/desktop/playwright-mcp.json'),
    '--host','127.0.0.1','--port',String(port),'--isolated','--allowed-origins',origin,
    '--snapshot-mode','none','--codegen','none','--no-webmcp'], {cwd:directory,windowsHide:true,stdio:'inherit'})
  await once(mcp, 'spawn')
  const deadline = Date.now() + 15000
  while (true) {
    const socket = net.createConnection(port, '127.0.0.1')
    try { await once(socket, 'connect'); break }
    catch (error) { if (mcp.exitCode != null || Date.now() >= deadline) throw error }
    finally { socket.destroy() }
    await sleep(100)
  }
  const page = await desktop.launch()
  await page.evaluate(port => window.__TAURI_INTERNALS__.invoke('integration', {command:{
    action:'save_model', id:null, name:'浏览器验收', base_url:'http://127.0.0.1:' + port + '/v1',
    api_key:null, models:['browser-fixture']
  }}), modelPort)
  await button(page, '设置').click()
  await button(page, '浏览器工具').click()
  await page.getByLabel('本机 Playwright MCP 地址', {exact:true}).fill(endpoint)
  await page.getByLabel('允许的网站来源', {exact:true}).fill(origin)
  await button(page, '保存浏览器授权').click()
  await page.getByText('已保存此对话的浏览器授权。', {exact:true}).waitFor()
  await button(page, '关闭设置').click()
  const helper = fileURLToPath(new URL('./window.ps1', import.meta.url))
  await Promise.all([
    promisify(execFile)('powershell.exe', ['-NoProfile','-File',helper,'-ProcessId',String(desktop.process.pid),'-PickFolder',project],
      {windowsHide:true,timeout:18000}),
    button(page, '打开文件夹').click()
  ])
  await button(page, '设为此对话的工作目录').click()
  await button(page, '撤销此对话的目录授权').waitFor()
  await page.getByRole('textbox', {name:'消息',exact:true}).fill(goal)
  await button(page, '发送消息').click()
  const review = page.getByRole('region', {name:'插件操作确认'})
  await review.getByText(filename, {exact:true}).waitFor({timeout:45000})
  await assert.rejects(access(path.join(project,filename)), {code:'ENOENT'})
  await review.getByRole('button', {name:'允许执行'}).click()
  await page.getByText(delivered, {exact:true}).waitFor()
  const saved = await readFile(path.join(project,filename),'utf8')
  assert.ok(saved.includes(marker) && saved.includes(url))
  assert.deepEqual(steps, ['navigate','create_document','answer'])
  await page.locator('main .task-state.state-completed').waitFor()
  await button(page, '设置').click()
  await button(page, '浏览器工具').click()
  await page.getByRole('checkbox', {name:'允许填写和提交表单', exact:true}).check()
  await button(page, '保存浏览器授权').click()
  await page.getByText('已保存此对话的浏览器授权。', {exact:true}).waitFor()
  await button(page, '关闭设置').click()
  async function prepare(goal) {
    await page.getByRole('textbox', {name:'消息',exact:true}).fill(goal)
    await button(page, '发送消息').click()
    const card = page.getByRole('region', {name:'表单提交确认'}).filter({has:button(page, '确认提交表单')})
    await card.getByText(formAction, {exact:true}).waitFor({timeout:60000})
    await card.getByText(formUrl, {exact:true}).waitFor()
    const fields = card.getByRole('region', {name:'表单字段'})
    for (const [name, value] of Object.entries(formFields)) {
      assert.equal(await fields.getByText(name, {exact:true}).locator('xpath=following-sibling::dd[1]').textContent(), value)
    }
    return card
  }
  const firstForm = await prepare(formGoal)
  assert.equal(writes.length, 0)
  await firstForm.getByRole('button', {name:'确认提交表单'}).click()
  await page.getByText('登记回执 ' + receiptId, {exact:true}).waitFor()
  await page.locator('main .task-state.state-completed').waitFor()
  const secondForm = await prepare(declineGoal)
  await secondForm.getByRole('button', {name:'拒绝提交表单'}).click()
  await page.getByRole('button',{name:'结束本轮'}).waitFor()
  assert.deepEqual(writes, [[['subject',formFields.subject],['message',formFields.message.replace('\n','\r\n')]]])
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({result:'passed', browser:'Edge', steps, formPosts:writes.length, receiptId, artifact:path.join(project,filename)}))
} finally {
  await desktop.closeWindow()
  await stopTestExecutor(workspace)
  if (mcp && mcp.exitCode === null && mcp.signalCode === null) {
    const exit = once(mcp, 'exit')
    mcp.kill()
    await exit
  }
  for (const server of [website, model]) {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
  if (errors.length) console.error(errors)
}

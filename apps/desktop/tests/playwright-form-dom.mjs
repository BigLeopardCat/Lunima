// Windows acceptance with official Playwright MCP 0.0.86 and a fresh Edge profile.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { access, mkdtemp, readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'

const repo = fileURLToPath(new URL('../../../', import.meta.url))
const cli = path.resolve(process.env.LUNIMA_PLAYWRIGHT_MCP_CLI ||
  path.join(repo, 'target/playwright-mcp-acceptance/node_modules/@playwright/mcp/cli.js'))
const script = await readFile(path.join(repo, 'apps/desktop/src-tauri/src/browser_mcp/form_dom.js'), 'utf8')
await access(cli)
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-form-dom-'))
const html = { 'content-type': 'text/html; charset=utf-8' }
const foreignRequests = []
const siteRequests = []
const postHeaders = []
const foreign = createServer((req, res) => {
  foreignRequests.push({ method: req.method, url: req.url })
  res.writeHead(200, html).end('<p>Unexpected foreign receipt</p>')
})

async function listen(server) {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  return server.address().port
}

const foreignUrl = `http://127.0.0.1:${await listen(foreign)}/forwarded`
const routes = new Map([
  ['/form', '/receipt'],
  ['/changed', '/receipt'],
  ['/hidden', '/receipt'],
  ['/external', '/receipt'],
  ['/account', '/receipt'],
  ['/incomplete', '/receipt'],
  ['/foreign-action', foreignUrl],
  ['/foreign-redirect', '/redirect-foreign'],
  ['/local-redirect', '/redirect-local'],
  ['/missing-receipt', '/write-without-receipt'],
  ['/challenge', '/unauthorized'],
  ['/large-response', '/large-receipt'],
])
const extraFields = new Map([
  ['/hidden', '<input type="hidden" name="hidden" value="x">'],
  ['/account', '<label>User name <input name="other"></label>'],
])
const site = createServer(async (req, res) => {
  const chunks = []
  for await (const chunk of req) chunks.push(chunk)
  const body = Buffer.concat(chunks).toString('utf8')
  siteRequests.push({ method: req.method, url: req.url, body })
  if (req.method === 'POST') {
    postHeaders.push({ cookie: req.headers.cookie, authorization: req.headers.authorization, type: req.headers['content-type'] })
    if (req.url === '/redirect-foreign') return res.writeHead(307, { location: foreignUrl }).end()
    if (req.url === '/redirect-local') return res.writeHead(303, { location: '/thanks' }).end()
    if (req.url === '/write-without-receipt') return res.destroy()
    if (req.url === '/unauthorized') return res.writeHead(401, { 'www-authenticate': 'Basic realm="fixture"' }).end()
    if (req.url === '/large-receipt') return res.writeHead(200, html).end('<p>' + 'x'.repeat(130_000) + '</p>')
    if (req.url === '/receipt') {
      return res.writeHead(201, html).end('<main>Received fixture 28</main>' +
        '<script>document.body.innerText = "Page script ran"</script>')
    }
  }
  if (req.method === 'GET') {
    if (req.url === '/redirect-page') return res.writeHead(302, { location: foreignUrl }).end()
    if (req.url === '/thanks') return res.writeHead(200, html).end('<p>Unexpected redirect receipt</p>')
    if (routes.has(req.url)) {
      res.setHeader('set-cookie', 'fixture_browser_only=1; Path=/; SameSite=Strict')
      return res.writeHead(200, html).end(`<form id="fixture" method="post" action="${routes.get(req.url)}">
        <label>Subject <input type="text" name="subject"></label>
        <label>Message <textarea name="message"></textarea></label>
        <button type="submit">Send</button>${extraFields.get(req.url) ?? ''}</form>`
        + (req.url === '/external' ? '<input name="outside" form="fixture">' : '')
        // A fixture script and foreign image must have no effect on the form or the receipt.
        + `<script>document.forms[0].action = '/unexpected'</script><img src="${foreignUrl}">`)
    }
  }
  res.writeHead(404).end()
})
const origin = `http://127.0.0.1:${await listen(site)}`
const probe = net.createServer()
const mcpPort = await listen(probe)
await new Promise(resolve => probe.close(resolve))
const endpoint = `http://127.0.0.1:${mcpPort}/mcp`
const mcp = spawn(process.execPath, [cli, '--config', path.join(repo, 'apps/desktop/playwright-mcp.json'),
  '--host', '127.0.0.1', '--port', String(mcpPort), '--isolated', '--allowed-origins', origin,
  '--snapshot-mode', 'none', '--codegen', 'none', '--no-webmcp'],
{ cwd: directory, windowsHide: true, stdio: 'inherit' })

const protocol = '2025-11-25'
const headers = { 'content-type': 'application/json', accept: 'application/json, text/event-stream' }

async function session(test) {
  const current = { ...headers }
  async function request(method, params, notification = false) {
    const id = randomUUID()
    const response = await fetch(endpoint, { method: 'POST', headers: current, signal: AbortSignal.timeout(30_000),
      body: JSON.stringify({ jsonrpc: '2.0', ...(!notification && { id }), method, params }) })
    if (notification) {
      assert.equal(response.status, 202)
      return
    }
    assert.equal(response.status, 200)
    if (method === 'initialize') {
      current['mcp-session-id'] = response.headers.get('mcp-session-id')
      assert.ok(current['mcp-session-id'])
      current['mcp-protocol-version'] = protocol
    }
    const text = await response.text()
    const data = text.startsWith('{') ? text : text.split('\n').find(line => line.startsWith('data: '))?.slice(6)
    assert.ok(data, text)
    const reply = JSON.parse(data)
    assert.equal(reply.id, id)
    assert.equal(reply.error, undefined, text)
    return reply.result
  }

  const initialized = await request('initialize', { protocolVersion: protocol, capabilities: {},
    clientInfo: { name: 'Lunima native form acceptance', version: '1.0.0' } })
  assert.equal(initialized.serverInfo.name, 'Playwright')
  assert.equal(initialized.serverInfo.version, '1.66.0-alpha-2026-11-18')
  await request('notifications/initialized', undefined, true)
  try {
    await test(async code => {
      const reply = await request('tools/call', { name: 'browser_run_code_unsafe', arguments: { code } })
      assert.equal(reply.content.length, 1)
      const log = reply.content[0].text
      assert.notEqual(reply.isError, true, log)
      assert.ok(log.startsWith('### Result\n'), log)
      return JSON.parse(log.split('\n')[1])
    })
  } finally {
    await fetch(endpoint, { method: 'DELETE', headers: current, signal: AbortSignal.timeout(5000) })
  }
}

const values = { subject: 'Testing ◇+% & " \\ `); throw 1; //', message: '甲\n乙' }
const expectedBody = 'subject=Testing+%E2%97%87%2B%25+%26+%22+%5C+%60%29%3B+throw+1%3B+%2F%2F&message=%E7%94%B2%0D%0A%E4%B9%99'
const postRequests = () => siteRequests.filter(request => request.method === 'POST')
// Keep model input as data just as the Rust transport does.
const run = (evaluate, args) => evaluate(`async (page) => (${script})(page, JSON.parse(${JSON.stringify(JSON.stringify(args))}))`)

async function prepare(evaluate, pathname, fields = values) {
  const draft = { page: origin + pathname, id: randomUUID(), values: fields }
  const result = await run(evaluate, { ...draft, mode: 'prepare' })
  // Rust's JSON maps order these object keys differently from the browser's preparation result.
  const form = result.form && { action: result.form.action, fields: result.form.fields.map(({ name, label }) => ({ label, name })) }
  return { result, submit: () => run(evaluate, { ...draft, mode: 'submit', form }) }
}

try {
  await once(mcp, 'spawn')
  const deadline = Date.now() + 15_000
  while (true) {
    const socket = net.createConnection(mcpPort, '127.0.0.1')
    try { await once(socket, 'connect'); break }
    catch (error) { if (mcp.exitCode != null || Date.now() >= deadline) throw error }
    finally { socket.destroy() }
    await sleep(100)
  }

  const form = { action: origin + '/receipt', fields: [{ name: 'subject', label: 'Subject' }, { name: 'message', label: 'Message' }] }
  await session(async evaluate => {
    const discovered = await run(evaluate, { page: origin + '/form', mode: 'inspect', id: randomUUID(), values: null })
    assert.deepEqual(discovered, { state: 'prepared', form })
  })
  await session(async evaluate => {
    const { result, submit } = await prepare(evaluate, '/form')
    assert.deepEqual(result, { state: 'prepared', form })
    assert.deepEqual(postRequests(), [])
    assert.deepEqual(await submit(), { state: 'complete', status: 201,
      page: { url: origin + '/receipt', snapshot: 'Received fixture 28', truncated: false } })
    assert.deepEqual(await submit(), { state: 'rejected' })
  })
  await session(async evaluate => {
    const { result, submit } = await prepare(evaluate, '/changed')
    assert.deepEqual(result, { state: 'prepared', form })
    assert.equal(await evaluate('(page) => page.evaluate(() => { document.querySelector("textarea").value = "altered"; return true; })'), true)
    assert.deepEqual(await submit(), { state: 'rejected' })
  })
  for (const pathname of ['/hidden', '/external', '/account', '/incomplete', '/foreign-action', '/redirect-page']) {
    const fields = pathname === '/incomplete' ? { subject: 'Missing message' } : values
    await session(async evaluate => {
      assert.deepEqual((await prepare(evaluate, pathname, fields)).result, { state: 'rejected' }, pathname)
    })
  }
  assert.deepEqual(postRequests(), [{ method: 'POST', url: '/receipt', body: expectedBody }])

  for (const pathname of ['/foreign-redirect', '/local-redirect', '/missing-receipt', '/challenge', '/large-response']) {
    await session(async evaluate => {
      const { result, submit } = await prepare(evaluate, pathname)
      assert.equal(result.state, 'prepared')
      assert.deepEqual(await submit(), { state: 'uncertain' }, pathname)
      assert.deepEqual(await submit(), { state: 'rejected' }, pathname)
    })
  }
  assert.deepEqual(postRequests(), ['/receipt', '/redirect-foreign', '/redirect-local', '/write-without-receipt', '/unauthorized', '/large-receipt']
    .map(url => ({ method: 'POST', url, body: expectedBody })))
  assert.equal(siteRequests.filter(request => request.url === '/thanks').length, 0)
  assert.deepEqual(foreignRequests, [])
  assert.deepEqual(postHeaders, postRequests().map(() => ({
    cookie: undefined, authorization: undefined, type: 'application/x-www-form-urlencoded',
  })))
  console.log(JSON.stringify({ result: 'passed', browser: 'Edge', posts: postRequests().map(request => request.url),
    foreignRequests: foreignRequests.length, directory }))
} finally {
  if (mcp.exitCode === null && mcp.signalCode === null) {
    const exited = once(mcp, 'exit')
    if (mcp.kill()) await exited
  }
  for (const server of [site, foreign]) {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import net from 'node:net'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { chromium } from 'playwright-core'

// Await the result of each IPC round trip before polling its value again.
export async function waitForIpc(page, check, argument) {
  const deadline = Date.now() + 15000
  while (!await page.evaluate(check, argument)) {
    if (Date.now() >= deadline) throw Error('Timed out waiting for the desktop IPC condition')
    await sleep(40)
  }
}

export function testWindow(binary, directory, workspace, onError = () => {}) {
  let app, browser
  async function startWebView() {
    const socket = net.createServer()
    socket.listen(0, '127.0.0.1')
    await once(socket, 'listening')
    const port = socket.address().port
    await new Promise(resolve => socket.close(resolve))
    app = spawn(binary, ['--workspace', workspace], {
      env: { ...process.env, WEBVIEW2_USER_DATA_FOLDER: path.join(directory, 'profile'),
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + port },
      stdio: ['ignore', 'ignore', 'inherit'],
    })
    await once(app, 'spawn')
    const deadline = Date.now() + 45000
    const url = 'http://127.0.0.1:' + port
    while (Date.now() < deadline) {
      if (app.exitCode !== null || app.signalCode) {
        throw Error('Desktop exited during WebView2 startup: ' + (app.signalCode || app.exitCode))
      }
      try {
        const response = await fetch(url + '/json/version', {signal: AbortSignal.timeout(1500)})
        if (response.ok && (await response.json()).webSocketDebuggerUrl) return url
      } catch { /* WebView2 is starting. */ }
      await sleep(100)
    }
    return null
  }
  async function launch() {
    let url = await startWebView()
    if (!url) {
      console.warn('WebView2 debugging endpoint unavailable after 45s; relaunching the isolated test window', {pid: app.pid, directory})
      await closeWindow()
      url = await startWebView()
      if (!url) throw Error('WebView2 was not ready after two launches in ' + directory)
    }
    browser = await chromium.connectOverCDP(url)
    const context = browser.contexts()[0]
    const page = context.pages()[0] || await context.waitForEvent('page')
    page.setDefaultTimeout(15000)
    page.on('pageerror', onError)
    await page.getByText('已连接', { exact: true }).waitFor()
    return page
  }
  async function closeWindow() {
    if (app && app.exitCode === null && app.signalCode === null) {
      const exited = once(app, 'exit')
      app.kill()
      await exited
    }
    await browser?.close().catch(() => {})
    browser = undefined
  }
  return { launch, closeWindow, get process() { return app } }
}

// The caller owns this new, isolated workspace and its executor.
export async function callTestExecutor(workspace, command) {
  const {address, token} = JSON.parse(await readFile(path.join(workspace, 'endpoint.json'), 'utf8'))
  if (!/^127\.0\.0\.1:\d+$/.test(address)) throw Error('Expected the isolated loopback executor')
  const socket = net.createConnection(Number(address.split(':')[1]), '127.0.0.1')
  socket.setTimeout(5000, () => socket.destroy(Error('Local executor timed out')))
  try {
    await once(socket, 'connect')
    socket.end(JSON.stringify({token, command}) + '\n')
    const chunks = []
    for await (const chunk of socket) chunks.push(chunk)
    const {result, error} = JSON.parse(Buffer.concat(chunks).toString('utf8'))
    if (error) throw Error(error)
    return result
  } finally { socket.destroy() }
}

export async function stopTestExecutor(workspace) {
  const endpoint = await readFile(path.join(workspace, 'endpoint.json'), 'utf8').catch(() => null)
  if (!endpoint) return
  const { pid } = JSON.parse(endpoint)
  if (Number.isSafeInteger(pid) && pid > 1) {
    try { process.kill(pid) } catch (error) { if (error.code !== 'ESRCH') throw error }
  }
}

export async function startFixtureExecutor(fixture, workspace) {
  const worker = spawn(path.resolve(fixture), ['--ignored', '--exact', 'api_worker'], {
    env: { ...process.env, LUNIMA_API_TEST_ROOT: workspace }, windowsHide: true,
    stdio: ['ignore', 'ignore', 'inherit'],
  })
  await once(worker, 'spawn')
  async function stop() {
    if (worker.exitCode !== null || worker.signalCode !== null) return
    const exited = once(worker, 'exit')
    worker.kill()
    await exited
  }
  const deadline = Date.now() + 15000
  try {
    while (true) {
      if (worker.exitCode !== null) throw Error('Fixture worker exited during startup')
      try { await callTestExecutor(workspace, 'Ping'); return stop }
      catch (error) { if (Date.now() > deadline) throw error }
      await sleep(80)
    }
  } catch (error) {
    await stop()
    throw error
  }
}

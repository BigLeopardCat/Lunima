import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import net from 'node:net'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { chromium } from 'playwright-core'

export function testWindow(binary, directory, workspace, onError = () => {}) {
  let app, browser
  async function launch() {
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
    const deadline = Date.now() + 30000
    const url = 'http://127.0.0.1:' + port
    while (true) {
      if (app.exitCode !== null) throw Error('Desktop exited with code ' + app.exitCode)
      try {
        const response = await fetch(url + '/json/version')
        if (response.ok) break
      } catch { /* WebView2 is starting. */ }
      if (Date.now() > deadline) throw Error('WebView2 was not ready in ' + directory)
      await sleep(100)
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
export async function stopTestExecutor(workspace) {
  const endpoint = await readFile(path.join(workspace, 'endpoint.json'), 'utf8').catch(() => null)
  if (!endpoint) return
  const { pid } = JSON.parse(endpoint)
  if (Number.isSafeInteger(pid) && pid > 1) {
    try { process.kill(pid) } catch (error) { if (error.code !== 'ESRCH') throw error }
  }
}

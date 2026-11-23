import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { access, mkdir, mkdtemp, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { stopTestExecutor, testWindow } from './webview.mjs'

const [previous, updated, reportDir] = process.argv.slice(2)
assert.ok(previous && updated && reportDir, 'Pass the previous EXE, updated EXE, and directory for the native frame report.')
await Promise.all([access(previous), access(updated), mkdir(reportDir, { recursive: true })])
const frameProbe = fileURLToPath(new URL('./window-frame.ps1', import.meta.url))
const titleProbe = fileURLToPath(new URL('./window.ps1', import.meta.url))

function powershell(script, pid, ...args) {
  const result = spawnSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', script,
    '-ProcessId', String(pid), ...args], { timeout: 30000, windowsHide: true, encoding: 'utf8' })
  if (result.error) throw result.error
  if (result.status !== 0) throw Error((result.stderr || result.stdout).trim())
  return result.stdout.trim()
}

async function exercise(binary, label) {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-native-frame-'))
  const workspace = path.join(directory, 'workspace')
  const desktop = testWindow(path.resolve(binary), directory, workspace)
  try {
    const page = await desktop.launch()
    const button = name => page.getByRole('button', { name, exact: true })
    const viewport = () => page.evaluate(() => ({ width: innerWidth, height: innerHeight }))
    const before = await viewport()
    const chrome = await page.locator('.window-bar').evaluate(el => ({ titleHeight: el.getBoundingClientRect().height,
      railWidth: document.querySelector('.activity-bar').getBoundingClientRect().width,
      listWidth: document.querySelector('#conversation-list').getBoundingClientRect().width,
      firstButton: el.querySelector('button')?.getAttribute('aria-label') }))
    const screenshot = path.resolve(reportDir, label + '.png')
    const native = JSON.parse(powershell(frameProbe, desktop.process.pid, '-Screenshot', screenshot, '-Resize'))
    await writeFile(path.join(reportDir, label + '.json'), JSON.stringify({ chrome, ...native }, null, 2))
    await page.waitForFunction(({ width, height }) => innerWidth < width - 12 && innerHeight < height - 10, before)
    const resized = await viewport()
    const drag = await page.locator('.drag-space').first().evaluate(el => {
      const { x, y, width, height } = el.getBoundingClientRect()
      return [x + width / 2, y + height / 2].map(value => String(Math.round(value * devicePixelRatio)))
    })
    powershell(titleProbe, desktop.process.pid, '-X', drag[0], '-Y', drag[1])
    await button('最大化窗口').click()
    await button('还原窗口').waitFor()
    await page.waitForFunction(({ width, height }) => innerWidth > width && innerHeight > height, resized)
    await button('还原窗口').click()
    await button('最大化窗口').waitFor()
    await page.waitForFunction(({ width, height }) => innerWidth === width && innerHeight === height, resized)
    return { ...native, chrome, before, resized, screenshot, titleDrag: true, maximizeRestore: true }
  } finally {
    try { await desktop.closeWindow() } finally { await stopTestExecutor(workspace) }
  }
}

const baseline = await exercise(previous, 'previous-native-frame')
const candidate = await exercise(updated, 'updated-native-frame')
const report = { baseline, candidate }
await writeFile(path.join(reportDir, 'comparison.json'), JSON.stringify(report, null, 2))
assert.equal(candidate.windows, baseline.windows)
assert.equal(candidate.frame.dpi, baseline.frame.dpi)
assert.deepEqual(candidate.chrome, { titleHeight: 32, railWidth: 42, listWidth: 218, firstButton: '会话列表' })
if (!candidate.frame.borderAttribute.startsWith('unavailable')) assert.equal(candidate.frame.borderAttribute, '0xFFFFFFFE')
const edgeColors = {}
for (const side of ['left', 'right', 'bottom']) {
  const oldEdge = baseline.frame.edges[side]
  const newEdge = candidate.frame.edges[side]
  assert.ok([-3, -2, -1].every(offset => newEdge[offset].backdropFraction >= .99), `${side} exterior includes a visible native frame`)
  assert.ok(newEdge[0].backdropFraction < .01, `${side} client edge was not captured`)
  edgeColors[side] = { previous: oldEdge[-1].color, updated: newEdge[-1].color, backdrop: candidate.frame.backdrop }
}
console.log(JSON.stringify({ windows: candidate.windows, dpi: candidate.frame.dpi, edgeColors,
  titleDrag: candidate.titleDrag, maximizeRestore: candidate.maximizeRestore, resized: candidate.resized,
  report: path.resolve(reportDir, 'comparison.json') }))

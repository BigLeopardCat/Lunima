import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { access, mkdir, mkdtemp } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { startFixtureExecutor, testWindow } from './webview.mjs'

const [executorFixture, desktopFixture] = process.argv.slice(2)
assert.ok(executorFixture && desktopFixture, 'Pass the api_only and lunima-desktop test executables printed by Cargo --no-run.')
const binary = process.env.LUNIMA_DESKTOP_BINARY || fileURLToPath(new URL('../../../target/debug/lunima-desktop.exe', import.meta.url))
await Promise.all([access(executorFixture), access(desktopFixture), access(binary)])
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-qq-media-'))
const workspace = path.join(directory, 'workspace')
await mkdir(workspace)
const errors = []
const desktop = testWindow(binary, directory, workspace, error => errors.push(error.message))
// Use the isolated executor so the WebView tests the real desktop settings IPC
// without starting the QQ gateway for the synthetic, locally seeded account.
const stopWorker = await startFixtureExecutor(executorFixture, workspace)
try {
  execFileSync(path.resolve(desktopFixture), ['--ignored', '--exact', 'integrations::qq::plugin::uploads::tests::qq_media_webview_fixture'], {
    env: { ...process.env, LUNIMA_QQ_MEDIA_TEST_ROOT: workspace },
    windowsHide: true, timeout: 15000, stdio: 'inherit',
  })
  const page = await desktop.launch()
  const button = name => page.getByRole('button', { name, exact: true })
  const panel = page.getByRole('dialog', { name: '设置' })
  const picker = panel.getByLabel('选择 QQ 素材', { exact: true })
  const invoke = command => page.evaluate(c => window.__TAURI_INTERNALS__.invoke('integration', { command: c }), command)
  const status = async () => (await invoke({ action: 'status' })).qq
  await button('设置').click()
  await button('QQ 机器人').click()
  await panel.getByText('QQ 素材', { exact: true }).click()
  const { upload_revision: revision, uploads: startingUploads } = await status()
  assert.ok(revision)
  assert.deepEqual(startingUploads, [])
  const fixtures = [
    { name: 'fixture.png', mimeType: 'image/png', buffer: Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9WlKviMAAAAASUVORK5CYII=', 'base64') },
    { name: 'fixture.mp4', mimeType: 'video/mp4', buffer: Buffer.from('video fixture') },
    { name: 'fixture.mp3', mimeType: 'audio/mpeg', buffer: Buffer.from('audio fixture') },
    { name: 'fixture.txt', mimeType: 'text/plain', buffer: Buffer.from('local bytes only') },
  ]
  for (const file of fixtures) {
    await picker.setInputFiles(file)
    const row = panel.getByRole('listitem').filter({ hasText: file.name })
    await row.waitFor()
    const { uploads, upload_revision } = await status()
    const item = uploads.find(entry => entry.name === file.name)
    assert.equal(upload_revision, revision)
    assert.equal(item.size_bytes, file.buffer.length)
    assert.ok(item.expires_at > Date.now() / 1000)
    assert.equal(await row.locator('code').innerText(), item.id)
    assert.deepEqual(Object.keys(item).sort(), ['expires_at', 'id', 'name', 'size_bytes'])
  }
  if (process.env.LUNIMA_SCREENSHOTS) {
    await mkdir(process.env.LUNIMA_SCREENSHOTS, { recursive: true })
    await picker.scrollIntoViewIfNeeded()
    await page.screenshot({ path: path.join(process.env.LUNIMA_SCREENSHOTS, 'settings-qq-media.png') })
  }
  await button('移除 fixture.mp4').click()
  await panel.getByText('QQ 素材已移除。', { exact: true }).waitFor()
  assert.equal((await status()).uploads.some(item => item.name === 'fixture.mp4'), false)
  await button('停用并断开').click()
  await panel.getByText('已停用', { exact: true }).waitFor()
  assert.equal(await picker.isDisabled(), true)
  assert.deepEqual((await status()).uploads, [])
  assert.equal((await status()).upload_revision, null)
  await assert.rejects(invoke({ action: 'stage_qq_media', revision, name: 'stale.txt', data: 'YQ==' }), /QQ 连接或授权已更改/)
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ result: 'passed', workspace, qqMedia: 'four local files, IDs listed, remove, disable invalidates revision' }))
} finally {
  try { await desktop.closeWindow() } finally { await stopWorker() }
}

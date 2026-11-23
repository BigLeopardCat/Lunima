import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { access, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { callTestExecutor, startFixtureExecutor, testWindow } from './webview.mjs'

const fixture = process.argv[2]
assert.ok(fixture, 'Pass the test executable printed by cargo test --locked -p lunima-local --test api_only --no-run.')
const binary = process.env.LUNIMA_DESKTOP_BINARY || fileURLToPath(new URL('../../../target/debug/lunima-desktop.exe', import.meta.url))
await Promise.all([access(fixture), access(binary)])
const directory = await mkdtemp(path.join(os.tmpdir(), 'lunima-plugin-review-'))
const workspace = path.join(directory, 'workspace')
await mkdir(workspace)
await writeFile(path.join(workspace, 'plugin.fixture'), 'first-installation')

// Use the same real Core worker and deterministic provider as the transport test.
const stopWorker = await startFixtureExecutor(fixture, workspace)
const errors = []
const desktop = testWindow(binary, directory, workspace, error => errors.push(error.message))
const call = command => callTestExecutor(workspace, command)
const sideEffects = async () => (await readFile(path.join(workspace, 'sent'), 'utf8').catch(error => {
  if (error.code === 'ENOENT') return ''
  throw error
})).trim().split('\n').filter(Boolean)

try {
  const page = await desktop.launch()
  const review = page.getByRole('region', { name: '插件操作确认' })
  const composer = page.getByRole('textbox', { name: '消息', exact: true })
  const send = async text => {
    await composer.fill(text)
    await page.getByRole('button', { name: '发送消息', exact: true }).click()
  }
  async function submit() {
    const { task } = await call({ Chat: { command_id: randomUUID(), conversation: randomUUID(), profile: randomUUID(),
      model: 'api-fixture', text: 'exercise an installed plugin' } })
    const row = page.getByRole('navigation', { name: '最近对话' }).getByRole('button', { name: /exercise an installed plugin/ })
      .filter({ has: page.getByTitle('等待回应') })
    await row.click()
    await review.getByText('请确认这次插件操作', { exact: true }).waitFor()
    await review.getByText('send', { exact: true }).waitFor()
    assert.deepEqual(JSON.parse(await review.locator('pre').innerText()), { body: { content: 'review this' } })
    const snapshot = await call({ Show: { task } })
    return snapshot.waiting_on.find(item => item.kind === 'action_approval').request
  }

  const approvedOperation = await submit()
  const expectedWrites = [approvedOperation + ' review this']
  assert.deepEqual(await sideEffects(), [])
  await send('继续')
  await page.getByRole('alert').filter({ hasText: '确认执行' }).waitFor()
  assert.deepEqual(await sideEffects(), [])
  await send('确认执行。')
  await page.getByText('confirmed by platform', { exact: true }).waitFor()
  assert.deepEqual(await sideEffects(), expectedWrites)

  await submit()
  await send('拒绝执行')
  await review.getByText('已拒绝这次插件操作', { exact: true }).waitFor()
  assert.deepEqual(await sideEffects(), expectedWrites)
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ result: 'passed', workspace, preview: 'exact operation and arguments', writes: 1,
    accepted: '确认执行', refused: '拒绝执行' }))
} finally {
  try { await desktop.closeWindow() } finally { await stopWorker() }
}

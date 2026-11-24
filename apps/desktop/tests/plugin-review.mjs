import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { access, mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { callTestExecutor, startFixtureExecutor, testWindow, waitForIpc } from './webview.mjs'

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
  const approve = review.getByRole('button', { name: '允许执行', exact: true })
  const decline = review.getByRole('button', { name: '拒绝', exact: true })
  const send = async text => {
    await composer.fill(text)
    await page.getByRole('button', { name: '发送消息', exact: true }).click()
  }
  async function submit() {
    const conversation = randomUUID()
    const profile = randomUUID()
    const { task } = await call({ Chat: { command_id: randomUUID(), conversation, profile,
      model: 'api-fixture', text: 'exercise an installed plugin' } })
    const row = page.getByRole('navigation', { name: '最近对话' }).getByRole('button', { name: /exercise an installed plugin/ })
      .filter({ has: page.getByTitle('等待回应') })
    await row.click()
    await review.getByRole('heading', { name: '确认插件操作' }).waitFor()
    await review.getByText('发送消息', { exact: true }).waitFor()
    await review.getByText('review this', { exact: true }).waitFor()
    assert.equal(await review.locator('pre').isVisible(), false)
    await review.getByText('技术详情', { exact: true }).click()
    await review.getByText('send', { exact: true }).waitFor()
    assert.deepEqual(JSON.parse(await review.locator('pre').innerText()), { body: { content: 'review this' } })
    const snapshot = await call({ Show: { task } })
    const { request } = snapshot.waiting_on.find(item => item.kind === 'action_approval')
    await review.getByText(request, { exact: true }).waitFor()
    await review.getByText('技术详情', { exact: true }).click()
    return { task, request, conversation, profile }
  }

  async function assertAmendment({ task, request }, text) {
    await send(text)
    await page.getByRole('status').filter({ hasText: '已追加指令 · 第 2 版' }).waitFor()
    const snapshot = await call({ Show: { task } })
    assert.equal(snapshot.version, 2)
    assert.ok(snapshot.goal.endsWith(text))
    assert.ok(!snapshot.waiting_on?.some(item => item.request === request))
    const selected = await page.evaluate(async () => {
      const { workspace } = await window.__TAURI_INTERNALS__.invoke('connect')
      return localStorage.getItem('selected:' + workspace)
    })
    assert.equal(selected, task)
    await waitForIpc(page, async task => {
      const snapshot = await window.__TAURI_INTERNALS__.invoke('request', { command: { Show: { task } } })
      return snapshot.state === 'completed'
    }, task)
    assert.deepEqual(await sideEffects(), expectedWrites)
  }

  const approved = await submit()
  const expectedWrites = [approved.request + ' review this']
  assert.deepEqual(await sideEffects(), [])
  await page.reload()
  await approve.waitFor()
  await approve.evaluate(button => { button.click(); button.click() })
  await page.getByText('confirmed by platform', { exact: true }).waitFor()
  await review.waitFor({ state: 'hidden' })
  assert.deepEqual(await sideEffects(), expectedWrites)

  const amended = await submit()
  const oversizedDraft = 'x'.repeat(16001)
  await send(oversizedDraft)
  await page.getByRole('alert').filter({ hasText: 'invalid steering instruction' }).waitFor()
  assert.equal(await composer.inputValue(), oversizedDraft)
  assert.equal((await call({ Show: { task: amended.task } })).waiting_on[0].request, amended.request)
  await assertAmendment(amended, '先给我看一下新文案。')
  await assertAmendment(await submit(), '确认执行。')

  const refused = await submit()
  const revision = '我想先比较两种不同的措辞。'
  await composer.fill(revision)
  await decline.click()
  await review.getByRole('heading', { name: '已拒绝这次操作' }).waitFor()
  assert.equal(await composer.inputValue(), revision)
  assert.equal(await approve.count(), 0)
  assert.deepEqual(await sideEffects(), expectedWrites)
  await page.reload()
  await review.getByRole('heading', { name: '已拒绝这次操作' }).waitFor()

  const newerText = 'a newer turn in this conversation'
  await call({ Chat: { command_id: randomUUID(), conversation: refused.conversation, profile: refused.profile,
    model: 'api-fixture', text: newerText, anchor: refused.task } })
  await page.getByRole('button', { name: '返回最新消息', exact: true }).click()
  await page.getByRole('main').getByText(newerText, { exact: true }).waitFor()
  assert.equal(await approve.count(), 0)
  await page.getByRole('button', { name: '打开待处理任务', exact: true }).click()
  await review.getByRole('heading', { name: '已拒绝这次操作' }).waitFor()
  await assertAmendment(refused, revision)

  assert.deepEqual(await sideEffects(), expectedWrites)
  assert.deepEqual(errors, [])
  console.log(JSON.stringify({ result: 'passed', workspace, preview: 'action summary and collapsed exact arguments', writes: 1,
    clickDecisions: true, textAmendsWithoutApproval: true, draftRetainedOnFailure: true, reopenedOlderTurn: true }))
} finally {
  try { await desktop.closeWindow() } finally { await stopWorker() }
}

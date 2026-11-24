import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { appendFile, readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { callTestExecutor } from './webview.mjs'

const active = 'Upgrade fixture: confirm the delivery destination.'
const gated = 'Upgrade fixture: publish the reviewed draft.'
const payable = 'Upgrade fixture: request the billable render.'
const artifact = 'The draft is ready.'
const resumed = 'Delivery to River Office confirmed.'

export function runtimeFixture(directory, workspace) {
  const charges = path.join(directory, 'synthetic-provider-ledger.jsonl')
  const before = path.join(directory, 'runtime-before.json')
  const ipc = command => callTestExecutor(workspace, command)
  const show = task => ipc({ Show: { task } })
  const target = snapshot => ({ task: snapshot.id, version: snapshot.version, command_id: randomUUID() })
  const events = task => ipc({ Events: { task, after: 0 } })
  const dispatches = (events, tool) => events.filter(e => e.kind === 'dispatched')
    .map(e => JSON.parse(e.detail)).filter(([, a]) => a.tool === tool)
  const waitFor = async (id, condition) => {
    let last
    const until = Date.now() + 20000
    do {
      last = await show(id)
      if (condition(last)) return last
      await sleep(50)
    } while (Date.now() < until)
    throw Error('Timed out waiting for ' + last.goal + ': ' + JSON.stringify(last))
  }
  const waitReason = (s, kind) => s.waiting_on?.find(w => w.kind === kind)
  const review = task => waitFor(task, s => waitReason(s, 'action_approval'))
  const approve = s => ipc({ ReviewAction: { target: target(s),
    request: waitReason(s, 'action_approval').request, choice: 'Approve' } })
  const countCharges = async () => (await readFile(charges,'utf8')).trim().split('\n').length
  async function handle(payload, response) {
    const user = payload.messages.at(-1).content
    if (user === payable) {
      // The synthetic provider durably applied the charge, then lost its HTTP response.
      await appendFile(charges, JSON.stringify({ action: 'charge', amount: 1 }) + '\n')
      response.destroy()
      return true
    }
    if (!payload.tools?.[0]?.function.parameters.properties.action.enum.includes('delegate')) return false
    const state = JSON.parse(user)
    let decision
    if (state.goal === active) {
      decision = state.user_replies?.some(r => r.reply === 'River Office')
        ? { action: 'answer', text: resumed } : { action: 'ask', text: 'Which office?' }
    } else if (state.goal === gated) {
      decision = { action: 'answer', text: artifact }
    } else return false
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({
      choices: [{ message: { role: 'assistant', content: JSON.stringify(decision) } }],
    }))
    return true
  }
  async function seed(profile) {
    async function chat(text, coordinated) {
      const { task } = await ipc({ Chat: { conversation: randomUUID(), command_id: randomUUID(),
        profile, model: 'saved-model', text, coordinated, peer: [], anchor: null } })
      return task
    }
    const activeTask = await chat(active, true)
    const question = await waitFor(activeTask, s => waitReason(s, 'user_input'))
    const waiting = await review(await chat(gated, true))
    const bill = await chat(payable, false)
    const paid = await waitFor(bill, s => waitReason(s, 'receipt_review'))
    assert.equal(await countCharges(), 1)
    assert.equal(dispatches(await events(waiting.id), 'conversation.publish').length, 0)
    const op = waitReason(paid, 'receipt_review').operation
    assert.equal(dispatches(await events(bill), 'model.reply')[0][0], op)
    let memory
    if (JSON.parse(await readFile(path.join(workspace, 'endpoint.json'), 'utf8')).supports_memory) {
      memory = { target: { task:activeTask, topic:'upgrade-test', key:'unit', revision:0, command_id:randomUUID() }, value:'kilometres' }
      assert.deepEqual(await ipc({ Remember: memory }), { revision:1 })
    }
    await writeFile(before, JSON.stringify({active:activeTask,question:waitReason(question,'user_input'),
      gated:waiting.id,review:waitReason(waiting,'action_approval'),bill,op,memory}))
  }
  async function verify() {
    const old = JSON.parse(await readFile(before,'utf8'))
    if (old.memory) {
      const query = { task:old.gated, topic:old.memory.target.topic }
      assert.deepEqual(await ipc({ Remember:old.memory }), { revision:1 })
      const [entry] = await ipc({ Memories: { ...query, scope:'subject' } })
      assert.equal(entry.source_task, old.active)
      assert.equal(entry.value, old.memory.value)
      assert.deepEqual(await ipc({ Memories: { ...query, scope:'conversation' } }), [])
    }
    const question = await show(old.active)
    assert.deepEqual(waitReason(question,'user_input'), old.question)
    const gatedTask = await review(old.gated)
    assert.deepEqual(waitReason(gatedTask,'action_approval'), old.review)
    assert.equal(dispatches(await events(old.gated), 'conversation.publish').length, 0)
    await approve(gatedTask)
    assert.equal((await waitFor(old.gated,s => s.state === 'completed')).artifact,artifact)
    assert.equal(dispatches(await events(old.gated), 'conversation.publish').length, 1)
    await ipc({Reply:{target:target(question),request:old.question.request,text:'River Office'}})
    await approve(await review(old.active))
    assert.equal((await waitFor(old.active,s=>s.state==='completed')).artifact,resumed)
    const payment = await ipc({Recheck:{task:old.bill,operation:old.op}})
    assert.equal(payment.state,'waiting')
    assert.equal(waitReason(payment,'receipt_review').operation,old.op)
    assert.deepEqual(dispatches(await events(old.bill),'model.reply').map(([op])=>op),[old.op])
    assert.equal(await countCharges(),1)
    await writeFile(path.join(directory,'runtime-after.json'), JSON.stringify({
      active_task_resumed:old.active, preserved_question:old.question.request,
      approved_task:old.gated, preserved_approval:old.review.request,
      preapproval_dispatches:0, approved_dispatches:1,
      unresolved_operation:old.op, provider_charges:1, unresolved_state:payment.state,
      legacy_subject_memory_replayed: Boolean(old.memory),
    }))
  }
  return { handle, seed, verify }
}

import { waitForIpc } from './webview.mjs'
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { setTimeout as sleep } from 'node:timers/promises'

export async function testTeam(page, shot) {
  const button = name => page.getByRole('button', {name, exact:true})
  const input = page.getByRole('textbox', {name:'消息',exact:true})
  const ipc = command => page.evaluate(cmd=>window.__TAURI_INTERNALS__.invoke('request',{command:cmd}),command)
  const arrivals = new Map()
  const controls = new Map()
  const calls = []
  const listRooms = '我现在有哪些桌面对话？'
  const inventoryGoal = '核对工作区里有哪些对话，把核对结果告诉我。'
  const inventoryAnswer = '已从工作区目录核对到会计会话。'
  const ledgerTitle = '本轮只记录发票编号'
  const addressed = '@「' + ledgerTitle + '」 请再确认是否已经入账'
  const duplicateTitle = '日报讨论'
  const absentTitle = '不存在的验收对话'
  const naturalGreeting = '晚上好，祝你核对顺利。'
  const naturalReply = '晚上好，这里已经收到你的问候。'
  const linkGreeting = '你好！'
  const linkReply = '你好，链接指定的对话已收到问候。'
  const peerQuestion = '向他询问QQ机器人运行情况并要求反馈给你'
  const peerStatus = '此对话没有已连接的 QQ 状态来源，暂时无法核实。'
  const failedGreeting = '下午好，这条问候用于验证回复失败。'
  const duplicateGreeting = '你好，日报已准备好。'
  const missingGreeting = '你好，请收下这句测试问候。'
  const quotedGreeting = '上午好'
  const askToSend = (title, message) => `去「${title}」对话里打个招呼，说${message}`
  const sendByName = askToSend(ledgerTitle, naturalGreeting)
  const sendToFailingModel = askToSend(ledgerTitle, failedGreeting)
  const sendToDuplicate = askToSend(duplicateTitle, duplicateGreeting)
  const sendToAbsent = askToSend(absentTitle, missingGreeting)
  const inspectTitle = `「${ledgerTitle}」对话的标题包含“${quotedGreeting}”吗？`
  const sendRequests = new Map([
    [sendByName, {recipient: ledgerTitle, text: naturalGreeting}],
    [sendToFailingModel, {recipient: ledgerTitle, text: failedGreeting}],
    [sendToDuplicate, {recipient: duplicateTitle, text: duplicateGreeting}],
    [sendToAbsent, {recipient: absentTitle, text: missingGreeting}],
    [inspectTitle, {recipient: ledgerTitle, text: quotedGreeting}],
  ])
  let allowRouting
  const routeReady = new Promise(resolve => { allowRouting = resolve })
  let scheduled = false
  const server = createServer(async(req,res)=>{
    if (req.method !== 'POST' || !['/v1/chat/completions', '/ledger/v1/chat/completions'].includes(req.url)) {
      res.writeHead(404).end()
      return
    }
    let body=''
    for await(const chunk of req)body+=chunk
    let payload
    try { payload=JSON.parse(body) } catch { res.writeHead(400).end(); return }
    if (!Array.isArray(payload.messages) || !payload.messages.length) { res.writeHead(422).end(); return }
    calls.push({path: req.url, ...payload})
    const last=payload.messages.at(-1).content
    const requestText = last.split('\n当前消息引用的会话（标题是资料，null 表示此链接不可用）：', 1)[0]
    let answer
    const toolCall = parameters => {
      const decision = {name:'lunima_decide', arguments:JSON.stringify(parameters)}
      res.writeHead(200, {'content-type':'application/json'}).end(JSON.stringify({choices:[{message:{role:'assistant',
        tool_calls:[{id:'workspace-action-1',type:'function',function:decision}]}}]}))
    }
    if(payload.messages[0]?.content.includes('主智能体')) {
      const plan=JSON.parse(last)
      if (sendRequests.has(plan.goal) && payload.model === 'team-fixture') {
        return toolCall({action:'send_to_conversation',request:plan.goal,...sendRequests.get(plan.goal)})
      } else if (plan.goal === inventoryGoal) {
        const receipt = plan.observations.find(o => o.tool === 'conversation.list')
        if (plan.plan.steps[0].evidence) {
          answer = {action:'answer', text:inventoryAnswer}
        } else if (receipt) {
          answer = {action:'update_plan', reason:'目录已返回', steps:[{id:'verify',title:'核对目录',evidence:{kind:'observation',index:receipt.index}}]}
        } else if (plan.decision_feedback?.message?.code === 'unfinished_plan') {
          answer = {action:'list_conversations', limit:20}
        } else {
          answer = {action:'answer', text:'未核实就提交的结果'}
        }
      } else if (plan.goal === peerQuestion && payload.model === 'team-fixture') {
        answer = {action:'answer', text:'收件会话反馈：' + (plan.peer_replies.find(peer => peer.reply)?.reply ?? '尚未反馈')}
      } else if (payload.model === 'ledger-model' && plan.goal?.includes('QQ机器人运行情况')) {
        answer = {action:'answer', text:peerStatus}
      } else if (plan.goal === addressed) {
        answer = {action:'answer',text:'来自会计会话的复核：' + plan.peer_replies[0]?.reply}
      } else if (plan.goal === '先问我验收标准') {
        const reply = plan.user_replies.find(r => r.state === 'answered')
        answer = reply ? {action:'answer', text:'记录的验收标准是' + reply.reply} : {action:'ask', text:'你希望按什么标准验收？'}
      } else if (plan.goal === '请已有对话核对发票。') {
        if (!plan.plan) {
          answer = {action:'update_plan', reason:'需要原始台账', steps:[{id:'ledger',title:'向会计核对发票',after:[],evidence:null}]}
        } else if (!plan.peer_replies.length) {
          await routeReady
          answer = {action:'delegate', questions:[{conversation:plan.routes[0].conversation, question:'查一下那张发票。'}]}
        } else if (!plan.plan.steps[0].evidence) {
          answer = {action:'update_plan', reason:'会计对话已回复', steps:[{...plan.plan.steps[0],evidence:{kind:'peer',task:plan.peer_replies[0].task}}]}
        } else answer = {action:'answer', text:'会计对话已核对：' + plan.peer_replies[0].reply}
      } else if (plan.goal === '目标改为采用调整后的范围') answer = {action:'answer', text:'已按新范围交付。'}
      else if(!plan.peer_replies.length) answer={action:'delegate',questions:plan.routes.map((r,i)=>({conversation:r.conversation,question:'独立核对事项 '+i}))}
      else if(plan.allow_follow_up) {scheduled=true; answer={action:'follow_up',minutes:1,text:'核对协作后的最终进展'}}
      else answer={action:'answer',text:'已合并两份证据：'+plan.peer_replies.map(r=>r.reply).join('，')}
      answer=JSON.stringify(answer)
    } else if (last === '先问我验收标准') {
      return toolCall({action:'ask',text:'你希望按什么标准验收？'})
    } else if (last.startsWith('{') && JSON.parse(last).goal === '先问我验收标准') {
      answer = '记录的验收标准是' + JSON.parse(last).user_replies.at(-1).reply
    } else if (last === '先并行核对，等我调整范围。') {
      return toolCall({action:'update_plan',reason:'两项工作可以独立进行',steps:[{id:'review',title:'收集独立复核结果'}]})
    } else if (last === '目标改为采用调整后的范围') {
      answer = '已按新范围交付。'
    } else if (last === listRooms || last === inventoryGoal || sendRequests.has(requestText)) {
      const parameters = last === inventoryGoal ? {action:'update_plan',reason:'需要先核对目录',steps:[{id:'verify',title:'核对目录'}]} :
        last === listRooms ? {action:'list_conversations', limit:20} :
        {action:'send_to_conversation', request:requestText, ...sendRequests.get(requestText)}
      return toolCall(parameters)
    } else if (last.startsWith(listRooms + '\n')) {
      answer = last.includes('本轮只记录发票编号') ? '目录里有会计对话。' : '目录中未找到会计对话。'
    } else if (last.startsWith(inspectTitle + '\n')) {
      answer = '标题中没有这句话。'
    } else if (last === naturalGreeting || last === linkGreeting) {
      answer = last === naturalGreeting ? naturalReply : linkReply
    } else if (last === failedGreeting) {
      res.writeHead(400, {'content-type':'application/json'}).end(JSON.stringify({error:{message:'fixture rejected reply'}}))
      return
    } else if (payload.model === 'ledger-model' && last.includes('QQ机器人运行情况')) {
      answer = peerStatus
    } else if (last === '请再确认是否已经入账') {
      answer = '会计会话确认已入账。'
    } else if(last.startsWith('独立核对事项')) {
      arrivals.set(last,performance.now())
      await new Promise(resolve=>controls.set(last,resolve))
      answer='已核实 '+last.slice(-1)
    } else if (last === '本轮只记录发票编号') answer = '测试台账内部编号 47。'
    else if (last === '查一下那张发票。') answer = '已入账。'
    else {answer='Lunima 已主动核对后续进展。'}
    res.setHeader('content-type','application/json')
    res.end(JSON.stringify({choices:[{message:{content:answer}}]}))
  })
  server.listen(0,'127.0.0.1');await once(server,'listening')
  try {
    await button('新对话').click()
    const selected=()=>page.evaluate(async()=>{const ws=await window.__TAURI_INTERNALS__.invoke('connect');return localStorage.getItem('selected:'+ws.workspace)})
    await page.evaluate(base=>window.__TAURI_INTERNALS__.invoke('integration',{command:{action:'save_model',id:null,
      name:'本机协作模型',base_url:base,api_key:null,models:['team-fixture']}}),'http://127.0.0.1:'+server.address().port+'/v1')
    // Reopen settings so App uses the same refreshed model list as the normal save flow.
    await button('设置').click();await button('编辑 本机协作模型').waitFor();await button('关闭设置').click()
    await page.getByRole('button',{name:/^切换模型/}).click()
    await page.getByRole('option',{name:'team-fixture',exact:true}).click()
    async function collaborationSettings() { await button('设置').click(); await button('本轮协作').click() }
    await input.fill('先问我验收标准')
    await button('发送消息').click()
    await page.getByText('你希望按什么标准验收？', {exact:true}).waitFor()
    const waiting = await selected()
    const question = (await ipc({Show:{task:waiting}})).input_requests[0]
    await button('新对话').click()
    await input.fill('这项独立任务先交付')
    await button('发送消息').click()
    await page.getByText('Lunima 已主动核对后续进展。', {exact:true}).waitFor()
    await page.getByRole('navigation', {name:'最近对话'}).getByRole('button', {name:/^先问我验收标准/}).click()
    await input.fill('以签收为准')
    await input.press('Enter')
    await page.getByText('记录的验收标准是以签收为准', {exact:true}).waitFor()
    const answered = (await ipc({Show:{task:waiting}})).input_requests[0]
    assert.equal(answered.id, question.id)
    assert.equal(answered.reply, '以签收为准')
    await button('新对话').click()
    await collaborationSettings()
    await page.getByLabel('允许本轮主动安排一次后续对话').check()
    await button('关闭设置').click()
    await input.fill('请两位协作者分别复核，并跟进结果。');await button('发送消息').click()
    const end=performance.now()+20000
    while(controls.size!==2 && performance.now()<end)await sleep(30)
    assert.equal(controls.size,2,'both model requests must arrive before either is released')
    const root=await selected()
    const waitingAnimation = page.getByRole('status', {name:'等待协作者回复', exact:true}).filter({visible:true})
    await waitingAnimation.waitFor()
    assert.equal(await waitingAnimation.locator('i').count(), 3)
    await shot(page,'parallel-agents')
    controls.get('独立核对事项 1')()
    await waitForIpc(page, async id=>{const t=await window.__TAURI_INTERNALS__.invoke('request',{command:{Show:{task:id}}});return t.delegates?.some(d=>d.state==='completed')},root)
    assert.equal((await ipc({Show:{task:root}})).state,'waiting')
    controls.get('独立核对事项 0')()
    await page.getByText('已合并两份证据：已核实 0，已核实 1',{exact:true}).waitFor()
    assert.ok(scheduled)
    const scheduledRows=await ipc('FollowUps')
    assert.equal(scheduledRows.filter(r=>r.source==='desktop-agent').length,1)
    await button('通知与跟进').click()
    await page.getByText('核对协作后的最终进展',{exact:true}).waitFor()
    await shot(page,'activity')
    await button('撤销').click()
    await page.getByText('暂无待跟进事项',{exact:true}).waitFor()
    await button('关闭通知').click()
    const id=crypto.randomUUID(), text='主动提醒的独立对话'
    const followProfile = await page.evaluate(async () => {
      const status = await window.__TAURI_INTERNALS__.invoke('integration', {command:{action:'status'}})
      return status.models.find(p => p.models.includes('team-fixture')).id
    })
    const command={ScheduleFollowUp:{id,due_at_ms:Date.now()+800,text,profile:followProfile,model:'team-fixture'}}
    await ipc(command);await ipc(command)
    await waitForIpc(page, async text=>(await window.__TAURI_INTERNALS__.invoke('request',{command:{Inbox:{before:null}}})).some(n=>n.subject===text),text)
    const followUpEvents = async () => (await ipc({ Inbox: { before: null } }))
      .filter(item => item.kind === 'follow_up_fired' && item.subject === text)
    const pending = await followUpEvents()
    assert.equal(pending.length, 1)
    assert.equal(pending[0].read, false)
    await button('通知与跟进').click()
    const notifications = page.getByRole('dialog', { name: '通知与跟进' })
    await notifications.getByRole('button', { name: new RegExp('Lunima 主动跟进.*' + text) }).click()
    await notifications.waitFor({ state: 'hidden' })
    await page.locator('main .chat-thread').getByText(text, { exact: true }).waitFor()
    assert.equal(await selected(), pending[0].task)
    assert.deepEqual(await followUpEvents(), [{ ...pending[0], read: true }])
    const newChat = () => button('新对话').click()
    async function chooseModel(name) {
      await page.getByRole('button', {name:/^切换模型/}).click()
      await page.getByRole('option', {name, exact:true}).click()
    }
    const recent = page.getByRole('navigation', {name:'最近对话'})
    const send = async value => { await input.fill(value); await button('发送消息').click() }
    await newChat()
    await page.evaluate(base => window.__TAURI_INTERNALS__.invoke('integration', {command: {
      action:'save_model', id:null, name:'会计专用', base_url:base, api_key:null, models:['ledger-model'],
    }}), 'http://127.0.0.1:' + server.address().port + '/ledger/v1')
    await button('设置').click()
    await button('编辑 会计专用').waitFor()
    await button('关闭设置').click()
    await chooseModel('ledger-model')
    await send(ledgerTitle)
    await page.getByText('测试台账内部编号 47。', {exact:true}).waitFor()
    await newChat()
    await chooseModel('team-fixture')
    await collaborationSettings()
    await page.getByLabel('本轮只记录发票编号', {exact:true}).check()
    await button('关闭设置').click()
    await send('请已有对话核对发票。')
    await recent.getByRole('button', {name:'本轮只记录发票编号',exact:true}).click()
    await page.getByText('测试台账内部编号 47。', {exact:true}).waitFor()
    allowRouting()
    await page.getByText('收到协作请求', {exact:true}).waitFor()
    await page.getByText('已入账。', {exact:true}).waitFor()
    await button('查看发起对话').click()
    await page.getByText('会计对话已核对：已入账。', {exact:true}).waitFor()
    const ledgerParent = await ipc({Show:{task:await selected()}})
    assert.equal(ledgerParent.plan.revision, 2)
    assert.deepEqual(ledgerParent.plan.steps[0].evidence,{kind:'peer',task:ledgerParent.delegates[0].task})
    const recipient = calls.find(c => c.messages.at(-1).content === '查一下那张发票。')
    assert.equal(recipient.model, 'ledger-model')
    assert.match(recipient.path, /^\/ledger\/v1\//)
    assert.equal(recipient.messages[0].role, 'system')
    assert.ok(recipient.messages.some(m => m.content === '测试台账内部编号 47。'))
    assert.ok(calls.some(c => c.model === 'team-fixture' && c.messages.at(-1).content.includes('"label":"本轮只记录发票编号"')))
    assert.ok(!calls.some(c => c.model === 'team-fixture' && JSON.stringify(c.messages).includes('测试台账内部编号')))

    await newChat()
    await send(listRooms)
    await page.getByText('目录里有会计对话。', {exact:true}).waitFor()
    const lookup = await ipc({Show:{task:await selected()}})
    assert.equal(lookup.delegates?.length ?? 0, 0)
    const pages = lookup.observations.filter(o => o.action.tool === 'conversation.list').map(o => JSON.parse(o.output))
    assert.equal(pages.length, 1)
    assert.ok(pages[0].conversations.some(r => r.title === '本轮只记录发票编号'))
    assert.ok(pages[0].conversations.every(r => Object.keys(r).sort().join(',') === 'conversation,state,title'))
    assert.ok(!JSON.stringify(pages).includes('内部编号 47'))
    await send(addressed)
    await page.getByText('来自会计会话的复核：会计会话确认已入账。', {exact:true}).waitFor()
    const consultation = await ipc({Show:{task:await selected()}})
    assert.equal(consultation.delegates.length, 1)
    assert.equal(consultation.delegates[0].conversation, ledgerParent.delegates[0].conversation)
    const addressedCall = calls.find(c => c.messages.at(-1).content === '请再确认是否已经入账')
    assert.equal(addressedCall.model, 'ledger-model')
    assert.ok(!addressedCall.tools)
    assert.ok(!calls.some(c => c.model === 'team-fixture' && JSON.stringify(c.messages).includes('内部编号 47')))

    const ledgerChat = recent.getByRole('button', {name:ledgerTitle, exact:true})
    const ledgerRoom = ledgerParent.delegates[0].conversation
    const thread = page.locator('main .chat-thread')
    const reply = thread.locator('.model-reply')
    const sourceChat = recent.getByRole('button', {name:sendByName, exact:true})
    const roomTurns = async conversation => {
      const {tasks} = await ipc({Refresh:{task:null, after:null}})
      const latest = tasks.find(item => item.context?.conversation === conversation && item.context?.agent === 'Lunima')
      assert.ok(latest, 'the target conversation must be present in the workspace')
      return (await ipc({Refresh:{task:latest.id, after:null}})).turns
    }
    const deliveries = async (conversation, message) => (await roomTurns(conversation))
      .filter(turn => (turn.original_goal ?? turn.goal) === message)
    const bubble = (side, message) => thread.locator(`.${side}-message`).filter({
      has: page.locator('.bubble').and(page.getByText(message, {exact:true})),
    })
    const readReceipt = (title, message) => bubble('sent', message)
      .getByRole('button', {name:`已送达 · 收件会话：${title}`, exact:true})
    const sendReceipts = snapshot => snapshot.observations.filter(o => o.action.tool === 'conversation.send')
    const sentTask = async message => {
      const {tasks} = await ipc({Refresh:{task:null, after:null}})
      const item = tasks.find(task => task.goal === message)
      assert.ok(item, 'the original request must be present in the workspace')
      await waitForIpc(page, async id => (await window.__TAURI_INTERNALS__.invoke('request',
        {command:{Show:{task:id}}})).state === 'completed', item.id)
      return ipc({Show:{task:item.id}})
    }
    const checkBubble = async (side, message) => {
      const container = bubble(side, message)
      await container.waitFor()
      assert.equal(await container.count(), 1)
      const geometry = await container.evaluate(el => {
        const body = el.querySelector('.bubble')
        const box = el.getBoundingClientRect()
        const bounds = body.getBoundingClientRect()
        const label = el.querySelector('.message-source').getBoundingClientRect()
        return { left: bounds.left - box.left, right: box.right - bounds.right,
          labelBelow: label.top > bounds.bottom, color: getComputedStyle(body).backgroundColor }
      })
      assert.ok(side === 'sent' ? geometry.right < 2 && geometry.left > 20 : geometry.left < 2 && geometry.right > 20)
      assert.ok(geometry.labelBelow)
      assert.equal(await reply.getByText(message, {exact:true}).count(), 0)
      return geometry.color
    }

    await newChat()
    await chooseModel('team-fixture')
    await send(inventoryGoal)
    await reply.getByText(inventoryAnswer, {exact:true}).waitFor()
    const planned = await sentTask(inventoryGoal)
    assert.equal(planned.plan.revision, 2)
    const evidence = planned.plan.steps[0].evidence
    assert.equal(planned.observations[evidence.index].action.tool, 'conversation.list')
    assert.equal(planned.observations.filter(o => o.action.tool === 'conversation.list').length, 1)
    assert.ok(!planned.observations.some(o => o.action.tool === 'conversation.publish' && o.output === '未核实就提交的结果'))
    assert.equal(planned.input_requests?.length ?? 0, 0)
    await newChat()
    const routeStart = calls.length
    await send(sendByName)
    await readReceipt(ledgerTitle, naturalGreeting).waitFor()
    const natural = await sentTask(sendByName)
    assert.equal(sendReceipts(natural).length, 1)
    const sentColor = await checkBubble('sent', naturalGreeting)
    assert.equal(await reply.getByText(`已送达「${ledgerTitle}」：${naturalGreeting}`, {exact:true}).count(), 0)
    await bubble('received', naturalReply).getByRole('button', {name:'来源：' + ledgerTitle, exact:true}).waitFor()
    const receivedColor = await checkBubble('received', naturalReply)
    assert.notEqual(sentColor, receivedColor)
    const userColor = await thread.locator('.user-message .bubble').evaluate(el => getComputedStyle(el).backgroundColor)
    assert.notEqual(sentColor, userColor)
    const sourceTurns = await roomTurns(natural.context.conversation)
    const originalGreeting = sourceTurns.find(turn => turn.id === natural.id)
    const returned = sourceTurns.filter(turn => turn.goal === naturalReply)
    assert.equal(originalGreeting.sent_messages.length, 1)
    assert.equal(originalGreeting.sent_messages[0].destination_conversation, ledgerRoom)
    assert.equal(returned.length, 1)
    assert.equal(returned[0].origin, 'message')
    assert.equal(returned[0].source_conversation, ledgerRoom)
    assert.ok(originalGreeting.sent_messages[0].sent_at_ms <= returned[0].received_at_ms)
    const execution = thread.locator('.exchange').filter({has:page.getByText(sendByName, {exact:true})}).locator('.chat-actions')
    await execution.locator('summary').filter({hasText:'已发送会话消息'}).waitFor()
    assert.ok(!(await execution.locator('summary').textContent()).includes(naturalGreeting))
    assert.equal(await execution.getAttribute('open'), null)
    await execution.locator('summary').click()
    await execution.getByText('发送会话消息', {exact:true}).waitFor()
    await execution.locator('summary').click()
    await execution.getByText('发送会话消息', {exact:true}).waitFor({state:'hidden'})
    await readReceipt(ledgerTitle, naturalGreeting).click()
    const received = thread.locator('.exchange').filter({has:page.getByText(naturalGreeting, {exact:true})})
    await received.locator('.bubble').waitFor()
    assert.equal(await received.locator('.bubble').textContent(), naturalGreeting)
    await thread.getByText('测试台账内部编号 47。', {exact:true}).waitFor()
    const delivered = await deliveries(ledgerRoom, naturalGreeting)
    assert.equal(delivered.length, 1)
    assert.equal(delivered[0].origin, 'message')
    assert.equal(delivered[0].source_conversation, natural.context.conversation)
    assert.ok(Number.isSafeInteger(delivered[0].received_at_ms))
    assert.equal(delivered[0].sent_messages[0].id, returned[0].id)
    assert.equal(originalGreeting.sent_messages[0].id, delivered[0].id)
    await checkBubble('received', naturalGreeting)
    await checkBubble('sent', naturalReply)
    assert.ok(await bubble('sent', naturalReply).evaluate((el, message) => Array.from(
      el.closest('.chat-thread').querySelectorAll('.received-message .bubble'),
    ).some(body => body.textContent === message && body.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING), naturalGreeting))
    const time = thread.locator('time.chat-time').first()
    await time.waitFor()
    assert.ok(Number.isFinite(Date.parse(await time.getAttribute('datetime'))))
    assert.ok(await time.evaluate((el) => {
      const frame = el.closest('.chat-thread').getBoundingClientRect()
      const label = el.getBoundingClientRect()
      return Math.abs(frame.left + frame.width / 2 - label.left - label.width / 2) < 2
    }))
    assert.equal(await received.locator('.bubble time').count(), 0)
    await shot(page, 'conversation-greeting-received')
    await received.getByText('来源：' + sendByName, {exact:true}).click()
    await readReceipt(ledgerTitle, naturalGreeting).waitFor()
    await shot(page, 'conversation-greeting-receipt')
    const greetingCalls = calls.slice(routeStart)
    assert.deepEqual(greetingCalls.filter(call => call.path === '/ledger/v1/chat/completions').map(call =>
      [call.model, call.messages.at(-1).content]), [['ledger-model', naturalGreeting]])
    assert.ok(!greetingCalls.some(call => call.model === 'team-fixture' && JSON.stringify(call.messages).includes('内部编号 47')))

    const ledgerRow = recent.locator('.history-row').filter({
      has:page.getByRole('button', {name:ledgerTitle, exact:true}),
    })
    await ledgerRow.hover()
    await ledgerRow.getByRole('button', {name:'更多操作', exact:true}).click()
    await page.getByRole('menuitem', {name:'复制会话链接', exact:true}).click()
    await page.getByRole('status').filter({hasText:'已复制会话链接'}).waitFor()
    await input.focus()
    await input.press('Control+v')
    const ledgerLink = 'lunima://conversation/' + encodeURIComponent(ledgerRoom)
    assert.equal(await input.inputValue(), ledgerLink)
    const navigateStart = calls.length
    const ledgerBeforeLink = (await roomTurns(ledgerRoom)).map(turn => turn.id)
    await button('发送消息').click()
    const openReference = thread.getByRole('button', {name:'打开会话：' + ledgerTitle, exact:true})
    await openReference.waitFor()
    await waitForIpc(page, async id => (await window.__TAURI_INTERNALS__.invoke('request',
      {command:{Show:{task:id}}})).state === 'completed', await selected())
    assert.equal(await sourceChat.getAttribute('aria-current'), 'page')
    assert.deepEqual((await roomTurns(ledgerRoom)).map(turn => turn.id), ledgerBeforeLink)
    await openReference.click()
    await thread.getByText(naturalGreeting, {exact:true}).waitFor()
    await sourceChat.click()
    await openReference.waitFor()
    const sendByLink = `${ledgerLink}和这个会话打个招呼`
    sendRequests.set(sendByLink, {recipient:ledgerLink, text:linkGreeting})
    await send(sendByLink)
    await readReceipt(ledgerTitle, linkGreeting).waitFor()
    const linked = await sentTask(sendByLink)
    assert.equal(sendReceipts(linked).length, 1)
    assert.ok(linked.observations.every(o => o.action.tool !== 'conversation.list'))
    await checkBubble('sent', linkGreeting)
    await checkBubble('received', linkReply)
    await ledgerChat.click()
    await checkBubble('received', linkGreeting)
    await checkBubble('sent', linkReply)
    assert.equal((await deliveries(ledgerRoom, linkGreeting)).length, 1)
    assert.equal(calls.slice(navigateStart).filter(call => call.path === '/ledger/v1/chat/completions').length, 1)
    assert.ok(!calls.slice(navigateStart).some(call => call.model === 'team-fixture' && JSON.stringify(call.messages).includes('内部编号 47')))
    assert.ok(!calls.slice(navigateStart).some(call => JSON.stringify(call.messages).includes('先问我验收标准')))
    await sourceChat.click()

    await button('切换模型，当前为team-fixture').waitFor()
    const consultationStart = calls.length
    await send(peerQuestion)
    await reply.getByText('收件会话反馈：' + peerStatus, {exact:true}).waitFor()
    const peerTask = await sentTask(peerQuestion)
    assert.deepEqual(peerTask.delegates.map(d => [d.conversation, d.reply]), [[ledgerRoom, peerStatus]])
    assert.equal(peerTask.input_requests?.length ?? 0, 0)
    assert.ok(!peerTask.observations.some(o => o.action.tool.startsWith('plugin.')))
    const peerCalls = calls.slice(consultationStart)
    assert.equal(peerCalls[0].model, 'ledger-model')
    assert.equal(peerCalls.at(-1).model, 'team-fixture')
    await shot(page, 'conversation-status-follow-up')
    const receivedBeforeFailure = (await roomTurns(natural.context.conversation)).filter(turn => turn.origin === 'message')
    await send(sendToFailingModel)
    await readReceipt(ledgerTitle, failedGreeting).waitFor()
    await bubble('sent', failedGreeting).getByText('收件会话未能回复。', {exact:true}).waitFor()
    const failedSend = await sentTask(sendToFailingModel)
    assert.equal(sendReceipts(failedSend).length, 1)
    const failed = await deliveries(ledgerRoom, failedGreeting)
    assert.equal(failed.length, 1)
    assert.equal(failed[0].state, 'failed')
    assert.ok(!failed[0].sent_messages?.length)
    assert.deepEqual((await roomTurns(natural.context.conversation)).filter(turn => turn.origin === 'message')
      .map(turn => turn.id), receivedBeforeFailure.map(turn => turn.id))

    const duplicateRooms = await Promise.all(Array.from({length:2}, async () => {
      const conversation = crypto.randomUUID()
      const {task} = await ipc({Chat:{command_id:crypto.randomUUID(), conversation, profile:followProfile,
        model:'team-fixture', text:duplicateTitle}})
      await waitForIpc(page, async id => (await window.__TAURI_INTERNALS__.invoke('request',
        {command:{Show:{task:id}}})).state === 'completed', task)
      return conversation
    }))
    await send(sendToDuplicate)
    const options = thread.getByRole('group', {name:'回复选项', exact:true})
    await options.waitFor()
    const duplicateTask = await ipc({Show:{task:await selected()}})
    const choices = duplicateTask.input_requests[0].choices.filter(choice => choice.value !== '取消发送')
    assert.equal(choices.length, 2)
    assert.equal(new Set(choices.map(choice => choice.label)).size, 2)
    assert.deepEqual(new Set(choices.map(choice => choice.value)), new Set(duplicateRooms))
    for (const room of duplicateRooms) assert.equal((await deliveries(room, duplicateGreeting)).length, 0)
    await shot(page, 'conversation-greeting-choose-recipient')
    await options.getByRole('button', {name:choices[0].label, exact:true}).click()
    await readReceipt(duplicateTitle, duplicateGreeting).waitFor()
    const counts = await Promise.all(duplicateRooms.map(async room => (await deliveries(room, duplicateGreeting)).length))
    assert.deepEqual(counts, duplicateRooms.map(room => Number(room === choices[0].value)))
    assert.equal((await deliveries(ledgerRoom, duplicateGreeting)).length, 0)

    await send(sendToAbsent)
    await thread.getByText(/请粘贴收件会话的链接/).waitFor()
    await options.getByRole('button', {name:'取消发送', exact:true}).click()
    await reply.getByText('已取消发送。', {exact:true}).waitFor()
    await page.locator('main .task-state.state-completed').waitFor()
    await page.locator('main .task-state').filter({hasText:/^未发送$/}).waitFor()
    await send(inspectTitle)
    await reply.getByText(/标题中没有这句话|没有确认要对外发送|未发送|请明确/).waitFor()
    for (const room of [ledgerRoom, ...duplicateRooms]) {
      assert.equal((await deliveries(room, missingGreeting)).length, 0)
      assert.equal((await deliveries(room, quotedGreeting)).length, 0)
    }

    controls.clear()
    await newChat()
    await send('先并行核对，等我调整范围。')
    const limit = performance.now() + 15000
    while (controls.size !== 2 && performance.now() < limit) await sleep(30)
    assert.equal(controls.size, 2)
    const revisedRoot = await selected()
    const children = (await ipc({Show:{task:revisedRoot}})).delegates
    await send('目标改为采用调整后的范围')
    await page.getByRole('status').filter({hasText:'已采用新目标'}).waitFor()
    for (const child of children) assert.equal((await ipc({Show:{task:child.task}})).state, 'cancelled')
    for (const release of controls.values()) release()
    await page.getByText('已按新范围交付。', {exact:true}).waitFor()
    assert.equal((await ipc({Show:{task:revisedRoot}})).version, 2)
    const profile = JSON.parse(ledgerParent.grants.find(g => g.tool === 'model.plan').resource).profile
    async function memoryTurn(text, topics = []) {
      const {task} = await ipc({Chat:{command_id:crypto.randomUUID(),conversation:crypto.randomUUID(),
        profile,model:'team-fixture',text,memory_topic:topics}})
      await waitForIpc(page, async id => (await window.__TAURI_INTERNALS__.invoke('request',
        {command:{Show:{task:id}}})).state === 'completed',task)
      return {task, messages:calls.findLast(c => c.messages.some(message => message.content === text)).messages}
    }
    const original = await memoryTurn('记住，找工作时我偏好亚洲时区。')
    const target = {task:original.task, topic:'jobs', key:'timezone', revision:0, command_id:'remember-asia'}
    assert.deepEqual(await ipc({Remember:{target,value:'Asia/Shanghai'}}),{revision:1})
    assert.match(JSON.stringify((await memoryTurn('看一下第一个岗位。',['jobs'])).messages), /Asia\/Shanghai/)
    assert.doesNotMatch(JSON.stringify((await memoryTurn('看一下我的代码。',['code'])).messages), /Asia\/Shanghai/)
    const correction = await memoryTurn('以后请优先考虑欧洲时区。')
    const updated = {...target,task:correction.task,revision:1,command_id:'prefer-europe'}
    await ipc({Remember:{target:updated,value:'Europe/Paris'}})
    const remembered = (await memoryTurn('看一下第二个岗位。',['jobs'])).messages
    assert.match(JSON.stringify(remembered), /Europe\/Paris/)
    assert.doesNotMatch(JSON.stringify(remembered), /Asia\/Shanghai/)
    await ipc({Forget:{target:{...updated,revision:2,command_id:'forget-timezone'}}})
    assert.doesNotMatch(JSON.stringify((await memoryTurn('看一下第三个岗位。',['jobs'])).messages), /Europe\/Paris|Asia\/Shanghai/)
    const archivedTitle = '归档前的私有会话标题'
    const archived = await memoryTurn(archivedTitle)
    await ipc({ManageConversation:{task:archived.task,action:'archive'}})
    const ownerChat = text => ipc({Chat:{command_id:crypto.randomUUID(),conversation:crypto.randomUUID(),
      profile,model:'team-fixture',text,workspace_actions:true}})
    await assert.rejects(ownerChat('@「' + archivedTitle + '」 核对'), /找不到这个收件人/)
    const listed = await ownerChat(listRooms)
    await waitForIpc(page, async id => (await window.__TAURI_INTERNALS__.invoke('request',
      {command:{Show:{task:id}}})).state === 'completed', listed.task)
    const finalDirectory = (await ipc({Show:{task:listed.task}})).observations.find(o => o.action.tool === 'conversation.list')
    assert.ok(finalDirectory)
    assert.ok(!finalDirectory.output.includes(archivedTitle))
    console.log(JSON.stringify({parallelModelCalls:arrivals.size, reverseReplies:'correlated', replanned:true,
      recipientModelAndHistory:'isolated', addressedChat:'delivered', naturalGreeting:'delivered and answered once', linkedGreeting:'delivered and answered once',
      duplicateRecipient:'selected before delivery', missingAndUnrequested:'no delivery', archivedChat:'hidden', revisedInFlight:'old branches withdrawn', scheduledByAgent:true,
      proactiveConversation:'delivered once and read'}))
  } finally {
    allowRouting()
    for(const release of controls.values())release()
    server.closeAllConnections()
    await new Promise(resolve=>server.close(resolve))
  }
}

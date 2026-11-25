import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { access, mkdir, readFile, realpath, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC'

const documentGoal = '查找项目标记并整理成摘录.md'
const approveGoal = '用 PowerShell 检查项目标记，并在工作目录写一个验证文件。'
const approveReply = '已检查项目标记并写入验证文件。'
const declineGoal = '请用 PowerShell 另外写一个待确认的验证文件。'
const exitGoal = '运行返回非零退出码的 PowerShell 测试命令。'
const exitReply = 'PowerShell 已退出，退出码为 7。'
const marker = 'verified project marker'
const commandScript = [
  "if (-not (Select-String -LiteralPath 'src/nested.rs' -SimpleMatch 'FOLDER_MARKER' -Quiet)) { exit 1 }",
  "while (-not (Test-Path -LiteralPath 'release-approved-cli')) { Start-Sleep -Milliseconds 50 }",
  `[IO.File]::WriteAllText((Join-Path (Get-Location).Path 'approved-cli.txt'), '${marker}')`,
  "[Console]::WriteLine('project marker found')",
  "[Console]::Error.WriteLine('fixture stderr')",
  'exit 0',
].join('\n')
const declinedScript = "[IO.File]::WriteAllText((Join-Path (Get-Location).Path 'declined-cli.txt'), 'declined')"
const useWorkspace = (operation, args) => ({ action: 'use_plugin', plugin: 'workspace_files', operation, arguments: args })

function replyWithAction(res, action) {
  res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', tool_calls: [{
    id: 'folder-turn', type: 'function', function: { name: 'lunima_decide', arguments: JSON.stringify(action) },
  }] } }] }))
}

export async function testAttachments(page, shot, desktopPid, directory) {
  const calls = []
  const commandReceipts = []
  const server = createServer(async (req, res) => {
    if (req.method !== 'POST' || req.url !== '/v1/chat/completions') { res.writeHead(404).end(); return }
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const payload = JSON.parse(Buffer.concat(chunks))
    calls.push(payload)
    res.setHeader('content-type', 'application/json')
    const last = payload.messages.at(-1).content
    if (typeof last === 'string' && last.startsWith('{')) {
      const plan = JSON.parse(last)
      if (plan.goal === documentGoal) {
        const receipts = plan.plugin_results
        assert.ok(!plan.plugins.workspace_files.includes('run_command'))
        let action
        if (!receipts.length) action = useWorkspace('list', {path:''})
        else if (receipts[0].request === 'list') {
          assert.ok(JSON.parse(receipts[0].result).entries.some(e => e.directory && e.name === 'src'))
          action = useWorkspace('read', {path:'src/nested.rs'})
        } else if (receipts[0].request === 'read') {
          action = useWorkspace('create_document', {name:'摘录.md',text:JSON.parse(receipts[0].result).text})
        } else {
          assert.equal(JSON.parse(receipts[0].result).created, '摘录.md')
          action = {action:'answer',text:'已生成项目摘录。'}
        }
        replyWithAction(res, action)
        return
      }
      if ([approveGoal, declineGoal, exitGoal].includes(plan.goal)) {
        assert.ok(plan.plugins.workspace_files.includes('run_command'))
        const receipt = plan.plugin_results.find(result => result.request === 'run_command')
        if (receipt) {
          commandReceipts.push({ goal: plan.goal, receipt: JSON.parse(receipt.result) })
          replyWithAction(res, { action: 'answer', text: plan.goal === exitGoal ? exitReply : approveReply })
        } else {
          const command = plan.goal === approveGoal ? commandScript : plan.goal === exitGoal ? 'exit 7' : declinedScript
          replyWithAction(res, useWorkspace('run_command', { command }))
        }
        return
      }
    }
    res.end(JSON.stringify({ choices: [{ message: { role: 'assistant', content: '附件回执已收到。' } }] }))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')

  const button = name => page.getByRole('button', { name, exact: true })
  const composer = page.getByRole('textbox', { name: '消息' })
  const draft = page.getByRole('list', { name: '待发送附件' })
  const chooseModel = async name => {
    await page.getByRole('button', { name: /^切换模型，当前为/ }).click()
    await page.getByRole('option', { name, exact: true }).click()
  }
  const chooseFile = async file => {
    const [picker] = await Promise.all([page.waitForEvent('filechooser'), button('添加附件').click()])
    await picker.setFiles(file)
  }
  const paste = (image, text = '') => composer.evaluate((element, { image, text }) => {
    const data = new DataTransfer()
    if (image) data.items.add(new File([Uint8Array.from(atob(image), char => char.charCodeAt(0))], '剪贴板.png', { type: 'image/png' }))
    if (text) data.setData('text/plain', text)
    return element.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: data }))
  }, { image, text })

  try {
    await page.evaluate(base => window.__TAURI_INTERNALS__.invoke('integration', { command: {
      action: 'save_model', id: null, name: '附件测试服务', base_url: base, api_key: null, models: ['attachment-fixture'],
    } }), `http://127.0.0.1:${server.address().port}/v1`)
    await button('设置').click()
    await button('编辑 附件测试服务').waitFor()
    await button('关闭设置').click()
    const earlierConversation = page.getByRole('navigation', { name: '最近对话' }).getByRole('button').first()
    await button('新对话').click()
    await chooseModel('attachment-fixture')
    await composer.fill('留在原对话的文本')
    assert.equal(await paste(null, '普通文字粘贴'), true)
    assert.equal(await paste(png, '混合粘贴中的文本'), true)
    await draft.getByText('剪贴板.png').waitFor()
    await button('预览 剪贴板.png').click()
    const preview = page.getByRole('dialog', { name: '预览 剪贴板.png' })
    await preview.waitFor()
    await page.waitForFunction(() => document.querySelector('.attachment-preview img')?.naturalWidth === 1)
    await button('关闭预览').click()
    assert.ok(await button('发送消息').isEnabled())

    const project = path.join(directory, '附件测试文件夹')
    await mkdir(path.join(project, 'src'), { recursive: true })
    await writeFile(path.join(project, 'src', 'nested.rs'), 'const FOLDER_MARKER: &str = "从文件夹选中的代码";')
    const helper = fileURLToPath(new URL('./window.ps1', import.meta.url))
    const folderPicker = (...flags) => Promise.all([
      promisify(execFile)('powershell.exe', ['-NoProfile', '-File', helper, '-ProcessId', String(desktopPid), ...flags],
        { windowsHide: true, timeout: 18000 }),
      button('打开文件夹').click(),
    ])
    await folderPicker('-PickFolder', project)
    await button('src').waitFor()
    const nestedFile = button('添加 nested.rs 到消息')
    assert.equal(await nestedFile.count(), 0)
    await button('src').click()
    await nestedFile.click()
    await draft.getByText('nested.rs').waitFor()
    await folderPicker('-CancelFilePicker')
    await nestedFile.waitFor()
    assert.equal(await composer.inputValue(), '留在原对话的文本')
    await draft.getByText('剪贴板.png').waitFor()
    await button('关闭文件夹').click()
    await nestedFile.waitFor({ state: 'hidden' })
    await draft.getByText('nested.rs').waitFor()
    await earlierConversation.click()
    assert.equal(await draft.count(), 0)
    await button('新对话').click()
    assert.equal(await composer.inputValue(), '留在原对话的文本')
    await draft.getByText('剪贴板.png').waitFor()

    assert.ok(await button('发送消息').isEnabled())
    await chooseFile({ name: 'fixture.rs', mimeType: 'text/plain', buffer: Buffer.from('const MARKER: &str = "可读取的代码";') })
    await draft.getByText('fixture.rs').waitFor()
    await chooseFile({ name: 'broken.png', mimeType: 'image/png', buffer: Buffer.from('不是有效的 PNG') })
    await composer.fill('')
    await composer.dispatchEvent('keydown', { key: 'Enter', isComposing: true })
    assert.equal(calls.length, 0)
    await button('发送消息').click()
    await page.getByRole('alert').filter({ hasText: /PNG|图片|image/i }).waitFor()
    assert.equal(calls.length, 0)
    await draft.getByText('broken.png').waitFor()
    await button('移除 broken.png').click()
    await shot(page, 'chat-attachments')
    await button('发送消息').click()
    await page.getByText('附件回执已收到。', { exact: true }).waitFor()
    assert.equal(await draft.count(), 0)
    const sent = page.getByRole('list', { name: '已发送附件' })
    await sent.getByText('剪贴板.png').waitFor()
    await sent.getByText('fixture.rs').waitFor()
    await sent.getByText('nested.rs').waitFor()
    assert.equal(calls.length, 1)
    assert.equal(calls[0].model, 'attachment-fixture')
    const parts = calls[0].messages.at(-1).content
    assert.ok(parts.some(part => part.type === 'image_url' && part.image_url.url === `data:image/png;base64,${png}`))
    assert.ok(parts.some(part => part.type === 'text' && part.text.includes('可读取的代码')))
    assert.ok(parts.some(part => part.type === 'text' && part.text.includes('从文件夹选中的代码')))

    await folderPicker('-PickFolder', project)
    await button('设为此对话的工作目录').click()
    await button('撤销此对话的目录授权').waitFor()
    const allowCommands = page.getByRole('checkbox', { name: '允许提议 PowerShell 命令' })
    await allowCommands.waitFor()
    assert.equal(await allowCommands.isChecked(), false)
    await composer.fill(documentGoal)
    await button('发送消息').click()
    const review = page.getByRole('region', {name:'插件操作确认'})
    await review.getByText('摘录.md', {exact:true}).waitFor()
    await assert.rejects(access(path.join(project,'摘录.md')), {code:'ENOENT'})
    await review.getByRole('button', {name:'允许执行'}).click()
    const documentReply = page.getByText('已生成项目摘录。', {exact:true})
    await documentReply.waitFor()
    const documentAction = page.locator('.exchange').filter({has: documentReply}).locator('.chat-actions summary')
    await documentAction.filter({hasText:'已查看工作目录 · 已读取工作区文件 · 已创建工作区文档'}).waitFor()
    assert.ok(!(await documentAction.textContent()).includes('src/nested.rs'))
    assert.ok((await readFile(path.join(project,'摘录.md'), 'utf8')).includes('从文件夹选中的代码'))

    // The controlled checkbox reflects the committed native grant after IPC returns.
    await allowCommands.click()
    await page.getByRole('checkbox', { name: '允许提议 PowerShell 命令', checked: true }).waitFor()
    await composer.fill(approveGoal)
    await button('发送消息').click()
    const commandReview = page.getByRole('region', { name: 'PowerShell 命令确认' })
    const script = commandReview.locator('pre[aria-label="PowerShell 脚本"]')
    await script.waitFor()
    assert.equal(await script.textContent(), commandScript)
    const expectedFolder = await realpath(project)
    await commandReview.getByText(expectedFolder).waitFor()
    const reviewedFolder = await commandReview.locator('dd').first().textContent()
    assert.equal(path.toNamespacedPath(reviewedFolder), path.toNamespacedPath(expectedFolder))
    await commandReview.getByText(/当前 Windows 用户.*工作目录以外/).waitFor()
    const approvedFile = path.join(project, 'approved-cli.txt')
    await assert.rejects(access(approvedFile), { code: 'ENOENT' })
    await shot(page, 'powershell-review')
    await commandReview.getByRole('button', { name: '确认运行命令' }).click()
    const record = page.locator('.exchange').filter({has: page.getByText(approveGoal, {exact:true})}).locator('.chat-actions')
    const summary = record.locator('summary')
    await summary.filter({hasText:'正在运行 PowerShell 命令'}).waitFor()
    assert.ok(!(await summary.textContent()).includes('approved-cli.txt'))
    await assert.rejects(access(approvedFile), { code: 'ENOENT' })
    await writeFile(path.join(project, 'release-approved-cli'), '')
    const result = page.getByText(approveReply, { exact: true })
    await result.waitFor()
    await summary.filter({hasText:'已运行 PowerShell 命令'}).waitFor()
    assert.equal(await readFile(approvedFile, 'utf8'), marker)
    assert.equal(commandReceipts.length, 1)
    assert.equal(commandReceipts[0].goal, approveGoal)
    assert.equal(commandReceipts[0].receipt.exit_code, 0)
    assert.equal(commandReceipts[0].receipt.stdout.trim(), 'project marker found')
    assert.equal(commandReceipts[0].receipt.stderr.trim(), 'fixture stderr')
    await summary.click()
    const output = record.getByRole('region', { name: 'PowerShell 输出' })
    await output.getByText('PowerShell · 退出码 0', { exact: true }).waitFor()
    await output.getByText('project marker found', { exact: true }).waitFor()
    await output.getByText('fixture stderr', { exact: true }).waitFor()

    await composer.fill(exitGoal)
    await button('发送消息').click()
    await commandReview.getByRole('button', { name: '确认运行命令' }).click()
    const failedReply = page.getByText(exitReply, {exact:true})
    await failedReply.waitFor()
    await page.locator('.exchange').filter({has: failedReply}).locator('.chat-actions summary')
      .filter({hasText:'PowerShell 命令退出码 7'}).waitFor()

    await composer.fill(declineGoal)
    await button('发送消息').click()
    await script.waitFor()
    assert.equal(await script.textContent(), declinedScript)
    const declinedFile = path.join(project, 'declined-cli.txt')
    await assert.rejects(access(declinedFile), { code: 'ENOENT' })
    await allowCommands.click()
    await page.getByRole('checkbox', { name: '允许提议 PowerShell 命令', checked: false }).waitFor()
    await commandReview.getByText('工作目录授权已变更或 PowerShell 已关闭。', { exact: true }).waitFor()
    assert.ok(await commandReview.getByRole('button', { name: '确认运行命令' }).isDisabled())
    await commandReview.getByRole('button', { name: '拒绝运行命令' }).click()
    await commandReview.getByRole('heading', { name: '已拒绝这次操作' }).waitFor()
    await commandReview.getByRole('button', { name: '结束本轮' }).click()
    await commandReview.waitFor({ state: 'hidden' })
    await assert.rejects(access(declinedFile), { code: 'ENOENT' })
    assert.equal(commandReceipts.length, 2)

    await button('撤销此对话的目录授权').click()
    await button('撤销此对话的目录授权').waitFor({state:'hidden'})
    console.log(JSON.stringify({workspaceFiles:'listed, read, reviewed, created and revoked', created:'摘录.md'}))
    console.log(JSON.stringify({ powerShell: 'explicitly enabled, reviewed, executed and declined', exitCodes: [0, 7], created: 'approved-cli.txt' }))
  } finally {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

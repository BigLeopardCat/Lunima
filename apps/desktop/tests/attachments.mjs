import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { access, mkdir, readFile, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

const png = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC'

export async function testAttachments(page, shot, desktopPid, directory) {
  const calls = []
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
      if (plan.goal === '查找项目标记并整理成摘录.md') {
        const receipts = plan.plugin_results
        const used = (operation, args) => ({action:'use_plugin',plugin:'workspace_files',operation,arguments:args})
        let action
        if (!receipts.length) action = used('list', {path:''})
        else if (receipts[0].request === 'list') {
          assert.ok(JSON.parse(receipts[0].result).entries.some(e => e.directory && e.name === 'src'))
          action = used('read', {path:'src/nested.rs'})
        } else if (receipts[0].request === 'read') {
          action = used('create_document', {name:'摘录.md',text:JSON.parse(receipts[0].result).text})
        } else {
          assert.equal(JSON.parse(receipts[0].result).created, '摘录.md')
          action = {action:'answer',text:'已生成项目摘录。'}
        }
        res.end(JSON.stringify({choices:[{message:{role:'assistant',tool_calls:[{
          id:'folder-turn',type:'function',function:{name:'lunima_decide',arguments:JSON.stringify(action)}
        }]}}]}))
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

    await button('设置').click()
    await button('本轮协作').click()
    await page.getByLabel('允许委派给协作者').check()
    await button('关闭设置').click()
    assert.ok(await button('发送消息').isDisabled())
    await button('设置').click()
    await button('本轮协作').click()
    await page.getByLabel('允许委派给协作者').uncheck()
    await button('关闭设置').click()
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
    await composer.fill('查找项目标记并整理成摘录.md')
    await button('发送消息').click()
    const review = page.getByRole('region', {name:'插件操作确认'})
    await review.getByText('摘录.md', {exact:true}).waitFor()
    await assert.rejects(access(path.join(project,'摘录.md')), {code:'ENOENT'})
    await review.getByRole('button', {name:'允许执行'}).click()
    await page.getByText('已生成项目摘录。', {exact:true}).waitFor()
    assert.ok((await readFile(path.join(project,'摘录.md'), 'utf8')).includes('从文件夹选中的代码'))
    await button('撤销此对话的目录授权').click()
    await button('撤销此对话的目录授权').waitFor({state:'hidden'})
    console.log(JSON.stringify({workspaceFiles:'listed, read, reviewed, created and revoked', created:'摘录.md'}))
  } finally {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  }
}

import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import { checkSettingsLayout } from './connections.mjs'

export async function testDesktopLayout(page, reopen, desktopPid, shot) {
  const button = name => page.getByRole('button', { name, exact: true })
  const sidebar = () => page.getByRole('complementary', { name: '会话侧栏' })
  const separator = () => page.getByRole('separator', { name: '调整会话侧栏宽度' })
  const resizeValue = async () => Number(await separator().getAttribute('aria-valuenow'))
  const width = async () => Math.round((await sidebar().boundingBox()).width)
  const rail = page.getByRole('navigation', { name: '活动栏' })
  const nativeHelper = fileURLToPath(new URL('./window.ps1', import.meta.url))
  const bounds = () => JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-ExecutionPolicy', 'Bypass',
    '-File', nativeHelper, '-ProcessId', String(desktopPid()), '-Bounds'],
  { encoding: 'utf8', timeout: 12000, windowsHide: true }))

  await separator().waitFor()
  const nativeBeforeResize = bounds()
  const activityWidth = (await rail.boundingBox()).width
  assert.equal(activityWidth, 36)
  const original = await width()
  assert.equal(await resizeValue(), original)
  await separator().press('ArrowRight')
  assert.equal(await width(), original + 16)
  await separator().press('Home')
  assert.equal(await width(), Number(await separator().getAttribute('aria-valuemin')))
  await separator().press('End')
  assert.equal(await width(), Number(await separator().getAttribute('aria-valuemax')))
  await separator().press('ArrowLeft')

  const keyboard = await width()
  const grip = await separator().boundingBox()
  const x = grip.x + grip.width / 2
  const y = grip.y + Math.min(80, grip.height / 2)
  await page.mouse.move(x, y)
  await page.mouse.down()
  await page.mouse.move(x - 76, y, { steps: 5 })
  await page.mouse.up()
  const dragged = await width()
  assert.equal(dragged, keyboard - 76)
  assert.equal(await resizeValue(), dragged)
  assert.deepEqual(bounds(), nativeBeforeResize)

  page = await reopen()
  await page.waitForFunction(expected => document.querySelector('#conversation-list')?.getBoundingClientRect().width === expected, dragged)
  assert.equal(await width(), dragged)
  const nativeBefore = bounds()
  await button('设置').click()
  const sizes = []
  const cdp = await page.context().newCDPSession(page)
  try {
    for (const [name, w, h] of [['portrait', 420, 1200], ['ultrawide', 2160, 900], ['standard', 1080, 740], ['short', 420, 410]]) {
      await cdp.send('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: 1, mobile: false })
      await page.waitForFunction(([width, height]) => innerWidth === width && innerHeight === height, [w, h])
      const panel = await checkSettingsLayout(page)
      const nav = page.getByRole('navigation', { name: '设置分类' })
      const content = page.locator('.settings-scroll')
      if (name === 'short') {
        await button('关于 Lunima').scrollIntoViewIfNeeded()
        assert.ok(await nav.evaluate(el => el.scrollTop > 0))
        assert.equal(await content.evaluate(el => el.scrollTop), 0)
      }
      await button('添加模型服务').click()
      await page.getByLabel('手动填写', { exact: true }).check()
      assert.deepEqual(await page.getByRole('dialog', { name: '设置', exact: true }).boundingBox(), panel)
      await shot(page, `settings-layout-${name}`)
      if (name === 'short') {
        await button('取消').scrollIntoViewIfNeeded()
        assert.ok(await content.evaluate(el => el.scrollTop > 0))
      }
      await button('取消').click()
      sizes.push({ viewport: [w, h], panel: [Math.round(panel.width), Math.round(panel.height)] })
    }
    await button('关于 Lunima').click()
    const release = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('desktop_release_info'))
    const pkg = JSON.parse(await readFile(new URL('../package.json', import.meta.url), 'utf8'))
    const core = await readFile(new URL('../../../crates/lunima-core/Cargo.toml', import.meta.url), 'utf8')
    assert.equal(release.desktop, pkg.version)
    assert.equal(release.core, core.match(/^version\s*=\s*"([^"]+)"/m)[1])
    const versions = page.getByLabel('本版内置组件', { exact: true })
    await versions.waitFor()
    assert.deepEqual(await versions.locator('dd').allTextContents(),
      [release.desktop, release.core, release.local_executor, release.tauri, release.sqlite, release.qq_adapter].filter(Boolean))
    assert.equal(release.update_status, 'not_configured')
    assert.ok(await button('检查更新').isDisabled())
    await page.getByText('尚未配置更新源。', { exact: true }).waitFor()
    assert.deepEqual(bounds(), nativeBefore)
  } finally {
    await cdp.send('Emulation.clearDeviceMetricsOverride')
    await cdp.detach()
    await button('关闭设置').click()
  }
  assert.deepEqual(bounds(), nativeBefore)
  console.log(JSON.stringify({ desktopLayout: 'sidebar and settings', activityWidth, retainedSidebar: dragged,
    settingsSizes: sizes, nativeWindowBounds: nativeBefore, releaseMetadata: 'matches the build', checkedForUpdates: false }))
  return page
}

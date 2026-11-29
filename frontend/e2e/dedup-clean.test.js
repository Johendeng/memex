// E2E: scan → select → clean must work in a WebView-like host with NO native
// JS dialogs. Root cause of the reported bug: wry/WebView2 never fires the
// native dialog events, so window.confirm() silently returned false and
// cleanDups() returned before sending cmd_dedup_clean — "点击清理没反应".
// This test stubs window.confirm/alert to behave exactly like wry (no-op,
// false) and asserts the in-app dialog path still delivers the API call.
import { chromium } from 'playwright'

const BASE = process.env.PREVIEW_BASE || 'http://127.0.0.1:4173'

let failed = 0
function check(name, cond, extra = '') {
  if (cond) console.log(`  ✓ ${name}`)
  else { failed++; console.log(`  ✗ ${name} ${extra}`) }
}

const browser = await chromium.launch()
const page = await browser.newPage()

// ---- Simulate the wry host: native dialogs silently no-op ----
await page.addInitScript(() => {
  window.confirm = () => false   // wry: never shows, returns false
  window.alert = () => {}        // wry: never shows
  window.__TAURI__ = undefined
})

// ---- Mock the /api bridge ----
const calls = []
await page.route('**/api', async (route) => {
  const body = route.request().postDataJSON()
  calls.push(body)
  let resp = {}
  switch (body.cmd) {
    case 'cmd_info': resp = { files: 3, chunks: 30, bigrams: 300, folders: 1, total_bytes: 12345, ext_dist: {} }; break
    case 'cmd_tags_dims': resp = { dims: [] }; break
    case 'cmd_confidence_list': resp = { records: [], stats: {} }; break
    // onMounted now reads state only — no cached result, no scan started.
    case 'cmd_dedup_status':
      resp = { scanning: false, has_result: false }; break
    case 'cmd_dedup_scan':
      // User clicked 扫描重复 → one dup group.
      resp = {
        scanning: false, from_cache: true, hashed: 0, hash_total: 0,
        total_groups: 1, total_dup_files: 1, total_savings_bytes: 1024,
        groups: [{
          hash: 'deadbeef', file_name: 'report.pdf', savings_bytes: 1024,
          copies: [
            { file_id: 1, path: 'C:/keep/report.pdf', depth: 2 },
            { file_id: 2, path: 'C:/keep/a/report.pdf', depth: 3 },
          ],
        }],
      }
      break
    case 'cmd_dedup_clean':
      resp = { deleted_files: 1, freed_bytes: 1024, tagged_files: 1, errors: [] }
      break
    default: resp = {}
  }
  await route.fulfill({ json: resp })
})

await page.goto(`${BASE}/#/stats`)
await page.waitForTimeout(1500)

// 1. Before a scan the dedup section shows the idle hint (no groups, no clean button)
const btnBefore = await page.locator('button:has-text("确认清理")').count()
check('清理按钮在扫描前不存在', btnBefore === 0, '(dup section 未初始化时无清理按钮)')

// 2. Scan
await page.click('button:has-text("扫描重复")')
await page.waitForTimeout(800)
check('扫描后出现 1 组重复', (await page.locator('.dup-badge').first().textContent()).includes('1'))

// 3. Select the group
await page.locator('.dup-check input').first().check()
await page.waitForTimeout(200)

// 4. Click clean — with native confirm stubbed to false (the wry behavior)
await page.click('button:has-text("确认清理")')
await page.waitForTimeout(500)

// 5. THE BUG: with the old code, nothing further would happen (confirm()
// returned false). With the fix, the in-app dialog must appear.
const dlgVisible = await page.locator('.dlg').isVisible()
check('应用内确认框弹出（wry 下原生 confirm 无效）', dlgVisible)

if (dlgVisible) {
  // 6. Confirm deletion in the in-app dialog — type-to-confirm: the danger
  // button must stay disabled until the user types 删除
  const btnDisabled = await page.locator('.dlg-btn-primary').isDisabled()
  check('郑重确认：输入前删除按钮禁用', btnDisabled)
  if (await page.locator('.dlg-input').isVisible()) {
    await page.fill('.dlg-input', '删')
    check('输入不完整时仍禁用', await page.locator('.dlg-btn-primary').isDisabled())
    await page.fill('.dlg-input', '删除')
    check('输入「删除」后启用', !(await page.locator('.dlg-btn-primary').isDisabled()))
  } else {
    check('郑重确认输入框存在', false, '（.dlg-input 未出现）')
  }
  await page.click('.dlg-btn-primary')
  await page.waitForTimeout(500)

  const cleanCall = calls.find(c => c.cmd === 'cmd_dedup_clean')
  check('cmd_dedup_clean 已发到后端', !!cleanCall, '（若失败 = 修复前症状：无反应）')
  if (cleanCall) check('清理参数包含所选 hash', cleanCall.args?.hashes?.[0] === 'deadbeef')
  await page.waitForTimeout(500)
  check('清理结果已展示', (await page.locator('.dup-clean-result').textContent()).includes('已删除'))
}

// 7. Cancel path: dialog cancel must NOT send a clean call
const cleanCallsBefore = calls.filter(c => c.cmd === 'cmd_dedup_clean').length
await page.locator('.dup-check input').first().check()
await page.click('button:has-text("确认清理")')
await page.waitForTimeout(400)
if (await page.locator('.dlg').isVisible()) {
  await page.click('.dlg-overlay .dlg-btn:not(.dlg-btn-primary)') // cancel button
  await page.waitForTimeout(400)
  const cleanCallsAfter = calls.filter(c => c.cmd === 'cmd_dedup_clean').length
  check('取消对话框不发送清理请求', cleanCallsAfter === cleanCallsBefore)
}

await browser.close()
if (failed) { console.log(`\nFAILED: ${failed}`); process.exit(1) }
console.log('\nALL PASSED')

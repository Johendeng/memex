// E2E: dedup scan results must survive concurrent index updates.
// Root cause of the reported bug: while embedding/reindexing rewrites
// meta.json (embed_in_progress), the scan-cache fingerprint (files.len,
// last file_id, tags.len) flipped every few seconds → the cached scan was
// judged invalid → cmd_dedup_scan started over / served an empty result,
// wiping 3964 groups off the screen seconds after they appeared.
// Fixed behavior verified here:
//   1. While the index updates, a cached result is served with
//      stale=true / index_updating=true — NOT dropped to empty.
//   2. The UI keeps the previous full result and shows the
//      "索引更新中 · 结果可能过期" badge instead of clearing.
//   3. When the update finishes, the next scan serves fresh (stale=false)
//      and the badge disappears.
import { chromium } from 'playwright'

const BASE = process.env.PREVIEW_BASE || 'http://[::1]:4173'

let failed = 0
function check(name, cond, extra = '') {
  if (cond) console.log(`  ✓ ${name}`)
  else { failed++; console.log(`  ✗ ${name} ${extra}`) }
}

const browser = await chromium.launch()
const page = await browser.newPage()

// Stateful /api mock: one dup group; index_updating flips per scenario.
let updating = false
let servedStale = null
let scanCallCount = 0
await page.route('**/api', async (route) => {
  const body = route.request().postDataJSON()
  let resp = {}
  switch (body.cmd) {
    case 'cmd_info': resp = { files: 3, chunks: 30, bigrams: 300, folders: 1, total_bytes: 12345, ext_dist: {} }; break
    case 'cmd_tags_dims': resp = { dims: [] }; break
    case 'cmd_confidence_list': resp = { records: [], stats: {} }; break
    // onMounted reads the persisted cache (read-only) instead of re-scanning.
    case 'cmd_dedup_status':
      resp = {
        scanning: false, has_result: true, from_cache: true, stale: false, index_updating: false,
        hashed: 0, hash_total: 0,
        groups: [{
          hash: 'deadbeef', file_name: 'report.pdf', savings_bytes: 1024,
          copies: [
            { file_id: 1, path: 'C:/keep/report.pdf', depth: 2, size: 1024 },
            { file_id: 2, path: 'C:/keep/a/report.pdf', depth: 3, size: 1024 },
          ],
        }],
        total_groups: 1, total_dup_files: 1, total_savings_bytes: 1024,
      }
      break
    case 'cmd_dedup_scan': {
      scanCallCount++
      const group = {
        hash: 'deadbeef', file_name: 'report.pdf', savings_bytes: 1024,
        copies: [
          { file_id: 1, path: 'C:/keep/report.pdf', depth: 2, size: 1024 },
          { file_id: 2, path: 'C:/keep/a/report.pdf', depth: 3, size: 1024 },
        ],
      }
      if (updating) {
        // While the index updates, even a fingerprint-mismatched cache is
        // served, marked stale. (Empty groups = stale cache wiped by the old
        // code; groups present = cache served as this fix does.)
        resp = {
          scanning: false, from_cache: true, stale: servedStale, index_updating: true,
          hashed: 0, hash_total: 0,
          groups: servedStale ? [] : [group],
          total_groups: servedStale ? 0 : 1,
          total_dup_files: servedStale ? 0 : 1,
          total_savings_bytes: servedStale ? 0 : 1024,
        }
      } else {
        resp = {
          scanning: false, from_cache: true, stale: false, index_updating: false,
          hashed: 0, hash_total: 0,
          groups: [group], total_groups: 1, total_dup_files: 1, total_savings_bytes: 1024,
        }
      }
      break
    }
    default: resp = {}
  }
  await route.fulfill({ json: resp })
})

await page.goto(`${BASE}/#/stats`)
await page.waitForTimeout(1200)

// 1. Fresh state: index idle → scan shows 1 group, no stale badge
check('空闲索引：扫描结果显示 1 组重复',
  (await page.locator('.dup-badge').first().textContent()).includes('1'))
check('空闲索引：无过期提示', (await page.locator('.dup-badge.stale').count()) === 0)

// 2. THE BUG SCENARIO: index starts updating, cache goes stale.
//    Old behavior: result wiped to empty within seconds.
//    New behavior: previous result kept + stale badge shown.
updating = true
servedStale = true
await page.click('button:has-text("扫描重复")')
await page.waitForTimeout(600)
check('索引更新+缓存过期：仍保留 1 组重复（不被清空）',
  (await page.locator('.dup-badge').first().textContent()).includes('1'),
  '（若失败 = 复现原 bug：结果被清空）')
const staleBadge = await page.locator('.dup-badge.stale').count()
check('索引更新+缓存过期：显示「索引更新中 · 结果可能过期」提示', staleBadge === 1)

// 3. Update finishes → next scan serves fresh; badge disappears
updating = false
servedStale = false
await page.click('button:has-text("扫描重复")')
await page.waitForTimeout(600)
check('索引更新结束：结果恢复正常', (await page.locator('.dup-badge').first().textContent()).includes('1'))
check('索引更新结束：过期提示消失', (await page.locator('.dup-badge.stale').count()) === 0)

// 4. A completed scan returning EMPTY groups must REPLACE the previous
//    result (e.g. all dups cleaned) — the old groups must not linger.
//    This is the auto-review scenario: stale responses keep the old
//    result, but normal empty responses must clear it.
const mkGroup = () => ({
  hash: 'deadbeef', file_name: 'report.pdf', savings_bytes: 1024,
  copies: [
    { file_id: 1, path: 'C:/keep/report.pdf', depth: 2, size: 1024 },
    { file_id: 2, path: 'C:/keep/a/report.pdf', depth: 3, size: 1024 },
  ],
})
let respGroups = [mkGroup()]
await page.route('**/api', async (route) => {
  const body = route.request().postDataJSON()
  let resp = {}
  switch (body.cmd) {
    case 'cmd_info': resp = { files: 3, chunks: 30, bigrams: 300, folders: 1, total_bytes: 12345, ext_dist: {} }; break
    case 'cmd_tags_dims': resp = { dims: [] }; break
    case 'cmd_confidence_list': resp = { records: [], stats: {} }; break
    case 'cmd_dedup_scan':
      resp = {
        scanning: false, from_cache: true, stale: false, index_updating: false,
        hashed: 0, hash_total: 0,
        groups: respGroups, total_groups: respGroups.length,
        total_dup_files: respGroups.length, total_savings_bytes: respGroups.length ? 1024 : 0,
      }
      break
    default: resp = {}
  }
  await route.fulfill({ json: resp })
})
respGroups = []
await page.click('button:has-text("扫描重复")')
await page.waitForTimeout(600)
check('正常完成且无重复：旧结果被清除（显示「未发现重复文件」）',
  (await page.locator('text=未发现重复文件').count()) === 1,
  '（若失败 = 旧重复组残留，被当作当前结果展示）')
check('正常完成且无重复：过期提示不出现', (await page.locator('.dup-badge.stale').count()) === 0)

await browser.close()
if (failed) { console.log(`\nFAILED: ${failed}`); process.exit(1) }
console.log('\nALL PASSED')

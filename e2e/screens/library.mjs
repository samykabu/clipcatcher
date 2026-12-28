// Screen scenarios of the clip library on the real app: clipping through the browser bridge, editing and
// saving, conflicts and kept drafts, moving and deleting with Undo, the layouts, saved views and canvases.
// Run one by hand: CF_APP_DIR=test_evidence/bin node e2e/screens/try.mjs e2e/screens/library.mjs <name>
import assert from 'node:assert/strict'
import { existsSync, readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { bridge, restart, seed, shot, unlock, until, world } from './kit.mjs'

/** The file of a clip on disk: must be an encrypted `.md.age` that holds none of the given words in plain. */
function sealed(vaultPath, doc, ...words) {
  assert.equal(doc.encrypted, true, 'the hub says the clip is encrypted')
  assert.match(doc.relativePath, /\.md\.age$/)
  const file = join(vaultPath, ...doc.relativePath.split('/'))
  assert(existsSync(file), 'the file is on disk: ' + doc.relativePath)
  const data = readFileSync(file)
  for (const word of words.filter(Boolean)) for (const encoding of ['utf8', 'utf16le'])
    assert(!data.includes(Buffer.from(word, encoding)), `"${word}" is readable in ${doc.relativePath}`)
  return file
}
const toastOf = (page, text) => page.locator('#layer .toast', { hasText: text }).last()
async function toast(page, text, limit = 8000) { const t = toastOf(page, text); await t.waitFor({ timeout: limit }); return t }
const menuItem = (page, name) => page.locator('.menu .mi:has(.ml:text-is(' + JSON.stringify(name) + '))').first()
const treeItem = (page, name) => page.getByRole('tree', { name: 'Clip folders' }).locator('.tr', { has: page.locator('.lbl', { hasText: new RegExp('^' + name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '$') }) }).first()
async function expand(page, name, open = true) {
  const row = treeItem(page, name)
  await row.waitFor()
  if ((await row.getAttribute('aria-expanded')) !== String(open)) await row.locator('.tw').click()
  await page.waitForFunction(([el, want]) => el.getAttribute('aria-expanded') === want, [await row.elementHandle(), String(open)])
}
const tab = (page, name) => page.getByRole('tablist', { name: 'Tabs' }).getByRole('tab', { name })
async function openLibrary(page, folder) {
  await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: 'Clips', exact: true }).click()
  await page.locator('.content.lib .base-h').waitFor()
  if (folder) { await treeItem(page, folder).click(); await page.locator('.base-h h1', { hasText: folder }).waitFor() }
}
const card = (page, title) => page.locator('.content.lib [data-list] [data-id]', { has: page.getByRole('heading', { name: title, exact: true }) }).first()
async function clipsOf(v, query = {}) { return (await v('clips_page', { query, limit: 200 })).items }
/* =====================================================================================================
 * 1. A clip saved by the browser extension shows up by itself and reads as the page it came from
 * ===================================================================================================== */
const ARTICLE = base => ['# Bridge article', '', 'Intro paragraph with **bold** words and a marker plainmarkerzq.', '', '## First part', '',
  `![Pic nine](${base}/pic/9.png)`, '', '```rust', 'fn main() { println!("hi"); }', '```', '',
  '| Name | Count |', '|:-----|------:|', '| alpha | 1 |', '| beta | 22 |', '', '> A quoted line.', '',
  '- one', '  - nested one', '  - nested two', '- two', '', '## القسم العربي', '', 'هذه فقرة عربية للاختبار تكتب من اليمين إلى اليسار.', '',
  ...Array.from({ length: 30 }, (_, i) => [`Filler paragraph ${i + 1}. ` + 'A small, boring format tends to outlive the clever one that replaced it. '.repeat(4), '']).flat(),
  '### Deep part', '', 'The very end of the article.', ''].join('\n')

async function clipThroughBridgeSteps({ a, page, base, vaultId, v, path }) {
  // The person is on Home and does nothing; the extension saves a page.
  await page.getByRole('region', { name: 'Recent clips' }).waitFor()
  const before = (await v('clips_page', { query: {} })).total
  const reply = bridge(a, { vaultId, title: 'Bridge article', url: base + '/a/9', targetFolder: 'Fresh/Inside', tags: ['probe'], markdown: ARTICLE(base) })
  assert.match(reply.filePath, /^clips\/Fresh\/Inside\/.*\.md\.age$/)
  const recent = page.getByRole('region', { name: 'Recent clips' })
  await recent.getByRole('article', { name: 'Bridge article' }).waitFor({ timeout: 10000 })   // no reload: the window follows the hub's event
  await recent.getByRole('button', { name: `All ${before + 1} clips` }).waitFor()
  // The folder that did not exist is in the tree, with its child.
  await treeItem(page, 'Fresh').waitFor()
  await expand(page, 'Fresh')
  await treeItem(page, 'Inside').waitFor()
  await shot(a, 'library-bridge-home')

  // What the hub stored.
  const doc = await v('clip_get', { id: reply.itemId })
  assert.equal(doc.folder, 'Fresh/Inside'); assert.deepEqual(doc.properties.tags, ['probe']); assert.equal(doc.properties.source, base + '/a/9')
  assert(doc.markdown.includes('| alpha | 1 |') && doc.markdown.includes('```rust') && doc.markdown.includes('هذه فقرة عربية'))
  sealed(path, doc, 'plainmarkerzq', 'Bridge article', 'هذه فقرة عربية')

  // Open it and read.
  await recent.getByRole('article', { name: 'Bridge article' }).getByRole('heading').click()
  const reader = page.locator('.content.lib article.reader')
  await reader.locator('h1.title', { hasText: 'Bridge article' }).waitFor()
  assert.equal(await reader.getByText('Bridge article', { exact: true }).count(), 1, 'the title shows once (the first heading repeats it)')
  const props = reader.getByRole('region', { name: 'Properties' })
  await props.getByRole('button', { name: /^Folder: Fresh \/ Inside/ }).waitFor()
  await props.getByRole('button', { name: /^Source: 127\.0\.0\.1/ }).waitFor()
  await props.getByRole('button', { name: '#probe' }).waitFor()
  await props.getByRole('button', { name: /^File: clips\/Fresh\/Inside\/.*\.md\.age/ }).waitFor()
  // The picture is really drawn.
  const picture = reader.getByRole('img', { name: 'Pic nine' })
  await picture.scrollIntoViewIfNeeded()
  await until(() => picture.evaluate(img => img.complete && img.naturalWidth > 0), 'the remote picture to be drawn', 10000)
  // Code with its language and Copy.
  const code = reader.locator('.codeblock')
  assert.equal((await code.locator('.code-h span').first().textContent()).trim(), 'rust')
  await code.getByRole('button', { name: 'Copy' }).waitFor()
  assert.equal(await code.locator('pre code').textContent(), 'fn main() { println!("hi"); }')
  // A table as a table, with its alignment.
  const table = reader.getByRole('region', { name: 'Table' }).getByRole('table')
  assert.deepEqual(await table.getByRole('columnheader').allTextContents(), ['Name', 'Count'])
  assert.deepEqual(await table.getByRole('cell').allTextContents(), ['alpha', '1', 'beta', '22'])
  assert.equal(await table.getByRole('cell', { name: '22' }).evaluate(td => getComputedStyle(td).textAlign), 'right')
  await reader.locator('blockquote', { hasText: 'A quoted line.' }).waitFor()
  assert.equal(await reader.locator('.prose > ul > li > ul > li').count(), 2, 'the nested list is nested')
  // Arabic reads from the right.
  const arabic = reader.locator('.prose p', { hasText: 'هذه فقرة عربية' })
  assert.deepEqual(await arabic.evaluate(p => [p.getAttribute('dir'), getComputedStyle(p).direction, getComputedStyle(p).textAlign]), ['auto', 'rtl', 'start'])
  const box = await arabic.evaluate(p => { const r = document.createRange(); r.selectNodeContents(p); const t = r.getBoundingClientRect(), b = p.getBoundingClientRect(); return [b.right - t.right, t.left - b.left] })
  assert(box[0] < 2 && box[1] > 20, 'the Arabic paragraph sits at the right edge: ' + box)
  await shot(a, 'library-bridge-clip')

  // Minutes and words in the status bar.
  const status = page.getByRole('contentinfo', { name: 'Status' })
  await status.getByText(new RegExp(`^${doc.minutes} min read, ${doc.words.toLocaleString('en')} words,`)).waitFor()
  await reader.locator('.kicker', { hasText: `${doc.minutes} min read` }).waitFor()

  // The outline in the right sidebar jumps to a heading.
  if (await page.getByRole('button', { name: 'Show right sidebar' }).count()) await page.getByRole('button', { name: 'Show right sidebar' }).click()
  const right = page.getByRole('complementary', { name: 'Right sidebar' })
  await right.locator('.side-body', { hasText: 'Fresh / Inside' }).waitFor()
  await right.getByRole('button', { name: 'Outline and links' }).click()
  assert.deepEqual(await right.locator('.ol button').allTextContents(), ['Bridge article', 'First part', 'القسم العربي', 'Deep part'])
  const scroller = page.locator('.content.lib .doc')
  assert.equal(await scroller.evaluate(el => el.scrollTop), 0)
  await right.locator('.ol button', { hasText: 'Deep part' }).click()
  const deep = reader.getByRole('heading', { name: 'Deep part' })
  await until(async () => { const [top, bottom, y] = await deep.evaluate(h => { const s = h.closest('.doc').getBoundingClientRect(); return [s.top, s.bottom, h.getBoundingClientRect().top] }); return y >= top - 2 && y < bottom }, 'the outline to bring "Deep part" into view', 5000)
  assert((await scroller.evaluate(el => el.scrollTop)) > 300)
  await shot(a, 'library-bridge-outline')
  await right.getByText('Attachments', { exact: true }).waitFor()
  await right.locator('.rprop').first().waitFor()
  await right.getByRole('button', { name: 'Properties', exact: true }).click()
  await right.getByText('Encrypted', { exact: true }).waitFor()
  await shot(a, 'library-bridge-properties')
  // Reading progress is kept by the hub (the scroll above), and the clip is marked read.
  const read = await until(async () => { const now = await v('clip_get', { id: reply.itemId }); return now.progress > 50 && now }, 'reading progress to reach the hub', 6000)
  assert.equal(read.read, true)
  assert.match(await status.textContent(), /\d+% read|read to the end/)
  await page.getByRole('button', { name: 'Hide right sidebar' }).click()
}
/* =====================================================================================================
 * A clip whose pictures are still on the web shows them, fetched by the app; "Get pictures" brings them in
 * ===================================================================================================== */
const WEB_CLIP = base => ['The picture below is on the web.', '', `![A disc on a field](${base}/pic/7.png)`, '*Seen from above*', '',
  `A line with a small ![inline disc](${base}/pic/8.png) picture in it.`, '', '## القسم العربي', '', 'هذه فقرة عربية بعد الصورة تكتب من اليمين إلى اليسار.', '',
  `![صورة ثانية](${base}/pic/9.png)`, '', 'The end.', ''].join('\n')
/** Every file under `dir`, as full paths. */
function filesUnder(dir) {
  return existsSync(dir) ? readdirSync(dir, { withFileTypes: true }).flatMap(entry => entry.isDirectory() ? filesUnder(join(dir, entry.name)) : [join(dir, entry.name)]) : []
}
async function openWebClip(page, title) {
  await page.keyboard.press('Control+o')
  await page.keyboard.type(title)
  await page.locator('.pal-i[aria-selected=true]', { hasText: title }).waitFor()
  await page.keyboard.press('Enter')
  await page.locator('.lib .reader .title', { hasText: title }).waitFor()
  const figure = page.locator('.lib .prose figure', { has: page.locator('img.webpic') }).first(), img = figure.locator('img')
  await until(() => img.evaluate(el => el.complete && el.naturalWidth === 320 && el.dataset.state === 'shown'), 'the web picture of the clip', 20000)
  assert.match(await img.getAttribute('src'), /^http:\/\/picture\.localhost\/clip%3Ahttp/)
  assert.equal(await figure.locator('figcaption').innerText(), 'Seen from above')
  await until(() => page.locator('.lib .prose p img').first().evaluate(el => el.complete && el.naturalWidth === 320), 'the picture inside a line', 20000)
}
export async function webPictures(a) {
  const { page, base } = await world(a)
  const { v, path } = await seed(a, { plain: true, clips: false })
  // A vault of the first day keeps pictures; this person chose not to.
  assert.equal((await v('vault_settings_get')).keepPictures, true)
  await v('vault_settings_set', { change: { keepPictures: false } })
  const made = await v('clip_create', { title: 'Pictures on the web', markdown: WEB_CLIP(base) })
  assert.deepEqual(made.attachments.map(item => item.remote), [true, true, true])
  await openWebClip(page, 'Pictures on the web')
  assert(a.web.hits.includes('/pic/7.png') && a.web.hits.includes('/pic/8.png'), 'the app fetched the pictures from their site')
  // The Arabic part reads right to left, and its picture is there too.
  const arabic = page.locator('.lib .prose img[alt="صورة ثانية"]')
  await arabic.scrollIntoViewIfNeeded()
  await until(() => arabic.evaluate(el => el.complete && el.naturalWidth === 320), 'the picture after the Arabic heading', 20000)
  await page.locator('.lib .doc').evaluate(el => { el.scrollTop = 0 })
  await shot(a, 'web-pictures-light')
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark' })
  await shot(a, 'web-pictures-dark')
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light' })
  // The file still names the pictures by their web addresses.
  assert.equal((await v('clip_get', { id: made.id })).markdown.trim(), WEB_CLIP(base).trim())
  // "Get pictures" copies them into the vault, although the vault does not keep pictures.
  await page.locator('.vh').getByRole('button', { name: /^More: move/ }).click()
  await menuItem(page, 'Get pictures').click()
  await toast(page, '3 pictures kept in the vault.')
  const kept = await v('clip_get', { id: made.id })
  assert(!kept.markdown.includes(base), 'the text points at the copies')
  assert.deepEqual(kept.attachments.map(item => !!item.remote), [false, false, false])
  for (const item of kept.attachments) assert(existsSync(join(path, 'clips', item.target)), 'the copy lies beside the clip')
  const mine = page.locator('.lib .prose figure img').first()
  await until(async () => /^http:\/\/picture\.localhost\/vault%3A/.test(await mine.getAttribute('src')) && await mine.evaluate(el => el.complete && el.naturalWidth === 320), 'the picture from the vault', 20000)
  assert.equal(await page.locator('.lib .prose img.webpic').count(), 0)
  await page.locator('.vh').getByRole('button', { name: /^More: move/ }).click()
  await page.locator('.menu').waitFor()
  assert.equal(await menuItem(page, 'Get pictures').count(), 0, 'nothing is left to get')
  await page.keyboard.press('Escape')
  await shot(a, 'web-pictures-kept')
  // A Medium story as version 0.1.0 of the extension saved it: the picture is a link named after its file.
  // The reader shows such a link as a picture, and the app used to answer with the nameless chip.
  const medium = ['Press enter or click to view image in full size', '', `  [12.png](${base}/pic/12.png)`, '', 'Image: [Mistral AI](https://lab.example/news)', '',
    'Text under the picture.', '', `![Escaped](${base}/pic/13.png?q=1&amp;w=2)`, ''].join('\n')
  const old = await v('clip_create', { title: 'Saved by the first version', markdown: medium })
  assert.deepEqual(old.attachments.map(item => [item.target, item.remote]), [[base + '/pic/12.png', true], [base + '/pic/13.png?q=1&w=2', true]])
  await page.keyboard.press('Control+o')
  await page.keyboard.type('Saved by the first version')
  await page.locator('.pal-i[aria-selected=true]', { hasText: 'Saved by the first version' }).waitFor()
  await page.keyboard.press('Enter')
  await page.locator('.lib .reader .title', { hasText: 'Saved by the first version' }).waitFor()
  const first = page.locator('.lib .prose img.webpic').first()
  await until(() => first.evaluate(el => el.complete && el.naturalWidth === 320 && el.dataset.state === 'shown'), 'the picture of an old clip', 20000)
  assert.equal(await first.getAttribute('src'), 'http://picture.localhost/' + encodeURIComponent('clip:' + base + '/pic/12.png'))
  await until(() => page.locator('.lib .prose img[alt="Escaped"]').evaluate(el => el.complete && el.naturalWidth === 320), 'the picture with an escaped address', 20000)
  // The address asked for is the one the text stands for, not the way it is written.
  assert.equal(await page.locator('.lib .prose img[alt="Escaped"]').getAttribute('src'), 'http://picture.localhost/' + encodeURIComponent('clip:' + base + '/pic/13.png?q=1&w=2'))
  assert(a.web.hits.includes('/pic/12.png') && a.web.hits.includes('/pic/13.png'))
  assert.equal(await page.locator('.lib .prose .nopic').count(), 0)
  await shot(a, 'web-pictures-old-clip')
  await page.locator('.vh').getByRole('button', { name: /^More: move/ }).click()
  await menuItem(page, 'Get pictures').click()
  await toast(page, '2 pictures kept in the vault.')
  const now = await v('clip_get', { id: old.id })
  assert(!now.markdown.includes(base) && /\n {2}!\[\]\([0-9a-f-]+\.png\)\n/.test(now.markdown), 'the old link became a picture of the vault')
  // "Show pictures" off: the reader asks for none and keeps the link.
  const other = await v('clip_create', { title: 'No pictures please', markdown: `![A disc](${base}/pic/11.png)\n\nText.` })
  await a.call('app_settings_set', { change: { pictures: false } })
  await page.keyboard.press('Control+o')
  await page.keyboard.type('No pictures please')
  await page.locator('.pal-i[aria-selected=true]', { hasText: 'No pictures please' }).waitFor()
  await page.keyboard.press('Enter')
  await page.locator('.lib .prose').getByRole('button', { name: 'Picture: A disc' }).waitFor()
  assert.equal(await page.locator('.lib .prose img').count(), 0)
  assert(!a.web.hits.includes('/pic/11.png'), 'no picture is fetched while pictures are switched off')
  assert.equal(other.attachments[0].remote, true)
  await shot(a, 'web-pictures-off')
}
/** The same in an encrypted vault: the pictures show, and nothing of them lies in the app's data or in the vault. */
export async function webPicturesEncrypted(a) {
  const { page, base } = await world(a)
  const { v, path } = await seed(a, { clips: false })
  await v('vault_settings_set', { change: { keepPictures: false } })
  const made = await v('clip_create', { title: 'Pictures on the web', markdown: WEB_CLIP(base) })
  assert.equal(made.encrypted, true)
  await openWebClip(page, 'Pictures on the web')
  await shot(a, 'web-pictures-encrypted')
  // A stretch from the middle of the picture, and its address as written and as the window asks for it.
  const bytes = Buffer.from(await (await fetch(base + '/pic/7.png')).arrayBuffer()), part = bytes.subarray(bytes.length >> 1, (bytes.length >> 1) + 48)
  const addresses = ['/pic/7.png', encodeURIComponent('/pic/7.png')].map(text => Buffer.from(text))
  for (const file of [...filesUnder(a.profile), ...filesUnder(path)]) {
    let data
    try { data = readFileSync(file) } catch { continue }   // a file the running app holds open for itself
    assert(!data.includes(part), 'a picture lies readable on disk')
    for (const address of addresses) assert(!data.includes(address), 'a picture address lies readable on disk')
  }
  // Locked and unlocked again: the picture is asked for anew, nothing was kept.
  const before = a.web.hits.filter(hit => hit === '/pic/7.png').length
  await a.call('vault_lock', { vaultId: (await a.call('session_get', {})).vault.id })
  await unlock(a)
  await openWebClip(page, 'Pictures on the web')
  assert(a.web.hits.filter(hit => hit === '/pic/7.png').length > before, 'after a lock the picture comes from its site again')
}
export async function clipThroughBridge(a) {
  const { page, base } = await world(a); const { vaultId, v, path } = await seed(a)
  await clipThroughBridgeSteps({ a, page, base, vaultId, v, path })
}

export async function library(a) {
  const { page, base } = await world(a)
  const { vaultId, v } = await seed(a, { plain: true, clips: false })
  await page.locator('#left').getByRole('button', { name: 'New folder' }).click()
  await page.locator('.dialog input').fill('Archive')
  await page.getByRole('button', { name: 'Create folder' }).click()
  await treeItem(page, 'Archive').waitFor()
  for (let i = 1; i <= 34; i++) {
    await v('clip_create', { title: 'Notebook ' + i, folder: 'Archive', markdown: i === 7 ? 'Distinctive passage' : 'Field notes' })
  }
  await v('folder_add', { path: 'Inbox' })
  await expand(page, 'Archive')
  await page.locator('#left .tr.showall', { hasText: 'Show all 34' }).click()
  const count = text => page.locator('.lib .base-f .count', { hasText: text }).waitFor()
  await count('30 of 34')
  await shot(a, 'library-cards')
  await page.locator('.lib [data-list]').evaluate(el => { el.scrollTop = el.scrollHeight })
  await count('34 of 34')
  await shot(a, 'library-page-two')
  const search = page.locator('.lib .fsearch input')
  await search.fill('Distinctive')
  await count('1 of 1')
  const target = card(page, 'Notebook 7')
  await target.waitFor()
  await shot(a, 'library-inside')
  await target.click({ button: 'right' })
  await menuItem(page, 'Delete').click()
  const deleted = await toast(page, /Deleted/)
  await target.waitFor({ state: 'hidden' })
  await shot(a, 'library-deleted')
  await deleted.getByRole('button', { name: 'Undo' }).click()
  await target.waitFor()
  await target.hover()
  await target.getByRole('button', { name: 'Move to another folder' }).click()
  await menuItem(page, 'Inbox').click()
  const moved = await toast(page, /Moved/)
  assert.equal((await clipsOf(v)).find(x => x.title === 'Notebook 7').folder, 'Inbox')
  await shot(a, 'library-moved')
  await moved.getByRole('button', { name: 'Undo' }).click()
  await target.waitFor()
  await search.fill('')
  await page.locator('.lib .seg button', { hasText: 'Unread' }).click()
  await page.locator('.lib .seg button[aria-pressed=true]', { hasText: 'Unread' }).waitFor()
  await count('of 34')
  await shot(a, 'library-filter')
  await page.locator('.lib .seg button', { hasText: 'All' }).click()
  await page.getByRole('button', { name: 'New view from what you see now' }).click()
  await page.locator('.dialog input').fill('Archive view')
  await page.getByRole('button', { name: 'Create view' }).click()
  await page.locator('.lib .vtab', { hasText: 'Archive view' }).waitFor()
  for (const [label, selector, layout] of [['Table', '.tbl tbody tr', 'table'], ['Board', '.board .bcard', 'board'], ['Timeline', '.tl-item', 'timeline']]) {
    await page.locator('.lib .tool[aria-label^="Layout"]').click()
    await menuItem(page, label).click()
    await page.locator('.lib ' + selector).first().waitFor()
    await shot(a, 'library-' + layout)
  }
  await page.keyboard.press('Control+Shift+f')
  await page.locator('.sr-page .search-top input').fill('Notebook')
  await page.locator('.sr-page [data-idx]').first().waitFor()
  await shot(a, 'search-first')
  await page.locator('.sr-page [data-idx]').last().scrollIntoViewIfNeeded()
  await page.locator('.sr-page [data-idx]').nth(33).waitFor()
  await shot(a, 'search-next')
  await page.getByRole('button', { name: 'Save search' }).click()
  const saved = page.locator('.sr-page .ops.saved .chip button').first()
  await saved.waitFor()
  await restart(a)
  await a.page.locator('#app .tab').first().waitFor()
  await a.page.keyboard.press('Control+Shift+f')
  await a.page.locator('.sr-page .ops.saved .chip button').first().click()
  await a.page.locator('.sr-page [data-idx]').first().waitFor()
  assert.equal(await a.page.locator('.sr-page .search-top input').inputValue(), 'Notebook')
  await shot(a, 'search-restored')
}

export async function editing(a) {
  const { page, base } = await world(a)
  const { vaultId, v, path } = await seed(a, { clips: false })
  const { itemId: id } = bridge(a, { vaultId, title: 'Workshop', url: base + '/a/8', markdown: 'Original text.' })
  const doc = () => v('clip_get', { id })
  const key = stroke => page.keyboard.press(stroke)
  await key('Control+p')
  await page.getByRole('combobox').fill('Open your clips')
  await page.locator('.pal-i[aria-selected=true]', { hasText: 'Open your clips' }).waitFor()
  await shot(a, 'keyboard-palette')
  await key('Enter')
  await card(page, 'Workshop').waitFor()
  await key('Control+o')
  await page.keyboard.type('Workshop')
  await page.locator('.pal-i[aria-selected=true]', { hasText: 'Workshop' }).waitFor()
  await shot(a, 'keyboard-switcher')
  await key('Enter')
  await page.locator('.lib .reader .title').waitFor()
  await key('e')
  const edit = page.locator('.lib.editing'), body = edit.locator('.cm-content')
  await body.waitFor()
  await until(() => body.evaluate(el => el === document.activeElement), 'editor focus')
  await key('Control+End')
  await page.keyboard.type('\n\n/heading')
  const heading = page.locator('.cfe-slash [role=option], .cfe-slash .cfe-mi').filter({ hasText: 'Heading 2' }).first()
  await heading.waitFor()
  await shot(a, 'editor-slash')
  await key('ArrowDown')
  await key('Enter')
  await page.keyboard.type('Workshop notes')
  await key('Control+s')
  await toast(page, /Saved\./)
  assert.match((await doc()).markdown, /^## Workshop notes/m)
  await shot(a, 'editor-keyboard-save')
  if (!await body.isVisible()) await key('e')
  await edit.locator('.title-in').fill('Workshop edited')
  await edit.getByRole('button', { name: 'Add a tag' }).click()
  await page.keyboard.type('weekend')
  await key('Enter')
  await edit.getByLabel('Author', { exact: true }).fill('Sam Writer')
  await body.click()
  await key('Control+End')
  await page.keyboard.type('\n\nImportant')
  await key('Shift+Home')
  await edit.getByRole('button', { name: /^Bold/ }).click()
  await shot(a, 'editor-visual')
  await edit.getByRole('button', { name: 'Markdown source' }).click()
  await body.getByText('**Important**', { exact: false }).first().waitFor()
  await body.click()
  await key('Control+End')
  await page.keyboard.type('\n\nWritten in source')
  await shot(a, 'editor-markdown')
  await key('Control+s')
  const saved = await until(async () => { const d = await doc(); return d.markdown.includes('Written in source') && d }, 'source saved')
  assert.deepEqual(saved.properties.tags, ['weekend'])
  assert.equal(saved.properties.author, 'Sam Writer')
  assert.match(saved.markdown, /\*\*Important\*\*/)
  sealed(path, saved, 'Written in source')
  if (!await body.isVisible()) await key('e')
  await body.click()
  await key('Control+End')
  await page.keyboard.type(' my revision')
  await v('clip_save', { id, expectedRevision: saved.revision, markdown: 'Other revision' })
  await key('Control+s')
  await edit.locator('.banner').waitFor()
  await shot(a, 'editor-conflict')
  assert.match((await doc()).markdown, /Other revision/)
  await edit.getByRole('button', { name: 'Replace the file with my edit' }).click()
  await page.getByRole('button', { name: 'Replace the file', exact: true }).click()
  await until(async () => (await doc()).markdown.includes('my revision'), 'conflict resolved')
  if (await body.isVisible()) await edit.getByRole('button', { name: 'Close', exact: true }).click()
  await page.locator('.lib .reader .title', { hasText: 'Workshop edited' }).waitFor()
  await page.locator('.lib .reader .prose', { hasText: 'my revision' }).waitFor()
  await shot(a, 'editor-resolved')
  await key('Control+w')
  await page.locator('#left .side-tabs [aria-label="Tags"]').click()
  const tag = page.getByRole('tree', { name: 'Tags' }).getByRole('treeitem').filter({ hasText: 'weekend' })
  await tag.click()
  await card(page, 'Workshop edited').click()
  await page.locator('.lib .reader .title', { hasText: 'Workshop edited' }).waitFor()
  await page.getByRole('button', { name: '#weekend' }).first().click()
  await menuItem(page, 'Show all clips tagged #weekend').click()
  await card(page, 'Workshop edited').waitFor()
  await shot(a, 'library-tags')
}

export async function canvas(a) {
  const { page } = await world(a)
  const { v } = await seed(a, { plain: true, clips: false })
  const { id } = await v('clip_create', { title: 'Field guide', markdown: 'Blue heron' })
  await page.locator('#ribbon').getByRole('button', { name: 'Canvases' }).click()
  await page.locator('.cv .cn').first().waitFor()
  await shot(a, 'canvas-whole')
  await page.locator('.crumb button', { hasText: 'Canvases' }).click()
  await menuItem(page, 'New canvas…').click()
  await page.locator('.dialog input').fill('Winter reading')
  await page.locator('.dialog .btn.pri').click()
  await page.getByText('Nothing on this canvas yet').waitFor()
  await page.getByRole('button', { name: 'Add note' }).first().click()
  await page.locator('.cn-edit').fill('Read this first')
  await page.keyboard.press('Control+Enter')
  const note = page.locator('.cn.note', { hasText: 'Read this first' })
  await note.waitFor()
  const x = await note.evaluate(el => parseFloat(el.style.left))
  await page.keyboard.press('Alt+ArrowRight')
  await until(() => note.evaluate((el, x) => parseFloat(el.style.left) > x, x), 'note moved')
  await page.locator('#status', { hasText: 'Canvas saved' }).waitFor()
  await shot(a, 'canvas-note')
  await openLibrary(page)
  await card(page, 'Field guide').click({ button: 'right' })
  await menuItem(page, 'Winter reading').click()
  await toast(page, /Added to/)
  const map = (await v('canvases_list')).find(c => c.name === 'Winter reading')
  const stored = await v('canvas_get', { id: map.id })
  assert.equal(stored.nodes.length, 2)
  assert(stored.nodes.some(node => node.ref === id))
  await tab(page, 'Winter reading').click()
  await page.locator('.cv .cn').nth(1).waitFor()
  await page.getByRole('button', { name: 'Fit everything' }).click()
  await shot(a, 'canvas-combined')
}

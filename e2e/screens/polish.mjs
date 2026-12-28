// What a new user sees first, on the real app: a vault on its first day and its first clips.
// Run by hand: node e2e/screens/try.mjs e2e/screens/polish.mjs firstDay
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { arm, restart, seed, shot, unlock, until, world } from './kit.mjs'

const STARTER = ['All clips', 'By folder', 'Table', 'Saved by day', 'To file']
const tabNames = async page => (await page.locator('#work .tab .t').allInnerTexts()).map(text => text.trim())
/** The same screen in both themes, at the size the pictures are compared at. */
async function both(a, name) {
  for (const theme of ['light', 'dark']) {
    await a.page.evaluate(theme => { document.documentElement.dataset.theme = theme }, theme)
    await a.page.waitForTimeout(200)
    await shot(a, `${name}-${theme}`)
  }
  await a.page.evaluate(() => { document.documentElement.dataset.theme = 'light' })
}
/** Says which step of the scenario did not hold; the runner prints only where an error was thrown. */
async function step(label, run) { try { return await run() } catch (error) { console.error('firstDay did not get past: ' + label); throw error } }
const stored = page => page.evaluate(() => Object.entries(localStorage).concat(Object.entries(sessionStorage)))

export async function firstDay(a) {
  const { base } = await world(a)
  // An encrypted vault with nothing in it, as first run leaves it when its optional steps are skipped.
  const { vaultId, v } = await seed(a, { clips: false })
  const page = a.page
  page.setDefaultTimeout(20000)
  await page.setViewportSize({ width: 1280, height: 800 })

  /* ---------- the first day: the five views, no folders ---------- */
  const views = await v('views_list', { kind: 'clips' })
  assert.deepEqual(views.map(view => view.name), STARTER)
  assert.deepEqual(views.map(view => view.id), ['all-clips', 'by-folder', 'table', 'saved-by-day', 'to-file'])
  assert.deepEqual(await v('views_list', { kind: 'articles' }), [])
  const tree = await v('folders_tree')
  assert.deepEqual([tree.folders, tree.defaultFolder, tree.clips], [[], '', 0])
  const viewTree = page.getByRole('tree', { name: 'Clip views' })
  await viewTree.getByRole('treeitem').first().waitFor()
  assert.deepEqual((await viewTree.locator('.lbl').allInnerTexts()).map(text => text.trim()), STARTER, 'the sidebar lists the five views')
  await page.locator('#left').getByText('No folders yet.').waitFor()
  await page.getByRole('heading', { name: 'Your clips', level: 1 }).waitFor()
  await both(a, 'polish-firstday-home')

  /* ---------- the first clip goes to the top of the vault and is reached through "All clips" ---------- */
  const clip = await v('clip_from_address', { url: base + '/a/3' })
  assert.equal(clip.folder, '')
  const all = viewTree.getByRole('treeitem', { name: /All clips/ })
  await until(async () => /\b1\b/.test(await all.innerText()), 'the count 1 beside All clips')
  await all.click()
  const list = page.locator('.content.lib [data-list]')
  await list.getByRole('heading', { name: 'Clocks that agree a little' }).waitFor()
  assert.equal(await page.locator('.content.lib .more.end').count(), 0, 'one clip needs no word about the end of the list')
  await both(a, 'polish-firstday-library')
  // The views are also the tabs of the library, and "All clips" cannot be deleted.
  for (const name of STARTER) await page.locator('.content.lib .base-h').getByText(name, { exact: true }).first().waitFor()
  await assert.rejects(v('view_delete', { id: 'all-clips' }), { code: 'conflict' })
  await v('view_delete', { id: 'table' })
  await until(async () => (await viewTree.locator('.lbl').allInnerTexts()).length === 4, 'the deleted view leaving the sidebar')

  /* ---------- a card without a picture: its foot starts at the card's text edge; the box shows on hover ---------- */
  for (const title of ['Notebook 10', 'Notebook 9']) await v('clip_create', { title, markdown: 'A note of my own, without a picture.' })
  const card = list.locator('[data-id]', { has: page.getByRole('heading', { name: 'Notebook 9', exact: true }) }).first()
  await card.waitFor()
  await page.mouse.move(5, 5)
  const edges = () => card.evaluate(el => ({ title: el.querySelector('h3').getBoundingClientRect().left, foot: el.querySelector('.cf .age').getBoundingClientRect().left,
    box: Number(getComputedStyle(el.querySelector('.pick')).opacity) }))
  await until(async () => (await edges()).box === 0, 'the select box hidden while the pointer is away')
  const rest = await edges()
  assert.ok(Math.abs(rest.title - rest.foot) < 1.5, `"written today" starts at the title's edge (${rest.title} and ${rest.foot})`)
  await both(a, 'polish-firstday-cards')
  await card.hover()
  await until(async () => (await edges()).box === 1, 'the select box on hover')
  assert.ok((await edges()).foot > rest.foot + 10, 'the foot makes room for the box while it shows')
  await page.mouse.move(5, 5)

  /* ---------- tabs: kept in the vault, captions back after a restart, nothing of the vault in the web view ---------- */
  await page.getByRole('navigation', { name: 'Main' }).getByRole('button', { name: 'Home', exact: true }).click()
  await page.getByRole('region', { name: 'Recent clips' }).getByRole('article', { name: 'Clocks that agree a little' }).click()
  await page.locator('#work .reader .title', { hasText: 'Clocks that agree a little' }).waitFor()
  // Home in front, so the clip's tab is behind and can only name itself from what was kept.
  await page.locator('#work .tab', { hasText: 'Home' }).first().click()
  await page.getByRole('heading', { name: 'Your clips', level: 1 }).waitFor()
  const before = await tabNames(page)
  assert.equal(before.length, 3)
  assert.ok(before.includes('Clocks that agree a little'))
  // Written with Home in front: the layout is saved a moment after the last change.
  await step('the layout with its captions in the vault', () => until(async () => {
    const pane = (await v('layout_get')).layout?.panes?.[0], front = pane?.tabs.find(tab => tab.id === pane.active)
    return JSON.stringify(pane ?? {}).includes('Clocks that agree a little') && front?.hist[front.pos]?.view === 'home.home'
  }, 'captions in the vault'))
  assert.ok(!JSON.stringify(await stored(page)).includes('Clocks that agree'), 'no caption in the web view')
  // What an older build left in the web view: this vault's tabs with a caption, a saved search, and the tabs of a vault that is gone.
  await page.evaluate(id => {
    const old = { v: 1, panes: [{ tabs: [{ id: 't1', pinned: false, title: 'Left by an older build', hist: [{ view: 'home.home', params: {} }], pos: 0 }], active: 't1', stacked: false }], seq: 1 }
    localStorage.setItem('cf.shell/' + encodeURIComponent(id) + '/layout', JSON.stringify(old))
    localStorage.setItem('cf.shell/gone-vault/layout', JSON.stringify(old))
    localStorage.setItem('cf.shell/' + encodeURIComponent(id) + '/searches', JSON.stringify([{ text: 'tag:kept by an older build', scope: 'clips' }]))
  }, vaultId)
  // Locking is enough to see them go: it does not depend on the web view having written its storage to disk.
  await a.call('vault_lock', { vaultId })
  await page.getByRole('textbox', { name: 'Passphrase' }).waitFor({ timeout: 90000 })
  await step('older layouts leaving the web view while the vault is locked', () => until(async () => !JSON.stringify(await stored(page)).includes('Left by an older build'), 'no older layout'))
  await unlock(a)
  await step('the tabs after unlocking', () => until(async () => (await tabNames(page)).length === 3, 'three tabs'))
  assert.deepEqual(await tabNames(page), before, 'the tabs read as before after unlocking')
  await step('the older saved search moving into the vault', () => until(async () => (await a.call('searches_list', { vaultId })).some(item => item.text === 'tag:kept by an older build'), 'the older saved search'))
  await step('the last trace of the vault leaving the web view', () => until(async () => !JSON.stringify(await stored(page)).includes(vaultId), 'an empty web view'))
  const left = JSON.stringify(await stored(page))
  assert.ok(!left.includes('Clocks that agree') && !left.includes('gone-vault'), 'nothing of a vault in the web view')

  // A restart: the tabs and their captions come from the vault's database.
  await restart(a)
  await a.page.setViewportSize({ width: 1280, height: 800 })
  await a.page.getByRole('textbox', { name: 'Passphrase' }).waitFor({ timeout: 90000 })
  await unlock(a)
  await step('the three tabs after the restart', () => until(async () => (await tabNames(a.page)).length === 3, 'three tabs'))
  assert.deepEqual(await tabNames(a.page), before, 'the tabs read as before, also the one that is behind')
  assert.ok(!JSON.stringify(await stored(a.page)).includes(vaultId), 'nothing of the vault in the web view after the restart')
  assert.deepEqual((await a.call('views_list', { vaultId, kind: 'clips' })).map(view => view.name), STARTER.filter(name => name !== 'Table'), 'the deleted view stays deleted')
  await both(a, 'polish-firstday-restart')
}

/** The first file under `root` that holds one of `words` as it is (UTF-8 or UTF-16), or null. Files in use are skipped. */
function readable(root, words) {
  const patterns = words.flatMap(word => ['utf8', 'utf16le'].map(encoding => Buffer.from(word, encoding)))
  let files = 0, hit = null
  const walk = dir => {
    for (const item of readdirSync(dir, { withFileTypes: true })) {
      if (hit) return
      const path = join(dir, item.name)
      if (item.isDirectory()) { walk(path); continue }
      if (!item.isFile()) continue
      let data
      try { data = readFileSync(path) } catch (e) { if (['EBUSY', 'EPERM', 'ENOENT'].includes(e.code)) continue; throw e }
      files++
      if (patterns.some(pattern => data.includes(pattern))) hit = path
    }
  }
  walk(root)
  assert.ok(files > 5, 'the scan saw the files')
  return hit
}

/**
 * No edit is lost, on the real hub and the real window: an unsaved edit is in the vault's database while
 * it is typed, a lock that does not come from the window gets the last words first, a killed app
 * offers the edit again, and none of it can be read on the disk.
 */
export async function unsaved(a) {
  await world(a)
  const { vaultId, v } = await seed(a, { clips: false })
  // The window is a new one after the app was killed and started again: always the one of now.
  let page, edit, body
  const window = async () => {
    page = a.page
    page.setDefaultTimeout(20000)
    await page.setViewportSize({ width: 1280, height: 800 })
    edit = page.locator('.lib.editing')
    body = edit.locator('.cm-content')
  }
  await window()
  const at = async (label, run) => { try { return await run() } catch (error) { console.error('unsaved did not get past: ' + label); throw error } }
  const mark = () => 'Unsaved' + randomUUID().replaceAll('-', '')
  const [typed, last, title, later, atQuit] = [mark(), mark(), mark(), mark(), mark()]
  const made = await v('clip_create', { title: 'Draft on the real hub', markdown: 'In the file.' })
  const doc = () => v('clip_get', { id: made.id })
  const atEnd = async words => { await body.click(); await page.keyboard.press('Control+End'); await page.keyboard.type(words) }

  await at('opening the editor', async () => {
    await page.keyboard.press('Control+o')
    await page.keyboard.type('Draft on the real')
    await page.locator('.pal-i[aria-selected=true]', { hasText: 'Draft on the real hub' }).waitFor()
    await page.keyboard.press('Enter')
    await page.locator('.lib .reader .title').waitFor()
    await page.keyboard.press('e')
    await body.waitFor()
    await until(() => body.evaluate(el => el === document.activeElement), 'editor focus')
  })

  /* ---------- kept while typing: the whole edit, on the revision it started from ---------- */
  await at('the draft while typing', async () => {
    await edit.locator('.title-in').fill(title)
    await atEnd(' ' + typed)
    const kept = await until(async () => { const draft = (await doc()).draft; return draft?.text?.includes(typed) ? draft : null }, 'a draft written while typing', 15000)
    assert.ok(kept.text.includes(title), 'the changed title is in the draft')
    assert.ok(kept.markdown.includes(typed))
    assert.deepEqual(kept.baseRevision, made.revision)
    assert.ok(kept.id)
    const file = await doc()
    assert.equal(file.properties.title, 'Draft on the real hub', 'the file is untouched')
    assert.ok(!file.markdown.includes(typed))
  })

  /* ---------- a lock the window did not start: the hub asks the window to write, then locks ---------- */
  await at('the lock that asks the window first', async () => {
    await atEnd(' ' + last)
    const began = Date.now()
    await a.call('vault_lock', { vaultId, whenBusy: 'stop' })
    assert.ok(Date.now() - began < 5000, 'the lock did not wait long')
    await page.getByRole('textbox', { name: 'Passphrase' }).waitFor()
    assert.equal(readable(a.root, [typed, last, title]), null, 'nothing of the edit is readable on the disk while locked')
    await unlock(a)
    const draft = (await doc()).draft
    assert.ok(draft?.text.includes(last), 'the last words were written before the lock')
    assert.ok(draft.text.includes(title))
  })

  /* ---------- after unlock the edit goes on, with its title ---------- */
  await at('going on after the unlock', async () => {
    await page.locator('.lib.editing .cm-content, .lib .banner').first().waitFor()
    if (!await body.count()) await page.locator('.lib .banner').getByRole('button', { name: 'Continue editing' }).click()
    await body.waitFor()
    assert.equal(await edit.locator('.title-in').inputValue(), title)
    assert.ok((await body.innerText()).includes(last))
    await edit.locator('.banner', { hasText: 'This is your unsaved edit' }).waitFor()
    await both(a, 'polish-unsaved-editor')
  })

  /* ---------- Quit, as from the tray: the window writes the words of this very moment first ---------- */
  await at('the quit that asks the window first', async () => {
    await atEnd(' ' + atQuit)
    await a.stop()
    assert.equal(readable(a.root, [typed, last, title, atQuit]), null, 'nothing of the edit is readable on the disk after quitting')
    await a.start()
    await arm(a)
    await window()
    await unlock(a)
    assert.ok((await doc()).draft?.text.includes(atQuit), 'the words typed just before Quit were written')
    await page.locator('.lib.editing .cm-content, .lib .banner').first().waitFor()
    if (!await body.count()) await page.locator('.lib .banner').getByRole('button', { name: 'Continue editing' }).click()
    await body.waitFor()
    assert.ok((await body.innerText()).includes(atQuit))
  })

  /* ---------- the app is killed: at most the last seconds are gone, and the disk says nothing ---------- */
  await at('the kill', async () => {
    await atEnd(' ' + later)
    await until(async () => (await doc()).draft?.text.includes(later), 'the draft with the later words', 15000)
    await a.kill()
    assert.equal(readable(a.root, [typed, last, title, later]), null, 'nothing of the edit is readable on the disk after a kill')
    await a.start()
    await arm(a)
    await window()
    await unlock(a)
    const draft = (await doc()).draft
    assert.ok(draft?.text.includes(later) && draft.text.includes(title), 'the edit is there after the kill')
    assert.equal((await doc()).properties.title, 'Draft on the real hub')
  })

  /* ---------- offered until decided; saving ends it ---------- */
  await at('saving the kept edit', async () => {
    await page.locator('.lib.editing .cm-content, .lib .banner').first().waitFor()
    if (!await body.count()) {
      await page.locator('.lib .banner', { hasText: 'An unsaved edit was kept' }).waitFor()
      await both(a, 'polish-unsaved-offer')
      assert.ok((await doc()).draft, 'reading does not use the draft up')
      await page.locator('.lib .banner').getByRole('button', { name: 'Continue editing' }).click()
    }
    await body.waitFor()
    assert.equal(await edit.locator('.title-in').inputValue(), title)
    await edit.getByRole('button', { name: 'Save', exact: true }).click()
    await page.locator('.lib .reader .title', { hasText: title }).waitFor()
    await until(async () => (await doc()).draft === null, 'the draft gone after the save')
    const file = await doc()
    assert.equal(file.properties.title, title)
    assert.ok([typed, last, atQuit, later].every(word => file.markdown.includes(word)))
  })

  /* ---------- the offer on the reading page, and "Discard it" ---------- */
  await at('the offer and its discard', async () => {
    const other = await v('clip_create', { title: 'Offered until decided', markdown: 'In the file.' })
    await v('draft_keep', { id: other.id, draft: 'kept-by-test', text: null, markdown: 'In the file.\n\nKept words.', baseRevision: other.revision })
    await page.keyboard.press('Control+o')
    await page.keyboard.type('Offered until')
    await page.locator('.pal-i[aria-selected=true]', { hasText: 'Offered until decided' }).waitFor()
    await page.keyboard.press('Enter')
    const offer = page.locator('.lib .banner', { hasText: 'An unsaved edit was kept' })
    await offer.waitFor()
    await both(a, 'polish-unsaved-offer')
    assert.equal((await v('clip_get', { id: other.id })).draft.id, 'kept-by-test')
    await offer.getByRole('button', { name: 'Discard it' }).click()
    await offer.waitFor({ state: 'detached' })
    assert.equal((await v('clip_get', { id: other.id })).draft, null)
  })
}

/**
 * A canvas change that is still waiting when the page is left and the app quits right after: the queue
 * stays registered without its page, so Quit writes it first. On the real hub and the real window.
 */
export async function canvasQuit(a) {
  await world(a)
  const { v } = await seed(a)
  let page = a.page
  page.setDefaultTimeout(20000)
  const at = async (label, run) => { try { return await run() } catch (error) { console.error('canvasQuit did not get past: ' + label); throw error } }
  const clips = (await v('clips_page', { query: {} })).items.slice(0, 3).map(item => item.id)
  const made = await v('canvas_create', { name: 'Quit map', clipIds: clips })
  const first = made.nodes.find(node => node.type === 'clip')
  const place = async () => (await v('canvas_get', { id: made.id })).nodes.find(node => node.id === first.id).x
  await at('opening the canvas', async () => {
    await page.locator('#left').getByText('Quit map', { exact: true }).click()
    await page.locator('.cv .cn').first().waitFor()
  })
  await at('a move, away, and Quit at once', async () => {
    const card = page.locator(`.cv .cn[data-n="${first.id}"]`)
    await card.focus()
    await page.keyboard.press('Alt+ArrowRight')
    await page.keyboard.press('Alt+ArrowRight')
    // Away from the canvas before its save timer, then Quit before anything else happens.
    await page.locator('#work .tab', { hasText: 'Home' }).first().click()
    await a.stop()
  })
  await at('the move after the next start', async () => {
    await a.start()
    await arm(a)
    page = a.page
    await unlock(a)
    assert.equal(await place(), first.x + 24, 'both steps of the move were written before the app quit')
  })
}

/** One canvas in two panes on the real app: one pane edits, the other follows read-only and takes over when asked. */
export async function canvasTwoPanes(a) {
  await world(a)
  const { v } = await seed(a)
  const page = a.page
  page.setDefaultTimeout(20000)
  await page.setViewportSize({ width: 1280, height: 800 })
  const at = async (label, run) => { try { return await run() } catch (error) { console.error('canvasTwoPanes did not get past: ' + label); throw error } }
  const clips = (await v('clips_page', { query: {} })).items.slice(0, 3).map(item => item.id)
  const made = await v('canvas_create', { name: 'Shared map', clipIds: clips })
  const first = made.nodes.find(node => node.type === 'clip')
  const place = async () => (await v('canvas_get', { id: made.id })).nodes.find(node => node.id === first.id).x
  const pane = n => page.locator('#work .pane').nth(n)
  const card = n => pane(n).locator(`.cv .cn[data-n="${first.id}"]`)
  const notice = n => pane(n).locator('.banner', { hasText: 'being edited in the other pane' })
  await at('the canvas in two panes', async () => {
    await page.locator('#left').getByText('Shared map', { exact: true }).click()
    await page.locator('.cv .cn').first().waitFor()
    await page.getByRole('button', { name: 'Pane options: split, stack' }).first().click()
    await page.getByRole('menuitem', { name: /Split right/ }).click()
    await card(1).waitFor()
    await notice(1).waitFor()
    assert.equal(await notice(0).count(), 0)
    await both(a, 'polish-canvas-two-panes')
  })
  await at('an edit in the pane that owns it', async () => {
    await card(0).focus()
    await page.keyboard.press('Alt+ArrowRight')
    await until(async () => await place() === first.x + 12, 'the first pane\'s move in the vault', 15000)
    // The other pane follows what was saved and takes no edit.
    await until(async () => await card(1).evaluate(el => parseFloat(el.style.left)) === first.x + 12, 'the second pane following', 15000)
    await card(1).focus()
    await page.keyboard.press('Alt+ArrowRight')
    await page.waitForTimeout(1500)
    assert.equal(await place(), first.x + 12, 'the read-only pane changed nothing')
  })
  await at('an edit in the other pane after taking over', async () => {
    await card(0).focus()
    await page.keyboard.press('Alt+ArrowRight') // not written yet when the other pane takes over
    await notice(1).getByRole('button', { name: 'Edit here' }).click()
    await notice(0).waitFor()
    await until(async () => await place() === first.x + 24, 'the move made just before the take-over', 15000)
    await until(async () => await card(1).evaluate(el => parseFloat(el.style.left)) === first.x + 24, 'the new editor showing it', 15000)
    await card(1).focus()
    await page.keyboard.press('Alt+ArrowRight')
    await until(async () => await place() === first.x + 36, 'the second pane\'s move in the vault', 15000)
  })
}

/**
 * A final write that fails, then Quit: the app stays and says so; "Try again" with a working vault writes
 * and quits, and the change is there after the next start. The write is made to fail through the probe's
 * own door (`probe-fail.txt`), which only a debug build started as a probe has.
 */
export async function quitUnsaved(a) {
  await world(a)
  const { v } = await seed(a)
  let page = a.page
  page.setDefaultTimeout(20000)
  await page.setViewportSize({ width: 1280, height: 800 })
  const at = async (label, run) => { try { return await run() } catch (error) { console.error('quitUnsaved did not get past: ' + label); throw error } }
  const failing = join(a.profile, 'probe-fail.txt')
  const clips = (await v('clips_page', { query: {} })).items.slice(0, 3).map(item => item.id)
  const made = await v('canvas_create', { name: 'Quit held', clipIds: clips })
  const first = made.nodes.find(node => node.type === 'clip')
  const place = async () => (await v('canvas_get', { id: made.id })).nodes.find(node => node.id === first.id).x
  const held = page.getByRole('dialog', { name: 'Changes could not be saved' })
  try { await steps() } finally { rmSync(failing, { force: true }) }
  async function steps() {
  await at('a move that cannot be written', async () => {
    await page.locator('#left').getByText('Quit held', { exact: true }).click()
    await page.locator('.cv .cn').first().waitFor()
    writeFileSync(failing, 'canvas_save\n')
    await page.locator(`.cv .cn[data-n="${first.id}"]`).focus()
    await page.keyboard.press('Alt+ArrowRight')
    await page.locator('#work .tab', { hasText: 'Home' }).first().click()
  })
  await at('Quit is held', async () => {
    await a.call('app_quit')
    await held.waitFor()
    assert.equal(a.child.exitCode, null, 'the app is still running')
    await until(() => page.evaluate(() => document.body.inert === false), 'the window taking input again', 8000)
    await until(() => page.evaluate(() => document.activeElement?.textContent === 'Stay'), 'the focus on Stay', 8000)
    await both(a, 'polish-quit-held')
    // The vault still refuses: Try again brings the same notice.
    await held.getByRole('button', { name: 'Try again' }).click()
    await page.waitForTimeout(2500)
    await held.waitFor()
    assert.equal(a.child.exitCode, null)
    assert.equal(await place(), first.x, 'nothing was written yet')
  })
  await at('Try again with a working vault quits, and the move is there', async () => {
    rmSync(failing)
    await held.getByRole('button', { name: 'Try again' }).click()
    await until(() => a.child.exitCode !== null, 'the app quitting', 30000)
    assert.equal(a.child.exitCode, 0)
    await a.browser?.close().catch(() => {})
    a.child = a.browser = null
    await a.start()
    await arm(a)
    page = a.page
    await unlock(a)
    assert.equal(await place(), first.x + 12, 'the move was written before the app quit')
  })
  }
}

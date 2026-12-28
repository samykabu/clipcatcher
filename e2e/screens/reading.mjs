// Reading scenarios on the real app: first run, the feed reader, article to clip, managing feeds, search.
//   CF_APP_DIR=test_evidence/bin node e2e/screens/try.mjs e2e/screens/reading.mjs <name>
import assert from 'node:assert/strict'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { PASSPHRASE, pick, restart, seed, shot, until, world } from './kit.mjs'

/* ---------- small helpers ---------- */
const T = 20000
function ready(a) { a.page.setDefaultTimeout(T); return a.page }
const btn = (page, name, exact = true) => page.getByRole('button', { name, exact })
const toastOf = (page, text) => page.locator('.toast', { hasText: text })
async function sees(page, locator, what, ms = T) {
  try { await locator.first().waitFor({ state: 'visible', timeout: ms }) } catch { assert.fail('not on screen: ' + what) }
}
async function gone(locator, what, ms = T) {
  try { await locator.first().waitFor({ state: 'hidden', timeout: ms }) } catch { assert.fail('still on screen: ' + what) }
}
async function clearToasts(page) {
  for (let i = 0; i < 6 && await page.locator('.toast').count(); i++) await page.locator('.toast').first().getByRole('button', { name: 'Dismiss' }).click({ timeout: 1500 }).catch(() => {})
}
const menuItem = (page, name) => page.locator('.menu .mi:has(.ml:text-is(' + JSON.stringify(name) + '))').first()
async function choose(page, name) { const item = menuItem(page, name); await item.waitFor({ timeout: T }); await item.click() }
const numberIn = text => Number(String(text).replace(/[^\d]/g, ''))

/** The seeded app. (`a.held`: the same against an app that hold.mjs keeps open, while writing a scenario.) */
async function seeded(a) {
  if (a.held) { ready(a); return { page: a.page, base: a.web.base, ...a.held } }
  const { base } = await world(a), made = await seed(a, { plain: true })
  return { page: ready(a), base, ...made }
}
const ribbon = (page, name) => page.locator('#ribbon').getByRole('button', { name })
const tabs = page => page.locator('.tabs .tab')
const segOf = (page, label) => page.getByRole('group', { name: label })
const pressed = (group, name) => group.getByRole('button', { name, pressed: true })
const rowsOf = page => page.locator('.fd-list [role=option]')
const rowOf = (page, title) => page.locator('.fd-list [role=option]').filter({ hasText: title }).first()
const peek = page => page.locator('aside.peek')
async function viewMenu(page, name) { await page.locator('.feed-h').getByRole('button', { name: 'View' }).click(); await choose(page, name) }
async function layoutIs(a, v, layout) { await until(async () => (await v('views_list', { kind: 'articles' }))[0]?.layout === layout, 'the hub keeping the layout ' + layout, T) }
const unreadIn = async (v, scope = { kind: 'all' }) => (await v('articles_page', { query: { scope, status: 'unread' }, limit: 1 })).counts
const cardOf = async (v, id) => (await v('article_get', { id })).card

/* ---------- 1. first run ---------- */
const WEAK = 'abc'
async function wizardToPassphrase(a, page, folder = a.folder('Personal')) {
  await sees(page, page.getByRole('heading', { name: 'Where should your clips live?' }), 'the first step of first run')
  assert.equal(await page.locator('[aria-current=step]').innerText().then(t => t.includes('Choose your vault')), true)
  assert.match(await page.locator('.pref-step [role=status]').innerText(), /Step 1 of 6/)
  assert.equal(await page.getByLabel('Name of the vault').inputValue(), 'Personal')
  assert.equal(await btn(page, 'Continue').isDisabled(), true, 'Continue waits for a folder')
  pick(a, folder)
  await btn(page, 'Create a new folder').click()
  await sees(page, page.locator('.pref-actions code', { hasText: folder }), 'the chosen folder')
  await sees(page, page.getByText('Everything you clip here is encrypted from the first file.'), 'the note about encryption')
  await btn(page, 'Continue').click()
  await sees(page, page.getByRole('heading', { name: 'Set a passphrase' }), 'the passphrase step')
}
async function wizardPassphrase(a, page) {
  const first = page.getByLabel('Passphrase', { exact: true }), again = page.getByLabel('Type it again', { exact: true })
  const create = btn(page, 'Create encrypted vault'), agree = page.getByRole('checkbox', { name: /I understand/ })
  await expectFocus(page, first, 'the passphrase field')
  // A weak one is refused with the hint.
  await first.fill(WEAK); await again.fill(WEAK); await agree.click()
  const status = page.locator('form.pref-stack [role=status]')
  await until(async () => (await status.innerText()).trim().length > 3, 'the hint for a weak passphrase', T)
  const hint = (await status.innerText()).trim()
  assert.match(hint, /Use at least five different random words and 20 characters\./, 'the hint for a weak passphrase')
  assert.equal(await create.isDisabled(), true, 'a weak passphrase is refused')
  await shot(a, 'reading-firstrun-weak')
  // Strong, but the understand box is required.
  await agree.click()
  await first.fill(PASSPHRASE); await again.fill(PASSPHRASE + 'x')
  await until(async () => /Strong|Good/.test(await status.innerText()), 'the strength of a good passphrase', T)
  assert.equal(await create.isDisabled(), true, 'the understand box is required')
  await agree.click()
  assert.equal(await create.isDisabled(), true)
  await sees(page, page.locator('form [role=alert]'), 'the inline mismatch')
  assert.equal(await again.getAttribute('aria-invalid'), 'true')
  assert.equal((await a.call('vaults_list')).length, 0, 'no vault is made from two different passphrases')
  await clearToasts(page)
  await again.fill(PASSPHRASE)
  await create.click()
  await sees(page, page.getByRole('heading', { name: 'Save the recovery key' }), 'the recovery key step', 90000)
}
async function expectFocus(page, locator, what) {
  await until(() => locator.evaluate(el => el === document.activeElement), 'focus on ' + what, 5000).catch(() => assert.fail('focus is not on ' + what))
}
async function wizardRecovery(a, page) {
  const key = (await page.locator('.pref-key code').innerText()).trim()
  assert.ok(key.length >= 20, 'the recovery key is shown')
  await sees(page, page.getByText('This key is shown once.'), 'the "shown once" line')
  const confirm = btn(page, 'Confirm recovery key'), typed = page.getByLabel('Type the recovery key back')
  assert.equal(await confirm.isDisabled(), true, 'confirming needs the "I saved the key" box')
  await typed.fill(key)
  assert.equal(await confirm.isDisabled(), true, 'the typed key alone is not enough')
  await page.getByRole('checkbox', { name: 'I saved the key somewhere else' }).click()
  // A wrong key is refused.
  await typed.fill(key.slice(0, -4) + (key.endsWith('AAAA') ? 'BBBB' : 'AAAA'))
  await confirm.click()
  await sees(page, page.locator('.toast.bad'), 'the refusal of a wrong recovery key')
  const refusal = (await page.locator('.toast.bad .msg').first().innerText()).trim()
  await sees(page, page.getByRole('heading', { name: 'Save the recovery key' }), 'still the recovery key step after a wrong key')
  assert.equal((await page.locator('.pref-key code').innerText()).trim(), key, 'the key is still shown after a wrong try')
  await clearToasts(page)
  await typed.fill(key)
  await confirm.click()
  await sees(page, page.getByRole('heading', { name: 'Put the clip button in your browser' }), 'the browser step', 90000)
  assert.equal(await page.locator('.pref-key').count(), 0, 'the recovery key is gone from the screen')
  return { key, refusal }
}
async function frame(page) { await page.waitForSelector('#app .tab', { timeout: 30000 }) }
const switcher = page => page.locator('.vaultsw')

export async function firstRun(a) {
  const { base } = await world(a), page = ready(a)
  assert.equal((await a.call('vaults_list')).length, 0)
  await wizardToPassphrase(a, page)
  await wizardPassphrase(a, page)
  await shot(a, 'reading-firstrun-recovery')
  const { refusal } = await wizardRecovery(a, page)
  a.notes = { refusal }
  // The browser step: a separate test profile cannot register a browser.
  assert.match(await page.locator('.pref-step [role=status]').first().innerText(), /Step 4 of 6/)
  await sees(page, page.locator('.pref-step').getByText('Separate profiles cannot manage browser registration.'), 'the line that browser registration is unavailable in a test profile')
  await shot(a, 'reading-firstrun-browser')
  await btn(page, 'Skip').click()
  // Follow a site.
  await sees(page, page.getByRole('heading', { name: 'Follow a site' }), 'the follow step')
  await page.getByLabel('Feed address').fill(base + '/feeds/eng.xml')
  await shot(a, 'reading-firstrun-follow')
  await btn(page, 'Follow').click()
  await sees(page, page.getByRole('heading', { name: 'Make your first clip' }), 'the clip step', 90000)
  assert.equal(await page.getByLabel('Page address').inputValue(), '', 'the address field starts empty on the clip step')
  await page.getByLabel('Page address').fill(base + '/a/3')
  await shot(a, 'reading-firstrun-clip')
  await btn(page, 'Clip it and open ClipCatcher').click()
  await frame(page)
  assert.equal(await page.locator('.pref-wizard').count(), 0, 'the wizard is gone')
  // The frame with Home; the vault is encrypted and unlocked.
  await sees(page, page.getByRole('heading', { name: 'Your clips', level: 1 }), 'Home')
  await sees(page, switcher(page).getByText('Encrypted, open now'), 'the vault switcher saying "Encrypted, open now"')
  assert.match(await switcher(page).innerText(), /Personal/)
  const recent = page.getByRole('region', { name: 'Recent clips' })
  await sees(page, recent.getByText('Clocks that agree a little'), 'the first clip on Home')
  const feeds = page.getByRole('region', { name: 'From your feeds' })
  await sees(page, feeds.getByText('12 unread'), 'the 12 unread articles on Home', 90000)
  await sees(page, feeds.getByText('Field Notes').first(), 'the name of the feed on Home')
  assert.equal(await feeds.getByText(/127\.0\.0\.1/).count(), 0, 'the feed is shown by name, not by address')
  await sees(page, page.locator('#left').getByText('Field Notes'), 'the feed by its own name in the sidebar')
  await shot(a, 'reading-firstrun-home')
  // What the hub stored.
  const listed = await a.call('vaults_list')
  assert.equal(listed.length, 1)
  assert.equal(listed[0].encryption, 'full'); assert.equal(listed[0].locked, false); assert.equal(listed[0].name, 'Personal')
  const vaultId = listed[0].id, session = await a.call('session_get')
  assert.equal(session.state, 'open'); assert.equal(session.vault.id, vaultId)
  assert.equal((await a.call('app_info')).setupDone, true)
  const followed = await a.call('feeds_list', { vaultId })
  assert.deepEqual(followed.map(f => f.title), ['Field Notes'])
  const clips = await a.call('clips_page', { vaultId, query: {} })
  assert.equal(clips.total, 1)
  const doc = await a.call('clip_get', { vaultId, id: clips.items[0].id })
  assert.equal(doc.encrypted, true); assert.equal(doc.properties.title, 'Clocks that agree a little')
  assert.equal((await a.call('feeds_counts', { vaultId })).unread, 12)
}

export async function firstRunSkips(a) {
  await world(a); const page = ready(a)
  await wizardToPassphrase(a, page)
  await wizardPassphrase(a, page)
  await wizardRecovery(a, page)
  await btn(page, 'Skip').click()
  await sees(page, page.getByRole('heading', { name: 'Follow a site' }), 'the follow step')
  // Follow with nothing typed stays here (the field is required).
  await btn(page, 'Follow').click()
  await sees(page, page.getByRole('heading', { name: 'Follow a site' }), 'still the follow step with an empty address')
  await btn(page, 'Skip').click()
  await sees(page, page.getByRole('heading', { name: 'Make your first clip' }), 'the clip step')
  // Back and forward again.
  await btn(page, 'Back').click()
  await sees(page, page.getByRole('heading', { name: 'Follow a site' }), 'the follow step after Back')
  await btn(page, 'Skip').click()
  await btn(page, 'Finish without clipping').click()
  await frame(page)
  await sees(page, page.getByRole('heading', { name: 'Your clips', level: 1 }), 'Home')
  await sees(page, page.getByText('Your vault is ready for its first clip'), 'the empty Home')
  await sees(page, switcher(page).getByText('Encrypted, open now'), 'the vault switcher saying "Encrypted, open now"')
  await sees(page, page.getByText('Nothing unread. New articles from the feeds you follow show up here.'), 'the empty feeds part of Home')
  await shot(a, 'reading-firstrun-skips')
  const [vault] = await a.call('vaults_list')
  assert.equal(vault.encryption, 'full')
  assert.equal((await a.call('feeds_list', { vaultId: vault.id })).length, 0)
  assert.equal((await a.call('clips_page', { vaultId: vault.id, query: {} })).total, 0)
  assert.equal((await a.call('app_info')).setupDone, true)
}

export async function firstRunExisting(a) {
  await world(a); const page = ready(a)
  const folder = a.folder('Notes I have')
  writeFileSync(join(folder, 'Shopping.md'), '# Shopping\n\nMilk, bread and a lemon.\n')
  writeFileSync(join(folder, 'Ideas.md'), '# Ideas for spring\n\nPlant the tomatoes early.\n')
  await sees(page, page.getByRole('heading', { name: 'Where should your clips live?' }), 'the first step of first run')
  pick(a, folder)
  await btn(page, 'Choose a folder I have').click()
  await sees(page, page.getByText(/Found 2 Markdown files\./), 'the count of Markdown files found')
  await sees(page, page.getByText(/stay plain until you encrypt it separately in Settings/), 'the note that the folder stays plain')
  await shot(a, 'reading-firstrun-existing')
  await btn(page, 'Continue').click()
  // No passphrase steps.
  await sees(page, page.getByRole('heading', { name: 'Put the clip button in your browser' }), 'the browser step right after the folder')
  assert.equal(await page.getByRole('heading', { name: 'Set a passphrase' }).count(), 0)
  assert.equal(await page.locator('.pref-secret').count(), 0, 'no passphrase field for an existing plain folder')
  await btn(page, 'Skip').click()
  await sees(page, page.getByRole('heading', { name: 'Follow a site' }), 'the follow step')
  await btn(page, 'Skip').click()
  await btn(page, 'Finish without clipping').click()
  await frame(page)
  await sees(page, switcher(page).getByText('Not encrypted'), 'the vault switcher saying "Not encrypted"')
  const other = page.locator('#left').getByRole('treeitem', { name: /Other notes/ })
  await sees(page, other, '"Other notes" in the sidebar')
  assert.match(await other.innerText(), /2/, 'Other notes counts the two files')
  await other.click()
  const list = page.getByRole('list', { name: 'Other notes' })
  await sees(page, list.getByText('Shopping', { exact: true }), 'Shopping under Other notes')
  await sees(page, list.getByText('Ideas', { exact: true }), 'Ideas under Other notes')
  assert.equal(await list.getByRole('listitem').count(), 2)
  await list.getByText('Shopping', { exact: true }).click()
  await sees(page, page.locator('.peek').getByText('Milk, bread and a lemon.'), 'the text of a plain note in the side page')
  await shot(a, 'reading-firstrun-existing-notes')
  const [vault] = await a.call('vaults_list')
  assert.equal(vault.encryption, 'none'); assert.equal(vault.locked, false)
  assert.equal(readFileSync(join(folder, 'Shopping.md'), 'utf8'), '# Shopping\n\nMilk, bread and a lemon.\n', 'the file is not changed')
}

export async function firstRunRestart(a) {
  await world(a); let page = ready(a)
  const folder = a.folder('Personal')
  await wizardToPassphrase(a, page, folder)
  await page.getByLabel('Passphrase', { exact: true }).fill(PASSPHRASE)
  await restart(a); page = ready(a)
  await sees(page, page.getByRole('heading', { name: 'Where should your clips live?' }), 'the first step again after a restart', 90000)
  await sees(page, page.getByText('No folder chosen yet'), 'no folder chosen after a restart')
  assert.equal(await page.getByLabel('Name of the vault').inputValue(), 'Personal')
  assert.equal(await page.locator('.pref-secret').count(), 0)
  assert.deepEqual(await a.call('vaults_list'), [], 'no half-made vault is listed')
  assert.equal((await a.call('session_get')).state, 'none')
  assert.equal((await a.call('app_info')).setupDone, false)
  assert.equal(existsSync(join(folder, '.clipperfeed')), false, 'nothing was written to the folder')
  await shot(a, 'reading-firstrun-restart')
  // And the wizard still works from here.
  pick(a, folder)
  await btn(page, 'Create a new folder').click()
  await btn(page, 'Continue').click()
  await sees(page, page.getByRole('heading', { name: 'Set a passphrase' }), 'the passphrase step after the restart')
}

/* ---------- 2. the feed reader ---------- */
const LAYOUT_MARK = { List: '.fd-list .rows .rw', Expanded: '.fd-list .exp .ex', Column: '.fd-list .crows .crow', Card: '.fd-list .cards .card', Magazine: '.fd-list .mag .mg' }
const LAYOUT_ID = { List: 'list', Expanded: 'expanded', Column: 'column', Card: 'card', Magazine: 'magazine' }

export async function feeds(a) {
  const { page, v } = await seeded(a)
  const show = segOf(page, 'Show'), left = page.locator('#left')
  const shelf = name => left.getByRole('tree', { name: 'Shelves' }).getByRole('treeitem', { name })
  const count = async name => numberIn(await show.getByRole('button', { name: new RegExp('^' + name + ' ') }).innerText())
  async function countsMatch(what) {
    const hub = await v('feeds_counts'), here = await unreadIn(v)
    await until(async () => await count('Unread') === here.unread && await count('Read') === here.read && await count('All') === here.all, 'Unread/Read/All on screen matching the hub ' + what + ' ' + JSON.stringify(here), T)
    assert.equal(hub.unread, here.unread)
    await until(async () => numberIn(await shelf(/^All articles/).innerText()) === hub.unread, 'the sidebar count of All articles ' + what, T)
    const badge = await ribbon(page, /^Feeds/).getAttribute('aria-label')
    assert.equal(numberIn(badge), hub.unread, 'the ribbon badge ' + what)
    return here
  }

  // From the ribbon.
  await ribbon(page, /^Feeds/).click()
  await sees(page, page.locator('.feed-h h1', { hasText: 'All articles' }), 'the Feeds page')
  await sees(page, pressed(show, /^Unread/), 'the Unread filter on')
  await sees(page, rowsOf(page), 'articles in the list')
  const start = await countsMatch('at the start')
  assert.deepEqual(start, { all: 17, read: 0, unread: 17 })
  assert.equal(await rowsOf(page).count(), 17)
  assert.match(await page.locator('#status').innerText(), /17 articles/)

  // Column opens the first article beside the list, so exercise it last.
  for (const [key, name] of [['2', 'Expanded'], ['4', 'Card'], ['5', 'Magazine'], ['1', 'List']]) {
    await page.keyboard.press(key)
    await sees(page, page.locator(LAYOUT_MARK[name]), 'the ' + name + ' layout after the key ' + key)
    assert.equal(await page.locator(LAYOUT_MARK[name]).count(), 17, name + ' shows all 17')
    await layoutIs(a, v, LAYOUT_ID[name])
    if (name === 'Card' || name === 'Magazine') {
      await until(() => page.locator(LAYOUT_MARK[name] + ' .pic img').first().evaluate(img => img.complete && img.naturalWidth > 0).catch(() => false), 'a picture in the ' + name + ' layout', T)
      await shot(a, 'reading-feeds-' + LAYOUT_ID[name])
    }
    if (name === 'Expanded') await shot(a, 'reading-feeds-expanded')
  }
  // And by the View menu.
  for (const name of ['Magazine', 'Card', 'Expanded', 'List']) {
    await viewMenu(page, name)
    await sees(page, page.locator(LAYOUT_MARK[name]), 'the ' + name + ' layout from the View menu')
    await layoutIs(a, v, LAYOUT_ID[name])
  }
  await page.locator('.feed-h').getByRole('button', { name: 'View' }).click()
  await sees(page, page.locator('.menu [role=menuitemradio][aria-checked=true]:has(.ml:text-is("List"))'), 'List checked in the View menu')
  await page.keyboard.press('Escape')
  await shot(a, 'reading-feeds-list')

  // J, K and Enter.
  const titles = await rowsOf(page).evaluateAll(rows => rows.map(row => row.querySelector('b').textContent))
  const focusedIdx = () => page.evaluate(() => document.activeElement?.getAttribute('data-idx'))
  await page.keyboard.press('j'); await until(async () => await focusedIdx() === '0', 'J on the first article', T)
  await page.keyboard.press('j'); await until(async () => await focusedIdx() === '1', 'J on the second article', T)
  await page.keyboard.press('k'); await until(async () => await focusedIdx() === '0', 'K back on the first article', T)
  assert.equal(await peek(page).count(), 0, 'J and K alone open nothing')
  await page.keyboard.press('Enter')
  await sees(page, peek(page).locator('h1.title', { hasText: titles[0] }), 'the first article in the side page')
  const first = rowsOf(page).nth(0), firstId = await first.getAttribute('data-id')
  await until(async () => /\bread\b/.test(await first.getAttribute('class')), 'the opened article shown as read', T)
  assert.match(await first.getAttribute('aria-label'), /, read$/)
  assert.equal((await cardOf(v, firstId)).read, true, 'the hub marked it read')
  assert.equal((await countsMatch('after opening one')).unread, 16)
  assert.equal(await rowsOf(page).count(), 17, 'the opened article stays in the Unread list')
  assert.equal(await first.getAttribute('aria-selected'), 'true')
  await shot(a, 'reading-feeds-peek')
  // With the side page open J goes to the next article.
  await page.keyboard.press('j')
  await sees(page, peek(page).locator('h1.title', { hasText: titles[1] }), 'the second article in the side page after J')
  assert.equal((await countsMatch('after J in the side page')).unread, 15)
  assert.match(await page.locator('.peek-h').innerText(), /2 of 17|2\s*\/\s*17/, 'the place in the list above the side page')
  // The filter lets go of them.
  await show.getByRole('button', { name: /^All/ }).click()
  await sees(page, pressed(show, /^All/), 'the All filter on')
  await show.getByRole('button', { name: /^Read/ }).click()
  await until(async () => await rowsOf(page).count() === 2, 'two articles under Read', T)
  await show.getByRole('button', { name: /^Unread/ }).click()
  await until(async () => await rowsOf(page).count() === 15, 'fifteen articles under Unread after the filter changed', T)
  assert.equal(await rowOf(page, titles[0]).count(), 0, 'a read article is gone from Unread once the filter changed')
  await page.keyboard.press('Escape')
  await gone(peek(page), 'the side page after Escape')

  // M toggles read; S stars; L keeps for later.
  await show.getByRole('button', { name: /^All/ }).click()
  await until(async () => await rowsOf(page).count() === 17, 'all 17 under All', T)
  await rowsOf(page).nth(0).focus()
  await page.keyboard.press('m')
  await until(async () => (await cardOf(v, firstId)).read === false, 'M making the article unread in the hub', T)
  await until(async () => !/\bread\b/.test(await rowsOf(page).nth(0).getAttribute('class')), 'unread row', T)
  assert.equal((await countsMatch('after M')).unread, 16)
  await page.keyboard.press('m')
  await until(async () => (await cardOf(v, firstId)).read === true, 'M making it read again', T)
  assert.equal((await countsMatch('after M twice')).unread, 15)
  await page.keyboard.press('s')
  await sees(page, rowsOf(page).nth(0).getByRole('img', { name: 'Starred' }), 'the star on the row')
  await until(async () => numberIn(await shelf(/^Starred/).innerText()) === 1, 'the sidebar count of Starred', T)
  await rowsOf(page).nth(2).focus()
  const laterId = await rowsOf(page).nth(2).getAttribute('data-id')
  await page.keyboard.press('l')
  await sees(page, toastOf(page, 'Kept for later.'), 'the toast "Kept for later."')
  await sees(page, toastOf(page, 'Kept for later.').getByRole('button', { name: 'Undo' }), 'Undo in the toast')
  await sees(page, rowsOf(page).nth(2).getByRole('img', { name: 'Read later' }), 'the clock on the row')
  await until(async () => numberIn(await shelf(/^Read later/).innerText()) === 1, 'the sidebar count of Read later', T)
  const flags = await v('feeds_counts')
  assert.equal(flags.later, 1); assert.equal(flags.starred, 1)
  assert.equal((await cardOf(v, laterId)).later, true); assert.equal((await cardOf(v, firstId)).starred, true)
  // The left panel "Read later and starred".
  await left.getByRole('button', { name: 'Read later and starred' }).click()
  await sees(page, left.getByRole('tree', { name: 'Read later' }).getByRole('treeitem', { name: titles[2] }), 'the article kept for later in the left panel')
  await sees(page, left.getByRole('tree', { name: 'Starred' }).getByRole('treeitem', { name: titles[0] }), 'the starred article in the left panel')
  assert.equal(await left.getByRole('tree', { name: 'Read later' }).getByRole('treeitem').count(), 1)
  assert.equal(await left.getByRole('tree', { name: 'Starred' }).getByRole('treeitem').count(), 1)
  await shot(a, 'reading-feeds-marks')
  await left.getByRole('button', { name: 'Library' }).click()
  // The shelf "Read later" opens its list.
  await shelf(/^Read later/).click()
  await sees(page, page.locator('.feed-h h1', { hasText: 'Read later' }), 'the Read later list')
  await until(async () => await rowsOf(page).count() === 1, 'one article under Read later', T)
  await shelf(/^All articles/).click()
  await sees(page, page.locator('.feed-h h1', { hasText: 'All articles' }), 'All articles again')
  await clearToasts(page)

  // Mark all read, and Undo.
  await sees(page, pressed(show, /^Unread/), 'the Unread filter on')
  await page.locator('.feed-h').getByRole('button', { name: 'Mark all read' }).click()
  await sees(page, toastOf(page, 'Marked 15 articles as read.'), 'the toast of Mark all read')
  await sees(page, page.getByText('You are all caught up'), '"You are all caught up"')
  assert.deepEqual(await countsMatch('after Mark all read'), { all: 17, read: 17, unread: 0 })
  assert.equal(await page.locator('.feed-h').getByRole('button', { name: 'Mark all read' }).isDisabled(), true)
  await shot(a, 'reading-feeds-allread')
  await toastOf(page, 'Marked 15 articles as read.').getByRole('button', { name: 'Undo' }).click()
  await until(async () => (await unreadIn(v)).unread === 15, 'Undo making them unread again in the hub', T)
  await until(async () => await rowsOf(page).count() === 15, 'the fifteen unread back in the list', T)
  assert.equal((await countsMatch('after Undo')).unread, 15)

  // Group by feed and by date; oldest first.
  await show.getByRole('button', { name: /^All/ }).click()
  await viewMenu(page, 'By feed')
  const heads = page.locator('.fd-list h2.gh')
  await until(async () => await heads.count() === 2, 'two groups by feed', T)
  const byFeed = Object.fromEntries(await heads.evaluateAll(all => all.map(h => [h.querySelector('span[dir]').textContent, Number(h.querySelector('small').textContent)])))
  assert.deepEqual(byFeed, { 'Field Notes': 12, 'مدوّنة المدار': 5 })
  assert.equal(await rowsOf(page).count(), 17)
  await shot(a, 'reading-feeds-byfeed')
  await viewMenu(page, 'By date')
  await sees(page, heads.filter({ hasText: 'Today' }), 'the group Today')
  const byDate = await heads.evaluateAll(all => all.map(h => [h.querySelector('span[dir]').textContent, Number(h.querySelector('small').textContent)]))
  assert.equal(byDate.reduce((sum, [, n]) => sum + n, 0), 17, 'the groups by date hold all 17: ' + JSON.stringify(byDate))
  for (const [name] of byDate) assert.match(name, /^(Today|Yesterday|Earlier this week|Last week|Earlier)$/)
  await viewMenu(page, 'None')
  await until(async () => await heads.count() === 0, 'no groups', T)
  await viewMenu(page, 'Oldest first')
  await until(async () => (await rowsOf(page).nth(0).locator('b').innerText()) === 'Latency budgets for one person', 'the oldest article first', T)
  assert.equal((await v('views_list', { kind: 'articles' }))[0].sort, 'old')
  await viewMenu(page, 'Newest first')
  await until(async () => (await rowsOf(page).nth(0).locator('b').innerText()) === titles[0], 'the newest article first again', T)

  // Search inside the list.
  const find = page.getByLabel('Search in these articles')
  await page.keyboard.press('/')
  await expectFocus(page, find, 'the search field after "/"')
  await find.fill('merges')
  await until(async () => await rowsOf(page).count() === 1, 'one article matching "merges"', T)
  assert.equal(await rowsOf(page).nth(0).locator('b').innerText(), 'Why merges need a memory')
  assert.match(await page.locator('.fd-list').getAttribute('aria-label'), /1 article/)
  await find.fill('zebra crossing')
  await sees(page, page.getByText('No article here matches "zebra crossing"'), 'the empty state of the search')
  await btn(page, 'Clear the search').click()
  await until(async () => await rowsOf(page).count() === 17, 'all 17 after clearing the search', T)
  await find.fill('الخصوصية')
  await until(async () => await rowsOf(page).count() === 1, 'one article matching the Arabic word', T)

  // An Arabic article reads right to left, with its picture.
  await rowsOf(page).nth(0).click()
  const reader = peek(page).locator('article.reader')
  await sees(page, reader.locator('h1.title', { hasText: 'الخصوصية تبدأ من القرص' }), 'the Arabic article in the side page')
  assert.equal(await reader.getAttribute('dir'), 'rtl'); assert.equal(await reader.getAttribute('lang'), 'ar')
  assert.equal(await reader.locator('h1.title').evaluate(el => getComputedStyle(el).direction), 'rtl')
  assert.equal(await reader.locator('.prose p').nth(1).evaluate(el => getComputedStyle(el).textAlign).then(t => t === 'right' || t === 'start'), true)
  const img = reader.locator('.prose img').first()
  await until(() => img.evaluate(el => el.complete && el.naturalWidth > 0), 'the picture of the Arabic article', T)
  assert.match(await img.getAttribute('src'), /^http:\/\/picture\.localhost\//)
  await sees(page, reader.locator('.prose pre code', { hasText: 'fn keep' }), 'the code block')
  assert.equal(await reader.locator('.prose pre').evaluate(el => getComputedStyle(el).direction), 'ltr', 'code stays left to right in an Arabic article')
  await shot(a, 'reading-feeds-arabic')
  await find.fill('')
  await until(async () => await rowsOf(page).count() === 17, 'all 17 again', T)

  // The article page: properties, the next article, a full tab, keep unread.
  await rowOf(page, 'Sync is a feature, not a place').click()
  await sees(page, reader.locator('h1.title', { hasText: 'Sync is a feature, not a place' }), 'an English article in the side page')
  assert.equal(await reader.getAttribute('dir'), null)
  assert.match(await reader.locator('.kicker').innerText(), /Field Notes[\s\S]*Mara Lindqvist[\s\S]*min read/)
  const props = reader.getByRole('region', { name: 'Properties' }), toggle = props.getByRole('button', { name: /^Properties/ })
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click()
  await sees(page, props.locator('.prop', { hasText: 'Feed' }).getByRole('button', { name: 'Field Notes' }), 'the Feed property')
  assert.match(await props.locator('.prop', { hasText: 'State' }).innerText(), /Read/)
  assert.match(await props.locator('.prop', { hasText: 'Address' }).innerText(), /127\.0\.0\.1:\d+\/a\/4/)
  assert.match(await props.locator('.prop', { hasText: 'Reading' }).innerText(), /\d+ min/)
  await sees(page, props.locator('.prop', { hasText: 'Clipped' }).getByRole('button', { name: 'Open the clip' }), 'the clip of an article that was clipped before')
  await shot(a, 'reading-feeds-article')
  await toggle.click()
  assert.equal(await toggle.getAttribute('aria-expanded'), 'false')
  assert.equal(await props.locator('.prop').count(), 0)
  // Next article.
  const next = reader.locator('.endbar .nx')
  const nextTitle = (await next.locator('b').innerText()).trim()
  const after = await rowsOf(page).evaluateAll((rows, t) => { const i = rows.findIndex(row => row.querySelector('b').textContent === t); return rows[i + 1]?.querySelector('b').textContent }, 'Sync is a feature, not a place')
  assert.equal(nextTitle, after, 'the next article is the one under it in the list')
  await next.click()
  await sees(page, reader.locator('h1.title', { hasText: nextTitle }), 'the next article')
  // As a full tab.
  const before = await tabs(page).count()
  await peek(page).getByRole('button', { name: 'Open as a full tab' }).click()
  await until(async () => await tabs(page).count() === before + 1, 'a new tab for the article', T)
  await gone(peek(page), 'the side page after it became a tab')
  const doc = page.locator('.pane-body .fd-doc')
  await sees(page, doc.locator('h1.title', { hasText: nextTitle }), 'the article in its own tab')
  assert.match(await page.locator('.tabs .tab.active').innerText(), new RegExp(nextTitle.slice(0, 6)))
  const crumb = page.locator('.vh .crumb').first()
  await crumb.getByRole('button', { name: 'Articles', exact: true }).waitFor()
  assert((await crumb.innerText()).includes(await doc.locator('.kicker span[dir=auto]').first().innerText()))
  // Keep unread.
  const id = (await v('articles_page', { query: { scope: { kind: 'all' }, search: nextTitle } })).items.find(item => item.title === nextTitle).id
  await until(async () => (await cardOf(v, id)).read === true, 'the article read once shown', T)
  await doc.locator('.endbar').getByRole('button', { name: 'Keep unread' }).click()
  await sees(page, doc.locator('.endbar').getByRole('button', { name: 'Mark as read' }), 'the button turned into "Mark as read"')
  await until(async () => (await cardOf(v, id)).read === false, 'the hub keeping it unread', T)
  await shot(a, 'reading-feeds-tab')
  // Back in the list it is unread.
  await tabs(page).filter({ hasText: 'All art' }).click()
  await until(async () => !/\bread\b/.test(await rowOf(page, nextTitle).getAttribute('class')), 'the kept article shown unread in the list', T)
  await countsMatch('at the end')
  await viewMenu(page, 'Column')
  await page.locator(LAYOUT_MARK.Column).first().waitFor()
  await layoutIs(a, v, 'column')
  await shot(a, 'reading-feeds-column')
}

export async function manage(a) {
  const { page, base } = await world(a)
  const { v } = await seed(a, { clips: false, plain: true })
  await ribbon(page, /^Feeds/).click()
  await btn(page, 'Follow a feed').first().click()
  const follow = page.getByRole('dialog', { name: 'Follow a feed' })
  await follow.getByLabel('Site or feed address').fill(base + '/a/1')
  await page.keyboard.press('Enter')
  await follow.getByRole('radio').first().waitFor()
  await follow.locator('#af-every').selectOption({ label: '1 hour' })
  await shot(a, 'reading-find')
  await btn(follow, 'Follow').click()
  await rowsOf(page).first().waitFor()
  assert.equal((await v('feeds_list'))[0].everyMinutes, 60)
  await rowsOf(page).first().click()
  await peek(page).locator('h1.title').waitFor()
  await page.locator('.peek-h .split .btn').first().click()
  await btn(page.locator('.toast'), 'Open clip').click()
  const title = await page.locator('.lib .reader h1').innerText()
  const clips = await v('clips_page', { query: {} })
  assert.equal(clips.total, 1)
  const saved = await v('clip_get', { id: clips.items[0].id })
  assert.equal(title, saved.properties.title)
  assert(saved.markdown.length > 100)
  assert(saved.properties.source.startsWith(base + '/a/'))
  await shot(a, 'reading-clipped')
  await ribbon(page, /^Feeds/).click()
  await btn(page, 'Manage feeds').first().click()
  await page.locator('.fd-manage').waitFor()
  await shot(a, 'reading-management')
  await page.getByRole('tab', { name: 'Categories' }).click()
  await page.getByLabel('New category name').fill('Weekend')
  await page.keyboard.press('Enter')
  await page.getByLabel('Name of the category Weekend').waitFor()
  await shot(a, 'reading-categories')
  await page.getByRole('tab', { name: 'Import and export' }).click()
  const input = join(a.root, 'import.opml'), output = join(a.root, 'export.opml')
  writeFileSync(input, '<?xml version="1.0"?><opml version="2.0"><body><outline text="Arabic" type="rss" xmlUrl="' + base + '/feeds/ar.xml"/></body></opml>')
  pick(a, input, output)
  await btn(page, 'Choose a file').click()
  const confirm = page.getByRole('button', { name: /Follow the 1 new feed/ })
  await confirm.waitFor()
  assert.equal((await v('feeds_list')).length, 1)
  await shot(a, 'reading-opml')
  await confirm.click()
  await until(async () => (await v('feeds_list')).length === 2, 'second subscription')
  await btn(page, 'Export OPML').click()
  await until(() => existsSync(output), 'OPML export')
  const xml = readFileSync(output, 'utf8')
  for (const name of ['eng', 'ar']) assert(xml.includes(base + '/feeds/' + name + '.xml'))
  await shot(a, 'reading-exported')
}

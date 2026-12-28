// Vaults, locking, encryption and add-ons on the real app, through its window.
//   CF_APP_DIR=test_evidence/bin node e2e/screens/try.mjs e2e/screens/vaults.mjs <name>
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { once } from 'node:events'
import { randomUUID } from 'node:crypto'
import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, utimesSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { chromium } from 'playwright-core'
import { port } from '../probe/driver.mjs'
import { arm, bridge, declineHello, PASSPHRASE, pick, restart, seed, shot, unlock, until, world } from './kit.mjs'

const NEXT = 'cactus grass autumn river orchard'
const SLOW = { timeout: 90000 } // one passphrase check takes about 11 s in the debug hub
const tabs = page => page.locator('#app .tab').allInnerTexts()
const lockScreen = page => page.getByRole('heading', { name: /is locked$/ })
const dialog = (page, name) => page.getByRole('dialog', { name, exact: true })
const toast = (page, text) => page.locator('.toast', { hasText: text }).first().waitFor(SLOW)
async function menuItem(page, item) {
  await page.locator('button.vaultsw').click()
  await page.getByRole('menu', { name: 'Vaults' }).locator('button', { hasText: item }).first().click()
}
async function settings(page, section) {
  const window = dialog(page, 'Settings')
  if (!await window.isVisible()) await menuItem(page, 'Vault settings')
  await window.getByRole('navigation').getByRole('button', { name: section, exact: true }).click()
  await window.getByRole('heading', { name: section, exact: true }).waitFor()
  return window
}
const closeSettings = page => page.getByRole('button', { name: 'Close settings' }).click()
async function unlockWithKey(page, key) {
  await page.getByRole('button', { name: 'Use the recovery key instead' }).click()
  await page.getByRole('textbox', { name: 'Recovery key' }).fill(key)
  await page.getByRole('button', { name: 'Unlock with the recovery key' }).click()
}
/** A wrong secret: the lock screen stays, and says so in plain words. */
async function refused(page, a) {
  const error = page.locator('.pref-lock form [role=alert]')
  await error.waitFor(SLOW)
  assert.match(await error.innerText(), /Could not unlock this vault/)
  assert(await lockScreen(page).isVisible())
  if (a) await shot(a, 'vaults-lock-2-refused')
}
/** Which of the vault's words are still in the page: on screen, anywhere in the DOM, in the window title, in the page's storage. */
function leftovers(page, words) {
  return page.evaluate(words => {
    const hit = text => words.filter(word => text.includes(word))
    return { text: hit(document.body.innerText), html: hit(document.documentElement.outerHTML), title: hit(document.title),
      store: hit(JSON.stringify([Object.entries(localStorage), Object.entries(sessionStorage)])) }
  }, words)
}
/** Clip titles, feed names, article titles and folder names of the open vault, as the hub tells them. */
async function vaultWords(v) {
  const clips = (await v('clips_page', { query: {} })).items.map(c => c.title)
  const feeds = (await v('feeds_list')).map(f => f.title)
  const articles = (await v('articles_page', { query: { scope: { kind: 'all' } } })).items.map(x => x.title)
  const folders = (await v('folders_tree')).folders.flatMap(f => f.path.split('/'))
  return { clips, feeds, articles, folders, all: [...new Set([...clips, ...feeds, ...articles, ...folders])].filter(Boolean) }
}

/** 1a. Lock from the vault menu and from Settings, what the locked window still holds, wrong passphrase, recovery key, the lock timer. */
export async function lockUnlock(a) {
  const { page } = await world(a)
  const { vaultId, recoveryKey, v } = await seed(a)
  const words = await vaultWords(v)
  assert(words.clips.length === 10 && words.feeds.length === 2 && words.folders.includes('Engineering'))
  // Two more tabs: a clip and a feed, so that "the same tabs come back" means something.
  await page.getByText('Through the browser bridge').first().click()
  await page.locator('#app .tab', { hasText: 'Through the browser bridge' }).waitFor()
  await page.locator('#left').getByText('Field Notes', { exact: true }).click({ modifiers: ['Control'] })
  await until(async () => (await tabs(page)).length >= 3, 'three tabs', 8000)
  const tabIds = () => page.locator("#app .tab").evaluateAll(els => els.map(el => el.dataset.id))
  const ids = await tabIds()
  const before = await tabs(page)
  assert(before.includes('Through the browser bridge'), 'tabs: ' + before)
  await page.locator('.fd-list [role=option]').first().waitFor()
  await shot(a, 'vaults-lock-0-open')

  await menuItem(page, 'Lock now')
  await lockScreen(page).waitFor()
  assert.equal((await a.call('session_get')).state, 'locked')
  await shot(a, 'vaults-lock-1-locked')
  const text = await page.evaluate(() => document.body.innerText)
  assert.match(text, /Personal is locked/)
  assert.equal((await a.call('session_get')).vault.waiting, 0)
  const left = await leftovers(page, words.all)
  assert.deepEqual([left.text, left.html, left.title], [[], [], []], 'the locked window still shows vault words')
  assert.deepEqual(left.store, [], 'no tab captions in browser storage')
  await assert.rejects(v('clips_page', { query: {} }), { code: 'vault_locked' })

  // Wrong passphrase, twice: refused in plain words, nothing counts against the person.
  for (const wrong of ['not the passphrase', 'still not the passphrase']) {
    await page.getByRole('textbox', { name: 'Passphrase' }).fill(wrong)
    await page.getByRole('button', { name: 'Unlock', exact: true }).click()
    await refused(page, a)
    assert.equal(await page.getByRole('textbox', { name: 'Passphrase' }).inputValue(), '', 'the wrong passphrase is cleared')
  }
  await unlock(a)
  assert.deepEqual(await tabIds(), ids, 'the same tabs come back')
  assert.equal((await a.call('session_get')).state, 'open')

  // The lock timer is kept (not waited for).
  let window = await settings(page, 'Encryption and lock')
  const timer = window.getByRole('radiogroup', { name: 'Lock after' })
  // A vault without a saved choice asks for unlocking only when the app starts: no idle lock.
  assert.equal((await v('lock_settings_get')).lockAfterMinutes, null)
  assert.equal((await v('lock_settings_get')).lockWithWindows, false)
  assert.equal(await timer.getByRole('radio', { name: 'Never' }).getAttribute('aria-checked'), 'true')
  for (const [label, minutes] of [['15 minutes', 15], ['5 minutes', 5], ['1 hour', 60], ['Never', null]]) {
    await timer.getByRole('radio', { name: label, exact: true }).click()
    // The radio reflects the completed write. Reading during it can return vault_busy.
    await until(async () => await timer.getByRole('radio', { name: label, exact: true }).getAttribute('aria-checked') === 'true' &&
      (await v('lock_settings_get')).lockAfterMinutes === minutes, 'lock after ' + label, 8000)
    assert.equal(await timer.getByRole('radio', { name: label, exact: true }).getAttribute('aria-checked'), 'true')
  }
  await closeSettings(page)
  window = await settings(page, 'Encryption and lock')
  assert.equal(await timer.getByRole('radio', { name: 'Never', exact: true }).getAttribute('aria-checked'), 'true')
  await window.getByRole('radio', { name: '5 minutes', exact: true }).click()
  await until(async () => await window.getByRole('radio', { name: '5 minutes', exact: true }).getAttribute('aria-checked') === 'true' &&
    (await v('lock_settings_get')).lockAfterMinutes === 5, 'lock after 5', 8000)
  await shot(a, 'vaults-lock-3-settings')

  // Lock from Settings, unlock with the recovery key.
  await window.getByRole('button', { name: 'Lock now' }).click()
  await lockScreen(page).waitFor()
  assert.equal(await page.getByRole('dialog').count(), 0, 'no dialog stays over the lock screen')
  const again = await leftovers(page, words.all)
  assert.deepEqual([again.text, again.html], [[], []])
  await unlockWithKey(page, 'AGE-SECRET-KEY-1NOTTHEKEY')
  await refused(page)
  await page.getByRole('textbox', { name: 'Recovery key' }).fill(recoveryKey)
  await page.getByRole('button', { name: 'Unlock with the recovery key' }).click()
  await page.waitForSelector('#app .tab', SLOW)
  assert.deepEqual(await tabIds(), ids)
  assert.equal((await v('lock_settings_get')).lockAfterMinutes, 5)
  assert.equal((await v('clips_page', { query: {} })).total, 10)
  assert.equal(vaultId, (await a.call('session_get')).vault.id)
}

/** 1b. Change the passphrase; a new recovery key (shown once, typed back; "Keep the old key" keeps the old one). */
export async function lockSecrets(a) {
  const { page } = await world(a)
  const { recoveryKey } = await seed(a, { clips: false })
  const lockNow = async () => { await menuItem(page, 'Lock now'); await lockScreen(page).waitFor() }
  let window = await settings(page, 'Encryption and lock')
  await window.getByRole('button', { name: 'Change passphrase' }).click()
  let form = dialog(page, 'Change passphrase')
  const change = form.getByRole('button', { name: 'Change passphrase' })
  await form.getByRole('textbox', { name: 'Current passphrase', exact: true }).fill(PASSPHRASE)
  await form.getByRole('textbox', { name: 'New passphrase', exact: true }).fill('abc')
  await form.getByRole('status').getByText(/\S/).waitFor()
  assert(await change.isDisabled(), 'a weak passphrase cannot be set')
  await shot(a, 'vaults-secrets-0-weak')
  await form.getByRole('textbox', { name: 'New passphrase', exact: true }).fill(NEXT)
  await form.getByRole('textbox', { name: 'Type it again' }).fill(NEXT + ' x')
  await page.keyboard.press('Tab')
  assert(await change.isDisabled())
  await form.getByText('The two passphrases do not match.').waitFor()
  await form.getByRole('textbox', { name: 'Type it again' }).fill(NEXT)
  await change.click()
  await form.waitFor({ state: 'hidden', ...SLOW })
  await closeSettings(page)
  await lockNow()
  await page.getByRole('textbox', { name: 'Passphrase' }).fill(PASSPHRASE)
  await page.getByRole('button', { name: 'Unlock', exact: true }).click()
  await refused(page)
  await unlock(a, NEXT)

  // A new recovery key, cancelled: the old key still opens the vault.
  const ask = async () => {
    window = await settings(page, 'Encryption and lock')
    await window.getByRole('button', { name: 'New recovery key' }).click()
    form = dialog(page, 'New recovery key')
    await form.getByRole('textbox', { name: 'Current passphrase', exact: true }).fill(NEXT)
    await form.getByRole('button', { name: 'New recovery key' }).click()
    await form.getByRole('heading', { name: 'Save the recovery key' }).waitFor(SLOW)
    return (await form.locator('.pref-key code').innerText()).trim()
  }
  const offered = await ask()
  assert(offered.length > 20 && offered !== recoveryKey)
  await shot(a, 'vaults-secrets-1-key')
  assert(await form.getByRole('button', { name: 'Confirm recovery key' }).isDisabled())
  await page.keyboard.press('Escape')
  assert(await form.isVisible(), 'Escape does not throw the shown key away')
  await form.getByRole('button', { name: 'Keep the old key' }).click()
  await form.waitFor({ state: 'hidden' })
  await closeSettings(page)
  await lockNow()
  await unlockWithKey(page, offered)
  await refused(page)
  await page.getByRole('textbox', { name: 'Recovery key' }).fill(recoveryKey)
  await page.getByRole('button', { name: 'Unlock with the recovery key' }).click()
  await page.waitForSelector('#app .tab', SLOW)

  // A new recovery key, confirmed: it must be typed back, and the old key stops working.
  const fresh = await ask()
  assert(fresh !== offered && fresh !== recoveryKey)
  await form.getByRole('checkbox', { name: 'I saved the key somewhere else' }).click()
  await form.getByLabel('Type the recovery key back').fill(recoveryKey)
  await form.getByRole('button', { name: 'Confirm recovery key' }).click()
  await page.locator('.toast.bad').first().waitFor(SLOW)
  const said = await page.locator('.toast.bad').first().innerText()
  assert(await form.isVisible())
  assert.match(said, /key.*match/i)
  await form.getByLabel('Type the recovery key back').fill(fresh)
  await form.getByRole('button', { name: 'Confirm recovery key' }).click()
  await form.waitFor({ state: 'hidden', ...SLOW })
  assert(!(await page.evaluate(() => document.documentElement.outerHTML)).includes(fresh), 'the key is shown once')
  await closeSettings(page)
  await lockNow()
  await unlockWithKey(page, recoveryKey)
  await refused(page)
  await page.getByRole('textbox', { name: 'Recovery key' }).fill(fresh)
  await page.getByRole('button', { name: 'Unlock with the recovery key' }).click()
  await page.waitForSelector('#app .tab', SLOW)
  assert.equal((await a.call('session_get')).state, 'open')
}

const button = (scope, name) => scope.getByRole('button', { name, exact: typeof name === 'string' })

/** The app restarts itself after a step of an encryption: under the probe it ends with 75 and is started again here. */
async function comeBack(a) {
  await until(() => a.child.exitCode !== null, 'migration shutdown')
  assert.equal(a.child.exitCode, 75)
  await a.browser.close()
  return again(a)
}
async function again(a) {
  try { await a.start(120000) }
  catch (error) {
    // Startup can refuse a still-busy WebView profile. Reopen the same migration once.
    if (a.child.exitCode !== 2) throw error
    console.warn('Migration restart returned startup code 2. Retrying the same profile once.')
    await a.start(120000)
  }
  await arm(a)
  return a.page
}

export async function migration(a) {
  const { info } = await world(a)
  // The window offers encryption only when the hub says so. It must say so in every build.
  assert.equal(info.features.migration, true)
  const { path, v } = await seed(a, { plain: true, clips: false })
  const note = await v('clip_create', { title: 'Notebook', markdown: 'Original bytes عربي' })
  const file = join(path, note.relativePath), original = readFileSync(file)
  let page = a.page
  const security = await settings(page, 'Encryption and lock')
  await button(security, 'Encrypt this vault').waitFor()
  await shot(a, 'migration-settings')
  await button(security, 'Encrypt this vault').click()
  await button(page, 'Continue').waitFor()
  await shot(a, 'migration-plan')
  await button(page, 'Continue').click()
  await page.getByLabel('Passphrase', { exact: true }).fill(PASSPHRASE)
  await page.getByLabel('Type it again', { exact: true }).fill(PASSPHRASE)
  await page.getByRole('checkbox', { name: /I understand/ }).click()
  await shot(a, 'migration-consent')
  await button(page, 'Set passphrase').click()
  const key = await page.locator('.pref-key code').innerText(SLOW)
  await page.getByLabel('Type the recovery key back').fill(key.trim())
  await page.getByRole('checkbox', { name: 'I saved the key somewhere else' }).click()
  await button(page, 'Confirm recovery key').click()
  const encrypt = button(page, /Encrypt 1 file now/)
  await encrypt.waitFor()
  assert.deepEqual(readFileSync(file), original)
  await shot(a, 'migration-confirm')
  await encrypt.click().catch(error => { if (!/closed/.test(error.message)) throw error })
  page = await comeBack(a)
  await lockScreen(page).waitFor()
  await shot(a, 'migration-restarted')
  await unlock(a)
  await until(async () => (await v('jobs_list')).some(job => job.kind === 'encrypt' && job.phase === 'done'), 'encryption finished')
  assert(!existsSync(file))
  assert(existsSync(file + '.age'))
  await until(async () => (await v('clip_get', { id: note.id })).encrypted, 'index reflects encrypted file', 10000)
  await button(await settings(page, 'Encryption and lock'), 'File activity').click()
  await button(page, 'Done').waitFor()
  await shot(a, 'migration-results')
  await button(page, 'Done').click()
  await dialog(page, 'File results').waitFor({ state: 'hidden' })
  await page.locator('.vaultsw', { hasText: 'Encrypted, open now' }).waitFor()
  await button(await settings(page, 'Vault and files'), 'Export').click()
  const destination = a.folder('Export')
  pick(a, destination)
  await button(dialog(page, 'Export as plain Markdown'), 'Choose folder').click()
  const confirm = dialog(page, 'Write an unencrypted copy?')
  await confirm.waitFor()
  await shot(a, 'migration-export')
  await button(confirm, 'Export').click()
  await button(page, 'Done').waitFor(SLOW)
  assert.deepEqual(readFileSync(join(destination, note.relativePath)), original)
  await shot(a, 'migration-exported')
}

const TEXT = 'MadeUpClipText7391'
const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==', 'base64')
/** Every file below a folder, as paths with forward slashes. */
function below(root, skip = () => false) {
  const all = []
  const walk = folder => {
    for (const entry of readdirSync(join(root, folder), { withFileTypes: true })) {
      const name = folder ? folder + '/' + entry.name : entry.name
      if (skip(name)) continue
      if (entry.isDirectory()) walk(name)
      else all.push(name)
    }
  }
  walk('')
  return all.sort()
}
/**
 * A made-up vault as a person has it: an Obsidian vault with hundreds of notes of its own, attachments, files
 * that cannot be written, and two dozen clips as version 0.1.0 wrote them. Nothing here is in a real synced folder.
 */
function sharedNotes(root) {
  const put = (name, data, readOnly) => {
    const file = join(root, name)
    mkdirSync(dirname(file), { recursive: true })
    writeFileSync(file, data)
    // Older than the test, so a time that changes shows.
    const old = new Date(Date.UTC(2023, 4, 1) + name.length * 864e5)
    utimesSync(file, old, old)
    if (readOnly) chmodSync(file, 0o444)
  }
  const clips = []
  for (let i = 0; i < 24; i++) {
    const id = randomUUID()
    const name = i % 3 === 0 ? 'clips/مقال ' + i + '.md' : i % 3 === 1 ? 'clips/Tech/Article ' + i + '.md' : 'clips/أخبار/خبر ' + i + '.md'
    let text = '---\nid: ' + id + '\ntitle: "مقال ' + i + ': a made-up page"\nurl: https://example.org/a/' + i + '\ndate: 2026-11-' + String(i + 1).padStart(2, '0') +
      'T09:30:00+03:00\ntags:\n- reading\n- عربي\nfeed_source: https://example.org/feed.xml\nauthor: Made Up\n---\n# عنوان ' + i + '\n\n' + TEXT + '-' + i + ' نص عربي للتجربة with English words.\n'
    if (i === 0) text += '\n![shared](../attachments/shared.png)\n\n![only here](../attachments/clip-only.png)\n'
    if (i === 5) text = text.replaceAll('\n', '\r\n')
    put(name, text)
    clips.push({ id, name, bytes: Buffer.from(text) })
  }
  const folders = ['Projects', 'يوميات', 'Daily/2026', 'Areas/Health', 'Inbox']
  for (let i = 0; i < 300; i++) {
    const name = folders[i % 5] + (i % 2 ? '/Note ' : '/ملاحظة ') + i + '.md'
    put(name, i % 6 === 1 ? '---\nid: ' + randomUUID() + '\ntitle: Reading list ' + i + '\nurl: https://example.org/n/' + i + '\ntags:\n- reading\n---\nMy own words ' + i + '.\n'
      : i % 6 === 2 ? '# ملاحظة ' + i + '\n\nنص عربي للتجربة رقم ' + i + '.\n' : '# Note ' + i + '\n\nPlain words, a [[link ' + i + ']] and a #tag.\n')
  }
  put('Projects/Embeds.md', '![x](../attachments/shared.png)\n')
  put('Projects/Template.md', '---\ntitle: \nurl: \n---\n', true)
  put('clips/My own note.md', 'Written by hand in the clips folder.\n')
  put('clips/legacy.md', '---\nid: legacy-1\ntitle: From another clipper\n---\nTheirs.\n')
  for (const name of ['attachments/shared.png', 'attachments/clip-only.png', 'attachments/foreign.png']) put(name, PNG)
  put('attachments/Paper.pdf', '%PDF-1.4 made up')
  put('attachments/scan.jpg', PNG, true)
  put('.obsidian/app.json', '{"attachmentFolderPath":"attachments"}')
  put('.obsidian/plugins/dataview/main.js', 'module.exports = {}')
  put('.git/objects/ab/pack-1.pack', Buffer.from([0, 159, 146, 150]), true)
  const ours = new Set([...clips.map(clip => clip.name), 'attachments/clip-only.png'])
  const theirs = new Map(below(root).filter(name => !ours.has(name)).map(name => [name, { bytes: readFileSync(join(root, name)), time: statSync(join(root, name)).mtimeMs }]))
  return { clips, theirs, ours }
}

/**
 * Encryption on a vault that is somebody's only copy, from Settings to the end and back: the notes of other
 * programs keep their bytes and their times, every clip reads the same with the passphrase and with the
 * recovery key, a kill on the way is resumed, nothing readable of a clip is left, and decryption gives it all back.
 */
/** Another program that has a file open and shares it with nobody, until it is killed. */
async function keepShut(file) {
  const other = spawn('pwsh', ['-NoProfile', '-Command', "$f=[IO.File]::Open($env:HELD,'Open','Read','None'); 'held'; [Console]::In.ReadLine() | Out-Null"],
    { env: { ...process.env, HELD: file }, stdio: ['pipe', 'pipe', 'ignore'], windowsHide: true })
  const gone = once(other, 'exit')
  await Promise.race([once(other.stdout, 'data'), gone.then(() => { throw Error('The other program did not start') })])
  return { free: () => { other.kill(); return gone } }
}

export async function sharedVault(a) {
  const { info } = await world(a)
  assert.equal(info.features.migration, true)
  const root = a.folder('Notes')
  const made = sharedNotes(root)
  // Another program has a file of its own open and shares it with nobody, for the whole time.
  const other = await keepShut(join(root, 'attachments/Paper.pdf'))
  let editor
  const untouched = when => {
    for (const [name, was] of made.theirs) {
      if (name === 'attachments/Paper.pdf') continue
      assert(readFileSync(join(root, name)).equals(was.bytes), when + ': the bytes of ' + name)
      assert.equal(statSync(join(root, name)).mtimeMs, was.time, when + ': the time of ' + name)
    }
  }
  try {
    const { vaultId, v } = await seed(a, { plain: true, clips: false, name: 'Notes' })
    let page = a.page
    page.setDefaultTimeout(60000)
    const read = async () => {
      const all = {}
      for (const clip of made.clips) {
        const doc = await v('clip_get', { id: clip.id })
        all[clip.name] = { properties: doc.properties, markdown: doc.markdown }
      }
      return all
    }
    const before = await read()
    assert(before['clips/مقال 0.md'].markdown.includes(TEXT + '-0'))

    // The same offer in the list of vaults.
    await menuItem(page, 'Manage vaults')
    await button(page, 'Manage Notes').click()
    await page.getByRole('menu', { name: 'Notes' }).locator('button', { hasText: 'Encrypt this vault' }).waitFor()
    await shot(a, 'shared-1-vault-menu')
    await page.keyboard.press('Escape')
    await button(page, 'Done').click()

    const security = await settings(page, 'Encryption and lock')
    await button(security, 'Encrypt this vault').waitFor()
    await shot(a, 'shared-2-settings')
    // A note in the clips folder that another program keeps shut could be a clip: the plan stops, names
    // it and says what to do. Nothing else in the vault stops it.
    editor = await keepShut(join(root, 'clips/My own note.md'))
    // A note saved by an old editor as UTF-16 is no text that ClipCatcher reads. It stops nothing here.
    // (While it is in the vault the app opens no clip at all, which is another matter, so it is gone again below.)
    const wide = join(root, 'Inbox/wide.md')
    writeFileSync(wide, Buffer.concat([Buffer.from([0xFF, 0xFE]), Buffer.from('![[shared.png]]\n', 'utf16le')]))
    await button(security, 'Encrypt this vault').click()
    const stopped = page.getByRole('alert').filter({ hasText: 'One file stands in the way' })
    await stopped.waitFor()
    assert.match(await stopped.innerText(), /clips\/My own note\.md[\s\S]*In use by another program[\s\S]*Close that program/)
    assert(await button(page, 'Continue').isDisabled())
    await shot(a, 'shared-3-plan-stopped')
    await editor.free()
    await button(page, 'Check again').click()
    const plan = page.getByRole('radiogroup', { name: 'File plan' })
    await plan.getByText('Encrypt 26', { exact: true }).waitFor()
    await stopped.waitFor({ state: 'hidden' })
    assert(await button(page, 'Continue').isEnabled())
    await page.getByText('One note in the clips folder has no clip ID').waitFor()
    await shot(a, 'shared-3-plan')
    await plan.getByText(/^Leave \d+$/).click()
    await page.locator('.pref-file').first().waitFor()
    // Among hundreds of notes the two that have something to say come first.
    assert.match(await page.locator('.pref-file').nth(0).innerText(), /Inbox\/wide\.md[\s\S]*Not UTF-8 text/)
    assert.match(await page.locator('.pref-file').nth(1).innerText(), /clips\/My own note\.md[\s\S]*no clip ID/)
    await shot(a, 'shared-4-plan-left')
    rmSync(wide)
    await button(page, 'Continue').click()
    await page.getByLabel('Passphrase', { exact: true }).fill(PASSPHRASE)
    await page.getByLabel('Type it again', { exact: true }).fill(PASSPHRASE)
    await page.getByRole('checkbox', { name: /I understand/ }).click()
    await shot(a, 'shared-5-passphrase')
    await button(page, 'Set passphrase').click()
    const key = (await page.locator('.pref-key code').innerText(SLOW)).trim()
    await page.getByLabel('Type the recovery key back').fill(key)
    await page.getByRole('checkbox', { name: 'I saved the key somewhere else' }).click()
    await shot(a, 'shared-6-recovery-key')
    await button(page, 'Confirm recovery key').click()
    const encrypt = button(page, 'Encrypt 26 files now')
    await encrypt.waitFor()
    untouched('before the encryption starts')
    for (const clip of made.clips) assert(readFileSync(join(root, clip.name)).equals(clip.bytes))
    await shot(a, 'shared-7-confirm')
    await encrypt.click().catch(error => { if (!/closed/.test(error.message)) throw error })
    page = await comeBack(a)
    await lockScreen(page).waitFor()
    await shot(a, 'shared-8-restarted-locked')

    // An editor has one clip open and shares it with nobody. The job waits and says which file.
    const busy = 'clips/Tech/Article 1.md'
    editor = await keepShut(join(root, busy))
    await unlock(a)
    await until(async () => (await v('encryption_status')).job?.error, 'the job to wait for the file')
    await button(await settings(page, 'Encryption and lock'), 'File activity').click()
    const waiting = page.getByRole('alert').filter({ hasText: busy })
    await waiting.waitFor()
    assert.equal((await waiting.innerText()).trim(), busy + ' is in use by another program. Close that program, then resume.')
    await shot(a, 'shared-8-paused')
    untouched('while the job waits')
    for (const clip of made.clips) assert(clip.name === busy || readFileSync(join(root, clip.name)).equals(clip.bytes), 'while the job waits: ' + clip.name)
    await editor.free()
    // Resumed, and killed a moment later, wherever the work is by then, and started again.
    await button(page, 'Resume').click()
    await until(async () => !(await v('encryption_status')).job?.error, 'the job to go on')
    await a.kill()
    untouched('after a kill')
    for (const clip of made.clips) assert(existsSync(join(root, clip.name)) || existsSync(join(root, clip.name + '.age')), 'after a kill: ' + clip.name)
    page = await again(a)
    await lockScreen(page).waitFor()
    await unlock(a)
    await until(async () => (await v('jobs_list')).some(job => job.kind === 'encrypt' && job.phase === 'done'), 'encryption finished')
    await button(await settings(page, 'Encryption and lock'), 'File activity').click()
    await button(page, 'Done').waitFor()
    await shot(a, 'shared-9-results')
    assert.equal(await page.getByText('Skipped', { exact: false }).count(), 0)
    await page.getByRole('radiogroup', { name: 'Results' }).getByText(/left as they are$/).click()
    await page.locator('.pref-file').first().waitFor()
    assert.match(await dialog(page, 'File results').innerText(), /clips\/My own note\.md\s+Listed with your clips, but it has no clip ID/)
    await shot(a, 'shared-10-results-left')
    await button(page, 'Done').click()
    await dialog(page, 'File results').waitFor({ state: 'hidden' })
    await shot(a, 'shared-11-settings-encrypted')
    await closeSettings(page)

    const sealed = async when => {
      untouched(when)
      for (const name of made.ours) {
        assert(!existsSync(join(root, name)), when + ': a readable ' + name)
        assert(existsSync(join(root, name + '.age')), when + ': ' + name + '.age')
      }
      // A picture that a note of another program shows keeps its readable file beside the encrypted one.
      assert(existsSync(join(root, 'attachments/shared.png.age')))
      assert.deepEqual(await read(), before, when)
      assert.equal((await v('clip_get', { id: made.clips[0].id })).encrypted, true)
    }
    await sealed('after the encryption')
    const expected = [...made.theirs.keys(), ...[...made.ours].map(name => name + '.age'), 'attachments/shared.png.age'].sort()
    assert.deepEqual(below(root, name => name === '.clipperfeed'), expected, 'no other file came or went')

    // With the app closed: nothing in the vault, the app's folder or its temporary files holds the text of a clip.
    await a.stop()
    for (const name of below(a.root, name => name === 'Notes/attachments/Paper.pdf')) {
      // The browser's own processes let go of their files a moment after the app.
      const bytes = await until(() => { try { return readFileSync(join(a.root, name)) } catch (error) { if (!['EBUSY', 'EPERM'].includes(error.code)) throw error } }, 'a file to be free', 20000)
      assert(!bytes.includes(TEXT), 'the text of a clip is readable in ' + name.replace(/[0-9a-f-]{36}/g, 'id'))
    }
    page = await again(a)
    await lockScreen(page).waitFor()
    await unlock(a)
    await sealed('after a restart, with the passphrase')
    await menuItem(page, 'Lock now')
    await lockScreen(page).waitFor()
    await unlockWithKey(page, key)
    await page.waitForSelector('#app .tab', SLOW)
    await sealed('with the recovery key')

    // Back to plain files, from the same page of Settings.
    await button(await settings(page, 'Encryption and lock'), 'Remove encryption').click()
    const stop = dialog(page, 'Remove encryption')
    // The other program still keeps its file shut. The decryption does not need that file, and neither
    // does the unlock that ends it nor the start after it.
    await stop.getByRole('textbox', { name: 'Current passphrase' }).fill(PASSPHRASE)
    await shot(a, 'shared-13-decrypt')
    await button(stop, 'Remove encryption').click().catch(error => { if (!/closed/.test(error.message)) throw error })
    page = await comeBack(a)
    await lockScreen(page).waitFor()
    await page.getByRole('textbox', { name: 'Passphrase' }).fill(PASSPHRASE)
    await page.getByRole('button', { name: 'Unlock', exact: true }).click().catch(error => { if (!/closed/.test(error.message)) throw error })
    page = await comeBack(a)
    await page.waitForSelector('#app .tab', SLOW)
    assert.equal((await a.call('session_get')).vault.encryption, 'none')
    untouched('after the decryption')
    for (const clip of made.clips) assert(readFileSync(join(root, clip.name)).equals(clip.bytes), 'after the decryption: ' + clip.name)
    assert(readFileSync(join(root, 'attachments/clip-only.png')).equals(PNG))
    assert.deepEqual(below(root, name => name === '.clipperfeed'), [...made.theirs.keys(), ...made.ours].sort(), 'the vault holds the files it held at first')
    assert.deepEqual(await read(), before, 'after the decryption')
    await settings(page, 'Encryption and lock')
    await shot(a, 'shared-14-plain-again')
  } finally {
    await other.free()
    await editor?.free()
    for (const name of ['Projects/Template.md', 'attachments/scan.jpg', '.git/objects/ab/pack-1.pack']) chmodSync(join(root, name), 0o666)
  }
  assert.equal(readFileSync(join(root, 'attachments/Paper.pdf'), 'utf8'), '%PDF-1.4 made up')
}

/**
 * The restart after "Encrypt now" as the installed app does it: the app starts its own successor. Under the probe
 * the test starts it instead, so this one runs a copy of the app without `--probe` (still in its own made-up
 * profile), goes from Settings to the last button, and waits for the window that comes back by itself.
 */
export async function restartForReal(a) {
  await world(a)
  const { path, v, vaultId } = await seed(a, { plain: true, clips: false })
  const note = await v('clip_create', { title: 'Notebook', markdown: 'Original bytes عربي' })
  const file = join(path, note.relativePath), original = readFileSync(file)
  await a.stop()
  // A copy that only this scenario runs, so that its processes can be told from every other one.
  const exe = join(a.folder('app'), 'clipperfeed-desktop.exe')
  copyFileSync(resolve(process.env.CF_APP_DIR || 'target/debug', 'clipperfeed-desktop.exe'), exe)
  const running = () => execFileSync('pwsh', ['-NoProfile', '-Command',
    "(Get-CimInstance Win32_Process -Filter \"Name='clipperfeed-desktop.exe'\" | Where-Object ExecutablePath -eq $env:EXE).ProcessId"],
    { env: { ...process.env, EXE: exe }, windowsHide: true }).toString().split(/\s+/).filter(Boolean).map(Number)
  const debug = await port()
  const env = { ...a.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + debug }
  delete env.CF_PROBE_ROOT
  assert.equal(env.CLIPPERFEED_PROFILE_DIR, a.profile)
  const first = spawn(exe, [], { env, stdio: 'ignore', windowsHide: true })
  const gone = once(first, 'exit')
  let browser
  const window = async () => {
    await until(() => fetch('http://127.0.0.1:' + debug + '/json/version').then(r => r.ok, () => false), 'the window', 150000)
    browser = await chromium.connectOverCDP('http://127.0.0.1:' + debug)
    const page = await until(() => browser.contexts()[0].pages().find(page => /^https?:\/\/tauri\.localhost\//.test(page.url())), 'embedded window')
    await page.waitForFunction(() => !!window.__TAURI_INTERNALS__?.invoke)
    page.setDefaultTimeout(60000)
    return a.page = page
  }
  try {
    let page = await window()
    await page.waitForSelector('#app .tab', SLOW)
    const info = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('app_info', { request: {} }))
    assert(info.dataFolder.startsWith(a.profile) && info.features.migration === true)
    const security = await settings(page, 'Encryption and lock')
    await button(security, 'Encrypt this vault').click()
    await button(page, 'Continue').click()
    await page.getByLabel('Passphrase', { exact: true }).fill(PASSPHRASE)
    await page.getByLabel('Type it again', { exact: true }).fill(PASSPHRASE)
    await page.getByRole('checkbox', { name: /I understand/ }).click()
    await button(page, 'Set passphrase').click()
    const key = await page.locator('.pref-key code').innerText(SLOW)
    await page.getByLabel('Type the recovery key back').fill(key.trim())
    await page.getByRole('checkbox', { name: 'I saved the key somewhere else' }).click()
    await button(page, 'Confirm recovery key').click()
    const encrypt = button(page, /Encrypt 1 file now/)
    await encrypt.waitFor()
    const before = running()
    assert.deepEqual(before, [first.pid])
    await encrypt.click().catch(error => { if (!/closed/.test(error.message)) throw error })
    const [code] = await gone
    await browser.close().catch(() => {})
    // Nobody starts it again here: the next window is the app's own doing.
    const next = await until(() => { const now = running(); return now.length === 1 && now[0] !== first.pid && now }, 'the app to start itself again', 120000)
    console.log('restartForReal: the first process ended with', code, 'and a new one runs:', next.length === 1)
    page = await window()
    await lockScreen(page).waitFor()
    await shot(a, 'restart-for-real-1-locked')
    await page.getByRole('textbox', { name: 'Passphrase' }).fill(PASSPHRASE)
    await page.getByRole('button', { name: 'Unlock', exact: true }).click()
    await page.waitForSelector('#app .tab', SLOW)
    await until(() => !existsSync(file) && existsSync(file + '.age'), 'the file to be encrypted')
    await page.locator('.vaultsw', { hasText: 'Encrypted, open now' }).waitFor()
    const again = await until(async () => {
      const doc = await page.evaluate(request => window.__TAURI_INTERNALS__.invoke('clip_get', { request }), { vaultId, id: note.id })
      return doc.encrypted && doc
    }, 'index reflects encrypted file', 10000)
    assert(again.markdown.includes('Original bytes عربي') && original.includes('Original bytes'))
    await shot(a, 'restart-for-real-2-unlocked')
  } finally {
    await browser?.close().catch(() => {})
    for (const pid of running()) try { process.kill(pid) } catch {}
    await until(() => !running().length, 'the copy to end')
  }
}

export async function switching(a) {
  const { base } = await world(a)
  const { vaultId, v } = await seed(a, { clips: false })
  await menuItem(a.page, 'Lock now')
  await lockScreen(a.page).waitFor()
  const response = bridge(a, { vaultId, title: 'Waiting note', url: base + '/a/4', markdown: 'Waiting securely.' })
  assert.equal(response.waiting, true)
  await restart(a)
  const page = a.page
  await lockScreen(page).waitFor()
  assert.equal((await a.call('session_get')).vault.waiting, 1)
  await shot(a, 'vaults-waiting')
  await unlock(a)
  await until(async () => (await v('clips_page', { query: {} })).total === 1, 'waiting clip filed')
  const waiting = dialog(page, 'Clips saved while locked')
  await waiting.waitFor()
  await shot(a, 'vaults-filed')
  await page.keyboard.press('Escape')
  await declineHello(page)
  await menuItem(page, 'Manage vaults')
  await button(page, 'Open folder as vault').click()
  pick(a, a.folder('Work'))
  await button(page, 'Choose a folder I have').click()
  await page.getByText(/Found 0 Markdown files/).waitFor()
  await page.getByLabel('Name of the vault').fill('Work')
  await button(page, 'Continue').click()
  await button(page, 'Open vault').click()
  await page.locator('.vaultsw', { hasText: 'Work' }).waitFor(SLOW)
  await assert.rejects(v('clips_page', { query: {} }), { code: 'vault_changed' })
  assert.equal(await page.getByText('Waiting note').count(), 0)
  await menuItem(page, 'Manage vaults')
  await page.locator('.pref-vault').nth(1).waitFor()
  await shot(a, 'vaults-both')
  await button(page, 'Done').click()
  await menuItem(page, 'Personal')
  await until(async () => (await a.call('session_get')).vault?.id === vaultId, 'Personal selected')
  if ((await a.call('session_get')).state === 'locked') await unlock(a)
  await page.getByText('Waiting note').first().waitFor()
  await shot(a, 'vaults-return')
}

export async function plugins(a) {
  const { page, base } = await world(a)
  const { vaultId } = await seed(a, { clips: false })
  bridge(a, { vaultId, url: base + '/a/2', title: 'Printable', markdown: '## Printed heading\n\nPrint this paragraph.' })
  const prefs = await settings(page, 'Appearance and start')
  await prefs.getByText('Dark', { exact: true }).click()
  await until(async () => (await a.call('app_settings_get')).theme === 'dark', 'dark theme kept')
  await shot(a, 'settings-dark')
  await settings(page, 'AI agents')
  await prefs.getByRole('switch', { name: 'Let agents connect' }).waitFor()
  await shot(a, 'settings-agents')
  await settings(page, 'Plugins')
  await prefs.getByLabel('Search installed plugins').fill('Clip to PDF')
  const toggle = prefs.getByRole('switch', { name: /Turn Clip to PDF/ })
  await toggle.waitFor()
  if (await toggle.getAttribute('aria-checked') === 'true') await toggle.click()
  await prefs.getByRole('switch', { name: 'Turn Clip to PDF on' }).waitFor()
  await shot(a, 'settings-off')
  await button(prefs, 'Clip to PDF, details').click()
  await prefs.getByRole('heading', { name: 'Allowed one vault at a time' }).waitFor()
  await shot(a, 'settings-plugin')
  await button(prefs, 'Always allow in this vault').waitFor()
  await toggle.click()
  const allow = button(page, 'Allow and turn on')
  await allow.waitFor()
  await shot(a, 'settings-consent')
  await allow.click()
  await button(prefs, 'Take back').waitFor()
  await prefs.getByRole('switch', { name: 'Turn Clip to PDF off' }).waitFor()
  await closeSettings(page)
  await page.getByText('Printable', { exact: true }).first().click()
  await page.locator('#ribbon button[aria-label^="Clip to PDF"]').click()
  const pdf = dialog(page, 'Clip to PDF')
  const destination = a.folder('Printed')
  pick(a, destination)
  await button(pdf, 'Choose folder').click()
  await pdf.getByText(destination, { exact: true }).waitFor()
  await pdf.locator('.pdf-preview[aria-busy=false] iframe').first().waitFor()
  const sheets = pdf.locator('.pdf-paper iframe')
  assert(await sheets.count() > 0)
  for (const sheet of await sheets.all()) {
    const image = await sheet.screenshot()
    const ink = await page.evaluate(async bytes => {
      const bitmap = await createImageBitmap(new Blob([new Uint8Array(bytes)], { type: 'image/png' }))
      const canvas = document.createElement('canvas')
      canvas.width = bitmap.width
      canvas.height = bitmap.height
      const ctx = canvas.getContext('2d')
      ctx.drawImage(bitmap, 0, 0)
      const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height).data
      let count = 0
      for (let i = 0; i < pixels.length; i += 4) if (Math.abs(pixels[i] - pixels[0]) > 60) count++
      return count
    }, [...image])
    assert(ink > 40, 'the preview sheet has no visible ink')
  }
  await pdf.locator('.pdf-preview').evaluate(el => { el.scrollTop = 0 })
  await shot(a, 'pdf-options')
  await button(pdf, 'Create PDF').click()
  await page.locator('.pdf-job').waitFor()
  await shot(a, 'pdf-making')
  await button(page, 'Open PDF').waitFor({ timeout: 90000 })
  const [name] = readdirSync(destination)
  assert.match(name, /\.pdf$/)
  assert.equal(readFileSync(join(destination, name)).subarray(0, 5).toString(), '%PDF-')
  await shot(a, 'pdf-ready')
  await button(page, 'Dismiss PDF').click()
  await settings(page, 'Plugins')
  await prefs.getByRole('switch', { name: 'Turn Clip to PDF off' }).click()
  await prefs.getByRole('switch', { name: 'Turn Clip to PDF on' }).waitFor()
  await shot(a, 'settings-disabled')
}

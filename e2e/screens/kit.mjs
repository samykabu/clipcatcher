// What the screen scenarios share: the real app from the probe's driver, with the native choosers answered
// by the test and everything that would open another program only written down.
import { appendFileSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { randomUUID } from 'node:crypto'
import { Desktop, until } from '../probe/driver.mjs'

export { until }
export const shots = resolve(process.env.CF_SHOTS || 'test_evidence/screens')

/** A started app whose window is ready for clicks. `a.problems` collects page errors. */
export async function start(a = new Desktop()) {
  a.problems ??= []
  const info = await a.start()
  await arm(a)
  return { a, info }
}
export async function arm(a) {
  const page = a.page
  page.on("pageerror", error => a.problems.push("pageerror: " + String(error)))
  page.on("console", message => { if (message.type() === "error") a.problems.push("console: " + message.text()) })
}
/** What the next folder or file chooser answers (the debug hub reads it under --probe; nothing means cancelled). */
export const pick = (a, ...paths) => appendFileSync(join(a.profile, "probe-picks.txt"), paths.join("\n") + "\n")
/** The commands that would have opened another program since the last call. */
export function opened(a) {
  const file = join(a.profile, "probe-opened.txt")
  if (!existsSync(file)) return []
  const lines = readFileSync(file, "utf8").split("\n").filter(Boolean)
  rmSync(file)
  return lines
}
export async function shot(a, name) {
  mkdirSync(shots, { recursive: true })
  const file = join(shots, name + '.png')
  writeFileSync(file, await a.page.screenshot({ mask: [a.page.locator('.pref-key code')] }))
  return file
}
export async function restart(a) { await a.restart(); await arm(a) }

export const PASSPHRASE = 'copper violet spring parcel ocean'
/** The app with the made-up site beside it. Call before anything else; `web.close()` at the end is done by `finish`. */
export async function world(a) {
  const { port } = await import('../probe/driver.mjs'), { site } = await import('./site.mjs')
  a.feedPort = await port()
  a.web = await site(a.feedPort)
  a.problems = []
  const info = await a.start()
  await arm(a)
  return { info, base: a.web.base, page: a.page }
}
export async function finish(a) { await a.web?.close() }
/**
 * A filled vault without going through first run: made through the hub, then the window is loaded again.
 * Encrypted unless `plain`. Two feeds (12 English, 5 Arabic articles), four folders, ten clips, one of them through the browser bridge.
 */
export async function seed(a, { plain = false, name = 'Personal', clips = true } = {}) {
  const base = a.web.base, path = a.folder(name)
  await a.call('app_settings_set', { change: { setupDone: true } })
  let vaultId, recoveryKey = null
  if (plain) { vaultId = (await a.call('vault_add', { name, path })).id; await a.call('vault_open', { vaultId }) }
  else {
    const made = await a.call('vault_create', { name, path, passphrase: PASSPHRASE })
    vaultId = made.vault.id; recoveryKey = made.recoveryKey
    await a.call('recovery_key_confirm', { vaultId, recoveryKey })
    await a.call('vault_open', { vaultId })
    await a.call('vault_unlock', { vaultId, with: { kind: 'passphrase', passphrase: PASSPHRASE } })
  }
  const v = (command, data) => a.call(command, { vaultId, ...data })
  if (clips) {
    for (const feed of ['eng', 'ar']) await v('feed_follow', { url: base + '/feeds/' + feed + '.xml' })
    await v('feeds_check')
    for (const folder of ['Engineering', 'Engineering/Rust', 'Design', 'عربي']) await v('folder_add', { path: folder })
    const where = ['Engineering/Rust', 'Design', 'Engineering']
    for (const n of [1, 2, 3, 4, 5, 6, 101, 102, 103]) await v('clip_from_address', { url: base + '/a/' + n, folder: n > 100 ? 'عربي' : where[n % 3] })
    bridge(a, { vaultId, title: 'Through the browser bridge', url: base + '/a/7', targetFolder: 'Engineering', tags: ['bridge'],
      markdown: '![Picture](' + base + '/pic/7.png)\n\nSaved by the extension\'s host.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n' })
    await until(async () => (await v('articles_page', { query: { scope: { kind: 'all' } } })).total === 17, 'articles of both feeds')
  }
  await a.page.reload()
  await a.page.waitForSelector('#app .tab', { timeout: 90000 })
  return { vaultId, recoveryKey, v, path }
}
/** A clip saved the way the browser extension saves it: through the native host and the pipe. Answers the host's reply. */
export function bridge(a, clip) {
  return a.host('clip.save', { requestId: randomUUID(), mode: 'article', capturedAt: new Date().toISOString(), tags: [], ...clip })
}
/** Types the passphrase on the lock screen and waits for the window. */
export async function unlock(a, passphrase = PASSPHRASE) {
  await a.page.getByRole('textbox', { name: 'Passphrase' }).fill(passphrase)
  await a.page.getByRole('button', { name: 'Unlock', exact: true }).click()
  await a.page.waitForSelector('#app .tab', { timeout: 90000 })
  if (!await a.page.getByRole('dialog', { name: 'Clips saved while locked' }).isVisible()) await declineHello(a.page)
}
// The first passphrase unlock can offer Hello after the tabs appear or the waiting-clips dialog closes.
export async function declineHello(page) {
  const offer = page.getByRole('dialog', { name: 'Unlock faster next time?', exact: true })
  try {
    await offer.waitFor({ timeout: 2000 })
  } catch (error) {
    if (error.name === 'TimeoutError') return
    throw error
  }
  await offer.getByRole('button', { name: 'Not now', exact: true }).click()
}

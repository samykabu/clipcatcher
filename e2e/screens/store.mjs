// The store picture of the app: a clip saved the way the browser extension saves it (native host and pipe),
// open in the real app with its pictures. Made-up content only.
//   CF_APP_DIR=<folder with the two programs> CF_SHOTS=<folder> node e2e/screens/store.mjs
// This works with the release programs too. They have no --probe, so the app is started here with its own
// profile folder and temp folder, and nothing is done until the app says its data is inside that profile.
// A release app refuses addresses on this PC, so the two pictures are put into the made-up vault beforehand.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, isAbsolute, join, relative, resolve } from 'node:path'
import { randomUUID } from 'node:crypto'
import { deflateSync } from 'node:zlib'
import { chromium } from 'playwright-core'
import { Desktop, port, until } from '../probe/driver.mjs'

const programs = resolve(process.env.CF_APP_DIR || 'target/debug')
const out = resolve(process.env.CF_SHOTS || 'test_evidence/screens')
const TITLE = 'A field guide to night skies'
const CLIP = ['Find a spot away from streetlights. Give your eyes twenty minutes to adjust, and keep your phone in your pocket while they do.', '',
  '![The valley after dusk](../../../attachments/valley-after-dusk.png)', '',
  '## What to pack', '', '- A red flashlight', '- A printed star map', '- Something warm to drink', '',
  '## The first hour', '', 'Start with the brightest shapes and work outwards. A notebook helps more than an app: write down what you saw and when.', '',
  '![The same hills at first light](../../../attachments/first-night.png)', '',
  '> The sky looks the same every night only until you start writing it down.', ''].join('\n')
const OTHERS = [['Design/Typography', 'Why margins matter more than fonts'], ['Design', 'Colour names that survive a redesign'], ['Research/Reading', 'Reading lists are not to-do lists'],
  ['Research', 'Notes that outlive their app'], ['Research/Reading', 'Small tools, long lives']]

/* Two drawn pictures, so that no real photograph is in the picture: a night sky over hills, and the same hills at dawn. */
const crcTable = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0 })
const crc = data => { let c = 0xffffffff; for (const byte of data) c = crcTable[(c ^ byte) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0 }
const chunk = (type, data) => { const part = Buffer.alloc(12 + data.length); part.writeUInt32BE(data.length); part.write(type, 4, 'latin1'); data.copy(part, 8); part.writeUInt32BE(crc(part.subarray(4, 8 + data.length)), 8 + data.length); return part }
function sky(dawn) {
  const w = 1280, h = 460, raw = Buffer.alloc((w * 3 + 1) * h)
  const top = dawn ? [44, 62, 110] : [9, 16, 40], low = dawn ? [244, 168, 120] : [34, 58, 96], hill = dawn ? [38, 44, 66] : [6, 12, 22]
  let seed = dawn ? 7 : 3; const next = () => (seed = (seed * 1103515245 + 12345) % 2147483648) / 2147483648
  const stars = Array.from({ length: dawn ? 25 : 170 }, () => [next() * w, next() * h * 0.72, 0.6 + next() * 1.5, 150 + next() * 105])
  const far = x => h * 0.74 + 26 * Math.sin(x / 150) + 14 * Math.sin(x / 47 + 1), near = x => h * 0.84 + 30 * Math.sin(x / 210 + 2) + 9 * Math.sin(x / 33)
  const moon = [w * 0.78, h * 0.26, 34]
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const t = Math.min(1, y / (h * 0.8)); let c = top.map((v, i) => v + (low[i] - v) * t * t)
    for (const [sx, sy, r, light] of stars) { const d = (x - sx) ** 2 + (y - sy) ** 2; if (d < r * r) { const k = 1 - Math.sqrt(d) / r; c = c.map(v => v + (light - v) * k) } }
    const m = Math.hypot(x - moon[0], y - moon[1])
    if (!dawn && m < moon[2] + 1) { const k = Math.min(1, moon[2] + 1 - m); c = c.map((v, i) => v + ([246, 240, 214][i] - v) * k) }
    if (y > far(x)) c = hill.map((v, i) => v + (low[i] - v) * 0.22)
    if (y > near(x)) c = hill
    const at = y * (w * 3 + 1) + 1 + x * 3; c.forEach((v, i) => { raw[at + i] = Math.max(0, Math.min(255, Math.round(v))) })
  }
  const head = Buffer.alloc(13); head.writeUInt32BE(w); head.writeUInt32BE(h, 4); head[8] = 8; head[9] = 2
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', head), chunk('IDAT', deflateSync(raw)), chunk('IEND', Buffer.alloc(0))])
}

const a = new Desktop()
let child, browser
try {
  const debugPort = await port(), temp = a.folder('temp'), vault = a.folder('Personal')
  assert(isAbsolute(a.profile) && /^[a-zA-Z0-9-]{1,40}$/.test(basename(a.profile)))
  a.env = { ...process.env, TEMP: temp, TMP: temp, CLIPPERFEED_PROFILE_DIR: a.profile,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--disable-backgrounding-occluded-windows --disable-renderer-backgrounding --remote-debugging-port=' + debugPort }
  delete a.env.WEBVIEW2_USER_DATA_FOLDER
  mkdirSync(join(vault, 'attachments'), { recursive: true })
  writeFileSync(join(vault, 'attachments/valley-after-dusk.png'), sky(false))
  writeFileSync(join(vault, 'attachments/first-night.png'), sky(true))

  child = spawn(join(programs, 'clipperfeed-desktop.exe'), [], { env: a.env, windowsHide: true, stdio: 'ignore' })
  const endpoint = 'http://127.0.0.1:' + debugPort
  await until(() => { if (child.exitCode !== null) throw Error('the app ended with ' + child.exitCode); return existsSync(join(a.profile, 'EBWebView')) && fetch(endpoint + '/json/version').then(r => r.ok, () => false) }, 'the window of the app', 150000)
  browser = await chromium.connectOverCDP(endpoint)
  const page = await until(() => browser.contexts()[0].pages().find(page => /^https?:\/\/tauri\.localhost\//.test(page.url())), 'embedded window')
  await page.waitForFunction(() => !!window.__TAURI_INTERNALS__?.invoke)
  const call = async (command, request = {}) => {
    const result = await page.evaluate(async ([cmd, request]) => {
      try { return { value: await window.__TAURI_INTERNALS__.invoke(cmd, { request }) } } catch (e) { return { error: e.code || 'invalid_response', message: e.message } }
    }, [command, request])
    if (result.error) throw Error(command + ' ' + result.error + (result.message ? ': ' + result.message : ''))
    return result.value
  }
  // Before anything is changed: this copy keeps its data inside the made-up profile and nowhere else.
  const info = await call('app_info'), sub = relative(a.profile, info.dataFolder)
  assert(!isAbsolute(sub) && !sub.startsWith('..') && existsSync(join(info.dataFolder, 'app.db')), 'the app is not using the made-up profile')
  a.verified = true; a.page = page

  await call('app_settings_set', { change: { setupDone: true } })
  const vaultId = (await call('vault_add', { name: 'Personal', path: vault })).id
  await call('vault_open', { vaultId })
  const v = (command, data) => call(command, { vaultId, ...data })
  for (const folder of ['Design', 'Design/Typography', 'Research', 'Research/Reading']) await v('folder_add', { path: folder })
  for (const [folder, title] of OTHERS) {
    await v('clip_create', { title, folder, markdown: 'A small, boring format tends to outlive the clever one that replaced it.\n' })
  }
  await page.reload()
  await page.waitForSelector('#app .tab', { timeout: 90000 })
  await page.setViewportSize({ width: 1280, height: 800 })
  const recent = page.getByRole('region', { name: 'Recent clips' })
  await recent.waitFor()
  // The extension's own way in: the native host, which finds this copy of the app by the profile.
  const reply = a.host('clip.save', { requestId: randomUUID(), mode: 'article', capturedAt: new Date().toISOString(), vaultId, title: TITLE,
    url: 'https://orbitnotes.example/2026/night-skies', targetFolder: 'Research/Reading', tags: ['astronomy'], author: 'Mara Lindqvist', published: '2026-03-14', site: 'Orbit Notes', lang: 'en', dir: 'ltr', markdown: CLIP })
  const card = recent.getByRole('article', { name: TITLE })
  await card.waitFor({ timeout: 20000 })
  await card.getByRole('heading').click()
  const pictures = page.locator('.lib .prose img')
  await until(async () => await pictures.count() === 2 && await pictures.evaluateAll(all => all.every(el => el.complete && el.naturalWidth > 0)), 'both pictures on screen', 30000)
  await page.mouse.move(640, 795)
  mkdirSync(out, { recursive: true })
  writeFileSync(join(out, 'store-clip.png'), await page.screenshot())
  console.log(join(out, 'store-clip.png'), reply.filePath)
} catch (error) {
  console.error(error.stack || error)
  if (a.page) { mkdirSync(out, { recursive: true }); writeFileSync(join(out, 'store-clip-failed.png'), await a.page.screenshot().catch(() => Buffer.alloc(0))) }
  process.exitCode = 1
} finally {
  await browser?.close().catch(() => {})
  if (child && child.exitCode === null) { child.kill(); await new Promise(done => child.once('exit', done)) }   // only the copy started here
  if (!process.env.KEEP) await rm(a.root, { recursive: true, maxRetries: 25, retryDelay: 200 }).catch(error => console.error('left behind:', a.root, error.message))
}

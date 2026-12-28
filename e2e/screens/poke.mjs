// Runs a file's default export against the app that hold.mjs keeps open: (page, held) => ...
import { readFileSync, writeFileSync, mkdirSync, appendFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import { chromium } from 'playwright-core'
import { execFileSync } from 'node:child_process'
const held = JSON.parse(readFileSync('test_evidence/' + (process.env.CF_HOLD || 'hold') + '.json', 'utf8'))
const browser = await chromium.connectOverCDP('http://127.0.0.1:' + held.cdp)
const page = browser.contexts()[0].pages().find(p => /tauri\.localhost/.test(p.url()))
page.setDefaultTimeout(8000)
const errors = []
page.on('pageerror', e => errors.push(String(e)))
page.on('console', m => { if (m.type() === 'error') errors.push(m.text()) })
held.shot = async name => { mkdirSync('test_evidence/screens', { recursive: true }); const f = resolve('test_evidence/screens', name + '.png'); writeFileSync(f, await page.screenshot()); return f }
held.pick = (...paths) => appendFileSync(join(held.profile, 'probe-picks.txt'), paths.join('\n') + '\n')
held.call = (cmd, request = {}) => page.evaluate(([cmd, request]) => window.__TAURI_INTERNALS__.invoke(cmd, { request }).catch(e => ({ error: e })), [cmd, request])
held.host = (type, payload) => { const data = Buffer.from(JSON.stringify({ protocolVersion: 1, type, payload })), head = Buffer.alloc(4); head.writeUInt32LE(data.length)
  const out = execFileSync(resolve(process.env.CF_APP_DIR || 'target/debug', 'clipperfeed-native-host.exe'), { input: Buffer.concat([head, data]), env: { ...process.env, TEMP: held.env.TEMP, TMP: held.env.TEMP, CLIPPERFEED_PROFILE_DIR: held.profile, CF_PROBE_ROOT: held.profile }, windowsHide: true, timeout: 15000 })
  return JSON.parse(out.subarray(4)).payload }
try { await (await import(pathToFileURL(resolve(process.argv[2])) + '?' + Date.now())).default(page, held) }
catch (e) { console.error(String(e.stack || e).slice(0, 1500)); console.log(await held.shot('failed')) }
if (errors.length) console.log('ERRORS', errors)
await browser.close()

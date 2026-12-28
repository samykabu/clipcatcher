import assert from 'node:assert/strict'
import { spawn, execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { openSync, closeSync, mkdtempSync, mkdirSync, existsSync, readFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve, relative, isAbsolute, basename } from 'node:path'
import { createServer } from 'node:net'
import { setTimeout as sleep } from 'node:timers/promises'
import { chromium } from 'playwright-core'

export async function port() {
  const s = createServer().listen(0, '127.0.0.1')
  await once(s, 'listening')
  const p = s.address().port
  await new Promise(done => s.close(done))
  return p
}

export async function until(check, label, limit = 60000) {
  const end = Date.now() + limit
  do {
    const result = await check()
    if (result) return result
    await sleep(100)
  } while (Date.now() < end)
  throw Error('Timed out waiting for ' + label)
}

// CF_APP_DIR: a copy of the two programs, so a rebuild does not have to wait for running tests.
const programs = process.env.CF_APP_DIR || 'target/debug'
export const called = new Set()
export class Desktop {
  root = mkdtempSync(join(tmpdir(), 'CFProbe-'))
  profile = join(this.root, 'profile-' + basename(this.root))
  folder(name) {
    const path = join(this.root, name)
    mkdirSync(path, { recursive: true })
    return path
  }

  /**
   * Why a start failed, from the app's own log: only its fixed words and an error number, never another line.
   * Everything else in the log can name a path and is left out.
   */
  startReason() {
    const log = readFileSync(join(this.root, 'app.log'), 'utf8')
    const reason = [...log.matchAll(/^Start failed: ([a-z ]{1,60}(?: \(0x[0-9A-F]{8}\))?)\r?$/gm)].at(-1)?.[1]
    const site = [...log.matchAll(/panicked at .*?([\w-]+\.rs:\d+:\d+)/g)].at(-1)?.[1]
    return (reason ? ': ' + reason : '') + (site ? ' at ' + site : '')
  }

  // Longer than the app itself waits for an old browser, so the app's own reason comes first: 45 s for its lock,
  // and before an encryption 10 s and 60 s more until its folder can be deleted (migration.rs, clear_webview).
  async start(startupTimeout = 150000) {
    this.verified = false
    const p = await port()
    const profile = this.profile
    const temp = this.folder('temp')
    assert(isAbsolute(profile) && /^[a-zA-Z0-9-]{1,40}$/.test(basename(profile)))
    this.env = { ...process.env, TEMP: temp, TMP: temp, CLIPPERFEED_PROFILE_DIR: profile,
      CF_PROBE_ROOT: profile, CF_PROBE_PORT: String(this.feedPort || ''),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--disable-backgrounding-occluded-windows --disable-renderer-backgrounding --remote-debugging-port=' + p }
    // The main WebView gets the profile from Tauri. PDF printing needs its own browser.
    delete this.env.WEBVIEW2_USER_DATA_FOLDER
    const log = openSync(join(this.root, 'app.log'), 'a')
    const child = this.child = spawn(resolve(programs, 'clipperfeed-desktop.exe'), ['--probe'],
      { env: this.env, windowsHide: true, stdio: ['pipe', 'pipe', log] })
    closeSync(log)
    child.stdin.on('error', () => {})
    let output = ''
    child.stdout.on('data', data => { output += data })
    this.exit = once(child, 'exit')
    const endpoint = 'http://127.0.0.1:' + p
    await until(async () => {
      if (child.exitCode !== null) {
        const start = 'Desktop exited ' + child.exitCode + this.startReason()
        throw Object.assign(Error(start), { start })
      }
      if (!output.includes('probe ' + basename(profile)) || !existsSync(join(profile, 'EBWebView'))) return false
      return fetch(endpoint + '/json/version').then(r => r.ok, () => false)
    }, 'isolated WebView', startupTimeout).catch(error => {
      error.start ??= 'Desktop still running without a window' + this.startReason()
      throw error
    })
    this.browser = await chromium.connectOverCDP(endpoint)
    this.page = await until(() => this.browser.contexts()[0].pages().find(page =>
      /^https?:\/\/tauri\.localhost\//.test(page.url())), 'embedded window')
    await this.page.waitForFunction(() => !!window.__TAURI_INTERNALS__?.invoke)
    const info = await this.page.evaluate(() => window.__TAURI_INTERNALS__.invoke('app_info', { request: {} }))
    const sub = relative(profile, info.dataFolder)
    assert(!isAbsolute(sub) && !sub.startsWith('..') && existsSync(join(info.dataFolder, 'app.db')))
    this.verified = true
    called.add('app_info')
    await this.page.evaluate(async () => {
      const api = window.__TAURI_INTERNALS__
      window.probeEvents = []
      for (const event of ['session-changed','vault-data-changed','job-changed','waiting-clips','flush-now']) {
        await api.invoke('plugin:event|listen', { event, target: { kind: 'Any' },
          handler: api.transformCallback(e => window.probeEvents.push(e.event)) })
      }
    })
    return info
  }

  events() { return this.page.evaluate(() => window.probeEvents) }
  screenshot() { return this.page.screenshot() }
  async call(command, request = {}) {
    assert(this.verified)
    const result = await this.page.evaluate(async ([cmd, request]) => {
      try { return { value: await window.__TAURI_INTERNALS__.invoke(cmd, { request }) } }
      catch (e) { return { error: e.code || 'invalid_response', message: e.message } }
    }, [command, request])
    called.add(command)
    // The app's own words only. The request can hold a passphrase and is never part of this.
    if (result.error) throw Object.assign(Error(command + ' ' + result.error + (result.message ? ': ' + result.message : '')), { code: result.error })
    return result.value
  }

  host(type, payload) {
    assert(this.verified && this.env.CLIPPERFEED_PROFILE_DIR === this.profile)
    const data = Buffer.from(JSON.stringify({ protocolVersion: 1, type, payload }))
    const header = Buffer.alloc(4)
    header.writeUInt32LE(data.length)
    const log = openSync(join(this.root, 'host.log'), 'a')
    try {
      const out = execFileSync(resolve(programs, 'clipperfeed-native-host.exe'), {
        input: Buffer.concat([header, data]), env: this.env, stdio: ['pipe','pipe',log], windowsHide: true, timeout: 15000 })
      assert.equal(out.readUInt32LE(), out.length - 4)
      const reply = JSON.parse(out.subarray(4))
      if (type === 'status') {
        assert.equal(reply.type, 'hub.status')
        assert.equal(reply.payload.requestId, payload.requestId)
        return reply.payload
      }
      assert.equal(reply.type, 'clip.result', reply.type + ' ' + reply.payload?.error?.code)
      assert.equal(reply.payload.ok, true, String(reply.payload.error?.code))
      return reply.payload
    } finally { closeSync(log) }
  }

  async stop(kill = false) {
    this.verified = false
    if (!this.child) return
    const child = this.child
    if (kill) child.kill()
    else child.stdin.end('quit\n')
    const timer = setTimeout(() => child.kill(), 30000)
    const [code] = await this.exit
    clearTimeout(timer)
    await this.browser?.close()
    this.child = this.browser = null
    if (!kill) assert.equal(code, 0)
  }
  kill() { return this.stop(true) }
  async restart() { await this.stop(); return this.start() }
  async migration(command, request) {
    await this.call(command, request).catch(e => { if (e.code || !/closed|destroyed/.test(e.message)) throw e })
    await until(() => this.child.exitCode !== null, 'migration restart')
    assert.equal(this.child.exitCode, 75)
    // Exit can close the IPC channel before the caller receives its reply.
    called.add(command)
    await this.browser.close()
    return this.start()
  }
  async dispose() {
    try { await this.stop() }
    finally { await rm(this.root, { recursive: true, maxRetries: 25, retryDelay: 100 }) }
  }
}

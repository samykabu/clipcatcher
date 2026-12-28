import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdirSync, readFileSync, rmSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'

/** Holds the browser's lock file open like a WebView2 that does not end. Answers a function that lets go. */
async function hold(a) {
  mkdirSync(join(a.profile, 'EBWebView'), { recursive: true })
  // The real browser of the last run can still hold it for a moment.
  const script = "$ErrorActionPreference = 'Stop'; $end = (Get-Date).AddSeconds(90); while (!$f) { " +
    "try { $f = [IO.File]::Open($env:CF_LOCK, 'OpenOrCreate', 'ReadWrite', 'None') } catch { if ((Get-Date) -gt $end) { exit 1 }; Start-Sleep -Milliseconds 100 } }; " +
    "'held'; [void][Console]::In.ReadLine(); $f.Dispose()"
  const child = spawn('pwsh', ['-NoProfile', '-Command', script],
    { env: { ...process.env, CF_LOCK: join(a.profile, 'EBWebView', 'lockfile') }, windowsHide: true, stdio: ['pipe', 'pipe', 'inherit'] })
  const ended = once(child, 'exit')
  const [first] = await Promise.race([once(child.stdout, 'data'), ended.then(() => { throw Error('The lock could not be held') })])
  assert.match(String(first), /held/)
  return async () => { child.stdin.end('\n'); await ended }
}
const log = a => readFileSync(join(a.root, 'app.log'), 'utf8')

/** A browser of the last run that is slow to end is waited for; one that stays, and any other failed start, is explained. */
export async function oldBrowser(a) {
  // Something other than the browser: the place of the app's database is taken by a folder.
  mkdirSync(join(a.profile, 'app.db'), { recursive: true })
  await assert.rejects(a.start(), { start: 'Desktop exited 2: vault list' })
  assert.match(log(a), /^Start message not shown/m)
  rmSync(join(a.profile, 'app.db'), { recursive: true })

  let release = await hold(a)
  try {
    // Longer than the 15 seconds after which the app gave up before.
    let started = Date.now()
    const start = a.start()
    start.catch(() => {})
    await sleep(8000)
    // Started again meanwhile: that one hands over at once and the first goes on.
    const second = spawn(resolve(process.env.CF_APP_DIR || 'target/debug', 'clipperfeed-desktop.exe'), ['--probe'], { env: a.env, windowsHide: true, stdio: 'ignore' })
    const since = Date.now()
    const [code] = await once(second, 'exit')
    assert.equal(code, 0)
    const took = Date.now() - since
    assert(took < 8000, 'the second start took ' + took + ' ms')
    assert.equal(a.child.exitCode, null)
    await sleep(Math.max(0, 22000 - (Date.now() - started)))
    assert.equal(a.child.exitCode, null, 'still waiting after the old limit')
    await release()
    await start
    await a.stop()

    release = await hold(a)
    started = Date.now()
    await assert.rejects(a.start(), { start: 'Desktop exited 2: browser of the last run still open' })
    assert(Date.now() - started > 40000)
    assert.equal(log(a).match(/^Start message not shown/gm).length, 2)
  } finally { await release() }
  await a.start()
}

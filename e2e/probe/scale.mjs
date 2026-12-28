import { encrypted } from './life.mjs'
import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { tmpdir } from 'node:os'
import { randomUUID } from 'node:crypto'
import assert from 'node:assert/strict'

const run = promisify(execFile)

export async function scale(a) {
  const { v, unlock, vaultId } = await encrypted(a)
  await a.stop()
  const seed = await run(process.env.CF_PROBE_SEED, ['--ignored','--exact','encrypted_tests::seed_probe'], {
    encoding:'utf8', windowsHide:true, env:{ ...a.env, CF_PROBE_TEMP:tmpdir(), CF_PROBE_DATA:a.profile }
  })
  assert(seed.stdout.includes('1 passed'))
  await a.start()
  const start = performance.now()
  await unlock()
  const opened = performance.now()
  const page = await v('clips_page', { query:{} })
  const listed = performance.now()
  assert.equal(page.total, 5000)
  const query = { scope:{ kind:'all' } }
  assert.equal((await v('articles_page', { query })).total, 20000)
  const times = []
  const measure = async i => {
    const t = performance.now()
    const result = await v('search_page', { text:'sample ' + i })
    times.push(Math.round(performance.now()-t))
    if (times.at(-1) >= 100) console.log('Slow search', times.length, times.at(-1), 'ms')
    assert(result.articles >= 1 && result.clips >= 1)
  }
  await measure(4321)
  const t = performance.now()
  const saved = a.host('clip.save', { vaultId, requestId:randomUUID(), title:'Fresh', mode:'page', url:'https://example.test/fresh',
    capturedAt:new Date().toISOString(), markdown:'New capture' })
  const save = Math.round(performance.now()-t)
  const usage = async () => Number((await run('pwsh', ['-NoProfile','-Command',
    '(Get-Process -Id ' + a.child.pid + ').PrivateMemorySize64'], { windowsHide:true })).stdout) / 1048576
  console.log('Scale ms', { unlock: Math.round(opened-start), list: Math.round(listed-opened), firstSearch:times[0], save })
  const memory = []
  const afterSave = performance.now()
  assert.equal((await v('search_page', { text:'Fresh' })).items[0].id, saved.itemId)
  const refresh = Math.round(performance.now()-afterSave)
  times.push(refresh)
  console.log('Search immediately after capture ms', refresh)
  for (let round=0; round<3; round++) {
    for (let i=0; i<40; i++) {
      await measure(3100 + i)
      await v('clips_page', { query:{}, limit:30 })
    }
    memory.push(Math.round(await usage()))
  }
  times.sort((a,b) => a-b)
  const percentile = p => times[Math.ceil(times.length*p)-1]
  const p95 = percentile(.95)
  console.log('Search ms', { median:percentile(.5), p95, max:times.at(-1) }, 'hub private MiB', memory)
  assert(listed-opened < 1000 && save < 1000 && p95 < 100)
  // Catch a full-vault decryption blocking the first query even if p95 passes.
  assert(times.at(-1) < 1000)
}

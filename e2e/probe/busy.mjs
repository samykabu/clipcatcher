// Measures whether the real app stays usable while a made-up vault of about 5,000 files is encrypted
// and decrypted: reading a clip, listing, search, and saving a clip the way the browser extension does
// (native host and pipe), each timed while the job runs and while nothing runs.
//
// After the debug build of e2e/probe/run.ps1 (the app and the native host in target/debug):
//   node e2e/screens/try.mjs e2e/probe/busy.mjs
// CF_BUSY_FILES (default 5000) is the size of the vault, CF_BUSY_SAMPLES (default 25) the samples of each
// idle phase, CF_BUSY_OUT the file for every sample (default test_evidence/busy.json). The numbers are those of a debug build; what counts is busy against idle.
// Everything is made up and lives in the temp folder of the driver; the installed app is never touched.
import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { until } from './driver.mjs'

const FILES = Number(process.env.CF_BUSY_FILES || 5000)
const SAMPLES = Number(process.env.CF_BUSY_SAMPLES || 25)
const passphrase = 'copper violet spring parcel ocean'
const text = i => 'ordinary words '.repeat(60) + ' sample ' + i + ' عربي'

export default async function busy(a) {
  await a.start()
  await a.call('app_settings_set', { change: { setupDone: true } })
  const path = a.folder('Busy')
  const { id: vaultId } = await a.call('vault_add', { name: 'Busy', path })
  const v = (cmd, data) => a.call(cmd, { vaultId, ...data })
  await v('vault_open')
  // One clip made by the app is the pattern for the rest, which are written as files.
  const first = await v('clip_create', { title: 'Note 0', markdown: text(0) })
  const file = join(path, first.relativePath)
  const pattern = readFileSync(file, 'utf8')
  assert(pattern.includes(first.id) && pattern.includes('Note 0') && pattern.includes('sample 0 '))
  const ids = [first.id]
  for (let i = 1; i < FILES; i++) {
    const id = randomUUID()
    ids.push(id)
    writeFileSync(join(dirname(file), 'note-' + i + '.md'),
      pattern.replaceAll(first.id, id).replaceAll('Note 0', 'Note ' + i).replaceAll('sample 0 ', 'sample ' + i + ' '))
  }
  await a.restart()
  await until(async () => (await v('clips_page', { query: {} })).total === FILES, FILES + ' clips listed', 180000)
  assert((await v('clip_get', { id: ids.at(-1) })).markdown.includes('sample ' + (FILES - 1) + ' '))

  const rows = []
  let saves = 0
  const pick = () => Math.floor(Math.random() * FILES)
  const ops = {
    read: async () => { const i = pick(); return (await v('clip_get', { id: ids[i] })).markdown.includes('sample ' + i + ' ') },
    list: async () => (await v('clips_page', { query: {}, limit: 30 })).total >= FILES,
    search: async () => (await v('search_page', { text: 'sample ' + pick() })).clips >= 1,
    clip: async () => {
      const reply = a.host('clip.save', { vaultId, requestId: randomUUID(), mode: 'page', title: 'Fresh ' + ++saves,
        url: 'https://example.test/fresh/' + saves, capturedAt: new Date().toISOString(), markdown: 'New capture ' + saves })
      return reply.waiting ? 'waiting' : true
    },
  }
  /** One round of the four. `still` says whether the phase goes on; a sample counts when it began inside it. */
  const round = async (phase, still = () => true) => {
    for (const [name, op] of Object.entries(ops)) {
      if (!await still()) return false
      const t = performance.now()
      let result
      try { result = await op() } catch (error) {
        const reply = name === 'clip' && error.message.match(/^(?:error )?[a-z_]+\b/)?.[0]
        result = 'failed ' + (reply || error.code || error.name)
      }
      rows.push({ phase, op: name, ms: Math.round(performance.now() - t), result })
    }
    return true
  }
  const idle = async phase => { for (let i = 0; i < SAMPLES; i++) await round(phase) }
  const job = async () => (await v('encryption_status')).job
  const running = async () => (await job())?.phase === 'running'
  const note = (...words) => console.log(new Date().toISOString().slice(11, 19), ...words)
  const retry = async status => {
    const { kind, failed } = status.lastResult
    const { items } = await v('migration_files', { outcome: 'failed', limit: 200 })
    note(kind, 'failed', failed, 'first reason', items[0]?.reason)
    assert(items.length && items.every(item => item.reason === 'in_use'), 'unexpected conversion failure')
    await v('migration_retry', { paths: items.map(item => item.path) })
  }
  /** Waits for the end of a job. One that something stopped is noted (the hub's own words only) and resumed. */
  const settled = async kind => {
    let stops = 0
    await until(async () => {
      const status = await v('encryption_status')
      if (!status.job && status.lastResult?.failed) {
        assert(++stops <= 3, 'files still held during encryption')
        await retry(status)
        return false
      }
      if (status.job?.phase === 'paused') {
        note(kind, 'paused at', status.job.done, 'of', status.job.total, 'because', JSON.stringify(status.job.error))
        stops++
        await v('job_resume', { jobId: status.job.id }).catch(error => note('resume refused', error.code))
        return false
      }
      return !status.job && status.lastResult?.kind === kind
    }, kind + ' finished', 1800000)
    return stops
  }

  try {
  await idle('idle, plain')

  // Encrypt. The app restarts, the unlock converts the database, then the files are converted in the background.
  const { recoveryKey } = await v('encryption_setup', { passphrase })
  await v('recovery_key_confirm', { recoveryKey })
  await v('encrypt_check')
  note('will encrypt', (await v('encrypt_plan', { group: 'will_encrypt' })).total)
  await until(async () => {
    try {
      await a.migration('encrypt_start', { vaultId, include: [] })
      return true
    } catch (error) {
      if (error.code !== 'vault_busy') throw error
      note('encrypt_start busy, waiting for the library')
    }
  }, 'encryption started', 180000)
  const current = { kind: 'passphrase', passphrase }
  let t = performance.now()
  await v('vault_unlock', { with: current })
  note('unlock after the restart ms', Math.round(performance.now() - t))
  t = performance.now()
  const began = await job()
  note('encrypt job', began?.phase, began?.done, 'of', began?.total)
  let rounds = 0
  while (await round('encrypting', running)) rounds++
  const stopped = await settled('encrypt')
  const encrypted = (await v('encryption_status')).lastResult
  note('encrypt took s', Math.round((performance.now() - t) / 1000), 'rounds', rounds, 'converted', encrypted.converted, 'failed', encrypted.failed, 'stopped and resumed', stopped)
  await v('migration_dismiss')
  await until(async () => (await v('clip_get', { id: ids[1] })).encrypted, 'index reflects the encrypted files', 60000)

  await idle('idle, encrypted')

  // Decrypt. The job runs in the background; when every file is done the app restarts twice.
  t = performance.now()
  // The library may still be reading the vault after the last save: asked again until it is free.
  let asked = 0
  const started = await until(() => v('decrypt_start', { current }).catch(error => {
    if (error.code !== 'vault_busy') throw error
    asked++
  }), 'decryption started', 120000)
  if (asked) note('decrypt_start was refused as busy', asked, 'times')
  note('decrypt job', started.phase, started.total)
  rounds = 0
  const alive = async () => a.child.exitCode === null && await running().catch(() => false)
  // A job that something stopped is noted (the hub's own words only) and resumed, like a person would.
  let stops = 0
  const end = Date.now() + 1800000
  while (a.child.exitCode === null) {
    assert(Date.now() < end, 'the decryption did not end')
    while (await round('decrypting', alive)) rounds++
    const status = a.child.exitCode === null && await v('encryption_status').catch(() => null)
    if (status && !status.job && status.lastResult?.failed) {
      assert(++stops <= 3, 'files still held during decryption')
      await retry(status)
    }
    if (status?.job?.phase === 'paused') {
      stops++
      note('decrypt paused at', status.job.done, 'of', status.job.total, 'because', JSON.stringify(status.job.error))
      await v('job_resume', { jobId: status.job.id }).catch(error => note('resume refused', error.code))
    }
    await sleep(200)
  }
  note('decrypt took s', Math.round((performance.now() - t) / 1000), 'rounds', rounds, 'stopped and resumed', stops)
  assert.equal(a.child.exitCode, 75)
  await a.browser.close()
  await a.start()
  // A save during a turn can leave a new encrypted clip for the restart scan.
  // Allow the job to convert those arrivals before the final plain restart.
  for (let attempt = 0; (await a.call('session_get')).state === 'locked'; attempt++) {
    assert(attempt < 3, 'decryption did not settle after the last captures')
    await a.migration('vault_unlock', { vaultId, with: current })
  }
  await until(async () => (await a.call('session_get')).state === 'open', 'plain vault open', 60000)
  await sleep(2000)
  assert.equal((await v('clip_get', { id: ids[1] })).encrypted, false)

  await idle('idle, plain again')
  await until(async () => (await v('clips_page', { query: {} })).total === FILES + saves, 'all captures survived')
  note('verified', FILES + saves, 'clips after decryption')
  assert(rows.every(row => row.result === true || row.result === 'waiting'), 'unexpected operation result')
  } finally { table() }

  function table() {
  // The table: median and worst of each, and what did not answer as it should.
  const phases = [...new Set(rows.map(row => row.phase))]
  const lines = ['| phase | operation | samples | median ms | worst ms | not as expected |', '|---|---|---|---|---|---|']
  const summary = []
  for (const phase of phases) {
    for (const op of Object.keys(ops)) {
      const found = rows.filter(row => row.phase === phase && row.op === op)
      const ms = found.map(row => row.ms).sort((x, y) => x - y)
      const odd = found.filter(row => row.result !== true).map(row => row.result)
      const counted = Object.entries(Object.groupBy(odd, word => String(word))).map(([word, list]) => list.length + ' ' + word).join(', ')
      const line = { phase, op, samples: ms.length, median: ms[Math.ceil(ms.length / 2) - 1] ?? null, worst: ms.at(-1) ?? null, odd: counted }
      summary.push(line)
      lines.push('| ' + [phase, op, line.samples, line.median ?? '-', line.worst ?? '-', counted || '-'].join(' | ') + ' |')
    }
  }
  console.log(lines.join('\n'))
  const out = resolve(process.env.CF_BUSY_OUT || 'test_evidence/busy.json')
  mkdirSync(dirname(out), { recursive: true })
  writeFileSync(out, JSON.stringify({ files: FILES, summary, rows }, null, 1))
  console.log('written', out)
  }
}

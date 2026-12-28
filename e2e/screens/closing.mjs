// The last write before the vault closes, on the real app: a write that is slow, one that fails late,
// one that does not come in time, and a migration that must not restart over unwritten work.
//   CF_APP_DIR=test_evidence/bin node e2e/screens/try.mjs e2e/screens/closing.mjs <name>
// The writes are made slow or failing through the probe's own doors (`probe-slow.txt`, `probe-fail.txt`),
// which only a debug build started as a probe has.
import assert from 'node:assert/strict'
import { rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { arm, PASSPHRASE, seed, shot, unlock, until, world } from './kit.mjs'

const NEXT = 'cactus grass autumn river orchard'
const step = async (name, label, run) => { try { return await run() } catch (error) { console.error(name + ' did not get past: ' + label); throw error } }

/** A canvas with one card, and what a test needs to move the card and to read where the vault has it. */
async function board(a, v, name) {
  const note = await v('clip_create', { title: 'On the board', markdown: 'A card.\n' })
  const made = await v('canvas_create', { name, clipIds: [note.id] })
  const card = made.nodes.find(node => node.type === 'clip')
  return {
    x: card.x,
    place: async () => (await v('canvas_get', { id: made.id })).nodes.find(node => node.id === card.id).x,
    /** One step to the right, and away from the canvas: the change waits in the window's queue. */
    async move() {
      const page = a.page
      await page.locator('#left').getByText(name, { exact: true }).click()
      await page.locator(`.cv .cn[data-n="${card.id}"]`).waitFor()
      await page.locator(`.cv .cn[data-n="${card.id}"]`).focus()
      await page.keyboard.press('Alt+ArrowRight')
      await page.locator('#work .tab', { hasText: 'Home' }).first().click()
    },
  }
}
const doors = a => {
  const slow = join(a.profile, 'probe-slow.txt'), fail = join(a.profile, 'probe-fail.txt')
  return {
    slow: ms => ms ? writeFileSync(slow, 'canvas_save ' + ms + '\n') : rmSync(slow, { force: true }),
    fail: on => on ? writeFileSync(fail, 'canvas_save\n') : rmSync(fail, { force: true }),
  }
}
const thawed = page => until(() => page.evaluate(() => document.body.inert === false), 'the window taking input again', 15000)

/**
 * A final write that takes longer than the app waits for a window that says nothing. The window says at
 * once that it heard, so the app waits for the write itself: Quit and Lock happen after it, with the change
 * in the vault. A write that fails late, or does not come at all in time, keeps the app open.
 */
export async function slowWrite(a) {
  await world(a)
  const { v, vaultId } = await seed(a, { clips: false })
  let page = a.page
  page.setDefaultTimeout(30000)
  await page.setViewportSize({ width: 1280, height: 800 })
  const at = (label, run) => step('slowWrite', label, run)
  const door = doors(a)
  const canvas = await board(a, v, 'Slow to write')
  const held = () => page.getByRole('dialog', { name: 'Changes could not be saved' })
  try { await steps() } finally { door.slow(0); door.fail(false) }
  async function steps() {
  await at('Quit waits for a slow write, and the change is in the vault', async () => {
    door.slow(6000)
    await canvas.move()
    await a.call('app_quit')
    await sleep(3500)
    assert.equal(a.child.exitCode, null, 'the app is still there while the window writes')
    await until(() => a.child.exitCode !== null, 'the app quitting', 40000)
    assert.equal(a.child.exitCode, 0)
    await a.browser?.close().catch(() => {})
    a.child = a.browser = null
    door.slow(0)
    await a.start()
    await arm(a)
    page = a.page
    page.setDefaultTimeout(30000)
    await unlock(a)
    assert.equal(await canvas.place(), canvas.x + 12, 'the move was written before the app quit')
  })
  await at('Lock waits for a slow write, and the change is in the vault', async () => {
    door.slow(6000)
    await canvas.move()
    const started = Date.now()
    assert.equal((await v('vault_lock')).state, 'locked')
    assert(Date.now() - started >= 3500, 'the lock waited for the write')
    door.slow(0)
    await unlock(a)
    assert.equal(await canvas.place(), canvas.x + 24, 'the move was written before the vault locked')
  })
  await at('a write that fails late keeps the app open', async () => {
    door.slow(6000)
    door.fail(true)
    await canvas.move()
    await a.call('app_quit')
    await held().waitFor({ timeout: 40000 })
    assert.equal(a.child.exitCode, null, 'the app is still running')
    await thawed(page)
    assert.equal(await canvas.place(), canvas.x + 24, 'nothing was written')
    await shot(a, 'closing-slow-failed')
    await held().getByRole('button', { name: 'Stay' }).click()
    await held().waitFor({ state: 'detached' })
  })
  await at('a write that does not come in time keeps the app open', async () => {
    // Longer than the app waits for a window that is still writing (30 s).
    door.slow(50000)
    const started = Date.now()
    await a.call('app_quit')
    await held().waitFor({ timeout: 44000 })
    const waited = Date.now() - started
    assert(waited >= 25000 && waited < 44000, 'held at the end of the wait, after ' + waited + ' ms')
    assert.equal(a.child.exitCode, null, 'the app is still running')
    await thawed(page)
    assert.equal(await canvas.place(), canvas.x + 24)
    assert.equal((await a.call('session_get')).state, 'open')
  })
  // Unwritten work is still in the window: the test ends the app without asking it.
  await a.kill()
  }
}

/**
 * Encryption, the confirmation of a new key and the end of a decryption restart the app. With a change
 * that cannot be written, none of them goes on: the vault stays as it is, the app stays, the answer says
 * why, and the same step works once the change is in the vault.
 */
export async function migrationUnsaved(a) {
  await world(a)
  const { v, vaultId } = await seed(a, { plain: true, clips: false })
  let page = a.page
  page.setDefaultTimeout(30000)
  await page.setViewportSize({ width: 1280, height: 800 })
  const at = (label, run) => step('migrationUnsaved', label, run)
  const door = doors(a)
  const canvas = await board(a, v, 'Before the restart')
  const refusal = async call => { try { await call } catch (error) { return error } assert.fail('the step went on over unwritten work') }
  const finished = kind => until(async () => (await v('jobs_list')).some(job => job.kind === kind && job.phase === 'done'), kind + ' finished')
  const stays = async () => {
    await sleep(3000)
    assert.equal(a.child.exitCode, null, 'the app did not restart')
    await thawed(page)
  }
  const restarted = async passphrase => { await arm(a); page = a.page; page.setDefaultTimeout(30000); if (passphrase) await unlock(a, passphrase) }
  try { await steps() } finally { door.fail(false) }
  async function steps() {
  await at('encryption does not start over unwritten work', async () => {
    const { recoveryKey } = await v('encryption_setup', { passphrase: PASSPHRASE })
    await v('recovery_key_confirm', { recoveryKey })
    door.fail(true)
    await canvas.move()
    const error = await refusal(v('encrypt_start', { include: [] }))
    assert.equal(error.code, 'vault_busy')
    assert.match(error.message, /could not be saved/)
    await stays()
    assert.equal((await a.call('session_get')).vault.encryption, 'none', 'the vault is as it was')
    assert.equal(await canvas.place(), canvas.x)
    await shot(a, 'closing-migration-refused')
    door.fail(false)
    await a.migration('encrypt_start', { vaultId, include: [] })
    await restarted(PASSPHRASE)
    await finished('encrypt')
    await v('migration_dismiss')
    assert.equal(await canvas.place(), canvas.x + 12, 'the move was written before the restart')
  })
  await at('a new key is not put in place over unwritten work', async () => {
    await v('rekey_start', { current: { kind: 'passphrase', passphrase: PASSPHRASE }, next: NEXT })
    const recoveryKey = (await v('encryption_status')).lastResult.recoveryKey
    door.fail(true)
    await canvas.move()
    const error = await refusal(v('recovery_key_confirm', { recoveryKey }))
    assert.equal(error.code, 'vault_busy')
    assert.match(error.message, /could not be saved/)
    await stays()
    assert.equal((await a.call('session_get')).state, 'open')
    door.fail(false)
    await a.migration('recovery_key_confirm', { vaultId, recoveryKey })
    await restarted(NEXT)
    await finished('rekey')
    await v('migration_dismiss')
    assert.equal(await canvas.place(), canvas.x + 24)
  })
  await at('a decryption does not end over unwritten work', async () => {
    door.fail(true)
    await canvas.move()
    const job = await v('decrypt_start', { current: { kind: 'passphrase', passphrase: NEXT } })
    const paused = await until(async () => (await v('jobs_list')).find(j => j.id === job.id && j.phase === 'paused'), 'the decryption pausing')
    assert.equal(paused.error?.code, 'vault_busy')
    assert.match(paused.error.message, /could not be saved/)
    await stays()
    assert.equal((await a.call('session_get')).state, 'open')
    door.fail(false)
    await a.migration('job_resume', { jobId: job.id })
    await a.migration('vault_unlock', { vaultId, with: { kind: 'passphrase', passphrase: NEXT } })
    await restarted()
    await page.waitForSelector('#app .tab', { timeout: 90000 })
    assert.equal((await a.call('session_get')).vault.encryption, 'none')
    assert.equal(await canvas.place(), canvas.x + 36)
  })
  }
}

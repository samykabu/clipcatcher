// For working on scenarios by hand: keeps one real app open until test_evidence/<name>.stop appears (name: CF_HOLD, default "hold").
//   node e2e/screens/hold.mjs &      then      node e2e/screens/poke.mjs <file.mjs>
import { existsSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { setTimeout as sleep } from 'node:timers/promises'
import { Desktop } from '../probe/driver.mjs'
import { finish, seed, world } from './kit.mjs'
mkdirSync('test_evidence', { recursive: true })
const name = process.env.CF_HOLD || 'hold', stop = 'test_evidence/' + name + '.stop', note = 'test_evidence/' + name + '.json'
rmSync(stop, { force: true })
const a = new Desktop()
try {
  await world(a)
  if (process.env.CF_SEED) await seed(a, { plain: process.env.CF_SEED === 'plain' })
  const cdp = /--remote-debugging-port=(\d+)/.exec(a.env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS)[1]
  writeFileSync(note, JSON.stringify({ cdp, root: a.root, profile: a.profile, feedPort: a.feedPort, env: { TEMP: a.env.TEMP } }))
  console.log('holding', a.root)
  while (!existsSync(stop)) await sleep(500)
} finally { await finish(a); await a.dispose().catch(e => console.error(e.message)); rmSync(note, { force: true }) }

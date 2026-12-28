import { Desktop } from '../probe/driver.mjs'
import { finish, shot } from './kit.mjs'
import * as library from './library.mjs'
import * as reading from './reading.mjs'
import * as vaults from './vaults.mjs'
import * as polish from './polish.mjs'
import * as closing from './closing.mjs'
import { protectedFolders } from './protected.mjs'
import { quality } from './quality.mjs'

const scenarios = { quality, protectedFolders, ...vaults, ...reading, ...library, ...polish, ...closing }
const queue = process.argv.slice(2)
if (!queue.length) queue.push(...Object.keys(scenarios))
for (const name of queue) if (!Object.hasOwn(scenarios, name)) throw Error('Unknown scenario ' + name)

// A closed window frees its lane while Windows releases the temporary cache files.
const cleanup = []
async function worker() {
  while (queue.length) {
    const name = queue.shift()
    const a = new Desktop()
    console.time(name)
    try {
      await scenarios[name](a)
      if (a.problems.length) {
        for (const issue of new Set(a.problems)) console.error(name, issue.split(':')[0], issue.match(/ERR_[A-Z_]+|\b[45]\d\d\b|\w+Error/)?.[0] || 'browser error')
        throw Error('Browser errors')
      }
    } catch (error) {
      process.exitCode = 1
      // Assertion messages and Playwright logs can contain clip text or credentials.
      const site = error.stack?.match(/(?:vaults|library|quality|reading|closing|kit|driver|protected|polish)\.mjs:\d+:\d+/g)?.join(' ')
      console.error(name, error.name, site || 'see failure screenshot', error.start || '')
      if (a.page) await shot(a, 'failed-' + name).catch(() => {})
    } finally {
      await finish(a).catch(() => { process.exitCode = 1 })
      await a.stop().catch(() => { process.exitCode = 1; console.error(name, 'shutdown failed') })
      cleanup.push(a.dispose().catch(() => { process.exitCode = 1; console.error(name, 'cleanup failed') }))
      console.timeEnd(name)
    }
  }
}
await Promise.all(Array.from({ length: Math.min(queue.length, 4) }, worker))
await Promise.all(cleanup)

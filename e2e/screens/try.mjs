// Runs scenarios by hand: node e2e/screens/try.mjs <file.mjs> [name of an export, default "default"]   (KEEP=1 keeps the temp folder)
import { pathToFileURL } from 'node:url'
import { resolve } from 'node:path'
import { Desktop } from '../probe/driver.mjs'
import { finish, shot } from './kit.mjs'
const a = new Desktop()
try {
  const mod = await import(pathToFileURL(resolve(process.argv[2])))
  await mod[process.argv[3] || 'default'](a)
  if (a.problems?.length) { console.log('PROBLEMS', a.problems); process.exitCode = 1 }
  console.log('done')
} catch (e) { console.error(e.stack || e); if (a.page) try { console.log(await shot(a, 'failed-' + (process.argv[3] || process.argv[2].replace(/^.*[\\/]|\.mjs$/g, '')))) } catch {} ; process.exitCode = 1 }
finally { await finish(a); if (process.env.KEEP) { console.log('root', a.root); await a.stop().catch(() => {}) } else await a.dispose().catch(e => console.error('dispose', e.message)) }

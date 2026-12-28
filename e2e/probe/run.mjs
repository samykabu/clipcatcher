import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { Desktop, called } from './driver.mjs'
import { life } from './life.mjs'
import { migration, library, plugins, pdf } from './features.mjs'
import { oldBrowser } from './start.mjs'
import { scale } from './scale.mjs'
const checks = { life, migration, library, plugins, pdf, oldBrowser, scale }
const selected = process.argv.slice(2)
const run = async name => {
  const a = new Desktop()
  console.log('Starting', name)
  try {
    await checks[name](a)
    console.log('Passed', name)
  } catch (e) {
    console.error(name, e.stack || e.code, e.start || '')
    throw e
  } finally { await a.dispose() }
}
const wanted = selected.length ? selected : Object.keys(checks)
// Scale measures how fast the app answers, so nothing else may run beside it.
const results = [
  ...await Promise.allSettled(wanted.filter(name => name !== 'scale').map(run)),
  ...await Promise.allSettled(wanted.filter(name => name === 'scale').map(run)),
]
for (const r of results) if (r.status === 'rejected') {
  process.exitCode = 1
}
const map = readFileSync('apps/desktop/src/api/contract/commands.ts','utf8')
const names = [...map.matchAll(/^  (\w+): Cmd</gm)].map(m => m[1])
console.log('Called', called.size, 'of', names.length)
if (!selected.length && !process.exitCode) {
  // These launch other apps, open native dialogs or access browser registration. update_check asks GitHub.
  assert.deepEqual(names.filter(name => !called.has(name)), [
    'app_open_address','app_reveal_data_folder','app_pick_folder','app_pick_file','browser_connections',
    'update_check','browser_connect','browser_disconnect','vault_reveal','folder_reveal',
    'clip_show_in_folder','trash_reveal','pdf_show','agent_client_setup'
  ])
}

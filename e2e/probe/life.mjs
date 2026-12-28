import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { join } from 'node:path'
import { copyFileSync, readFileSync, readdirSync } from 'node:fs'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { port, until } from './driver.mjs'

export const passphrase = 'copper violet spring parcel ocean'
const marker = () => 'probe' + randomUUID().replaceAll('-', '')
const [title, body, tag, feed, search] = Array.from({ length: 5 }, marker)
const patterns = [title, body, tag, feed, search].flatMap(s => ['utf8','utf16le'].map(e => Buffer.from(s,e)))

export function scan(root, live = false) {
  let files = 0
  function walk(dir) {
    for (const item of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, item.name)
      if (item.isDirectory()) walk(path)
      if (!item.isFile()) continue
      let data
      try { data = readFileSync(path) } catch (e) {
        if (live && ['EBUSY','EPERM','ENOENT'].includes(e.code)) continue
        throw e
      }
      files++
      if (patterns.some(p => data.includes(p))) throw Error('Plain marker in ' + path.replaceAll(title, '[title]'))
    }
  }
  walk(root)
  assert(files > 5)
  console.log('Scanned', files, 'files')
}

// WebView2 can retain handles briefly after the hub exits, even on normal close.
function scanClosed(root) {
  return until(() => {
    try { scan(root); return true } catch (e) {
      if (!['EBUSY','EPERM','ENOENT'].includes(e.code)) throw e
    }
  }, 'WebView release')
}

export async function encrypted(a) {
  const info = await a.start()
  assert.equal(info.setupDone, false)
  assert.equal((await a.call('session_get')).state, 'none')
  assert.equal((await a.call('vaults_list')).length, 0)
  assert((await a.screenshot()).length > 100)
  assert.equal((await a.call('app_settings_get')).updateCheck, true)
  // Updates: a copy with its own profile folder never checks or installs by itself, and a fresh profile has no news.
  const update = await a.call('update_state')
  assert.equal(update.phase, 'idle')
  assert.notEqual(update.mode, 'on')
  assert.equal(update.checkedAt, null)
  for (const cmd of ['update_download', 'update_install']) await assert.rejects(a.call(cmd, cmd === 'update_install' ? { unsaved: 'ask' } : {}))
  assert.equal((await a.call('update_cancel')).phase, 'idle')
  assert.equal((await a.call('update_later')).phase, 'idle')
  assert.equal((await a.call('whats_new')).since, null)
  await a.call('whats_new_seen')
  await a.call('app_settings_set', { change: { setupDone: true } })
  await a.call('passphrase_check', { passphrase })
  const { vault, recoveryKey } = await a.call('vault_create', { name:'Probe', path:a.folder('notes'), passphrase })
  const vaultId = vault.id
  const v = (cmd, data) => a.call(cmd, { vaultId, ...data })
  const current = { kind:'recovery', recoveryKey }
  await v('recovery_key_confirm', { recoveryKey })
  assert.equal((await v('vault_open')).state, 'locked')
  const unlock = async () => assert.equal((await v('vault_unlock', { with:current })).state, 'open')
  await unlock()
  return { v, vaultId, current, unlock }
}

export async function life(a) {
  const server = feedServer()
  await once(server, 'listening')
  a.feedPort = server.address().port
  try { await lifecycle(a) } finally { server.close() }
}

async function lifecycle(a) {
  const { v, vaultId, current, unlock } = await encrypted(a)
  const capture = () => a.host('clip.save', { vaultId, requestId:randomUUID(), mode:'page', title,
    url:'https://example.test/' + randomUUID(), capturedAt:new Date().toISOString(), markdown:body, tags:[tag] })
  const { itemId:id } = capture()
  assert(id)
  const doc = await v('clip_get', { id })
  assert(doc.encrypted && doc.markdown.includes(body))
  assert.deepEqual(await v('clip_pictures_get', { id, expectedRevision:doc.revision }),
    { kept:0, failed:0, left:0, revision:doc.revision })
  const edit = { id, expectedRevision:doc.revision, markdown:body + ' edited', properties:{ tags:[tag] } }
  await v('clip_save', edit)
  await assert.rejects(v('clip_save', edit), { code:'conflict' })
  await v('draft_keep', { id, markdown:body })
  await v('draft_drop', { id })
  await v('folder_add', { path:'Archive' })
  const ids = [id]
  assert.deepEqual((await v('clips_move_to', { ids, folder:'Archive' })).moved, ids)
  const deletion = await v('clips_remove', { ids })
  assert.equal((await v('clips_remove_undo', deletion.undo)).restored, 1)
  assert((await v('clip_get', { id })).markdown.includes('edited'))
  assert.equal((await v('search_page', { text:body })).total, 1)
  assert.equal((await v('search_page', { text:search })).total, 0)
  await v('lock_settings_get')
  assert.equal((await v('device_unlock_set', { enabled:false })).deviceUnlock, false)
  await v('hello_set', { enabled:false })
  await v('lock_settings_set', { change:{ lockAfterMinutes:15 } })
  await v('encryption_status')
  await v('recovery_key_new', { current })
  await v('recovery_key_cancel')
  await v('passphrase_change', { current, next:'cactus grass autumn river orchard' })
  await feeds(a, v)
  const mcp = await agent(a, vaultId, v)
  const beforeWaiting = (await v('clips_page', { query:{} })).total
  scan(a.root, true)
  const saved = [...await v('search_save', { text:'gone', scope:'clips' }), ...await v('search_save', { text:search, scope:'everything' })]
  await v('search_delete', { id:saved.find(s => s.text === 'gone').id })
  assert.equal(await a.call('flush_done'), null)
  assert.deepEqual(await a.call('flush_state', { token:1 }), { closing:false })
  const flushes = async () => (await a.events()).filter(event => event === 'flush-now').length
  const beforeLock = await flushes()
  assert.equal((await v('vault_lock')).state, 'locked')
  assert(await flushes() > beforeLock)
  assert(Array.isArray(await a.call('plugins_list', {})))
  assert.equal((await a.call('catalog_status')).state, 'not_configured')
  await assert.rejects(v('plugins_list'), { code:'vault_locked' })
  await assert.rejects(v('clips_page', { query:{} }), { code:'vault_locked' })
  await assert.rejects(v('searches_list'), { code:'vault_locked' })
  await assert.rejects(v('contributions'), { code:'vault_locked' })
  await mcp('locked')
  const inbox = join(a.root,'notes','.clipperfeed','inbox')
  for (let i=0; i<2; i++) {
    const known = readdirSync(inbox)
    assert.equal(capture().waiting, true)
    const file = readdirSync(inbox).find(f => !known.includes(f))
    copyFileSync(join(inbox,file), join(inbox,randomUUID()+'.age'))
  }
  assert((await a.events()).includes('session-changed'))
  scan(a.root, true)
  await a.stop()
  await scanClosed(a.root)
  await a.start()
  assert.equal((await a.call('session_get')).state, 'locked')
  await unlock()
  assert.deepEqual((await v('searches_list')).map(s => s.text), [search])
  await until(async () => (await v('clips_page', { query:{} })).total >= beforeWaiting + 2, 'waiting clips')
  const unknown = (await v('waiting_clips')).filter(x => x.state === 'unknown_origin')
  assert.equal(unknown.length,2)
  const requestId = unknown[0].requestId
  assert.equal((await v('waiting_clip_get', { requestId })).markdown, body)
  await v('waiting_clip_discard', { requestId })
  assert.equal((await v('waiting_clip_accept', { requestId:unknown[1].requestId })).state,'filed')
  await a.kill()
  await scanClosed(a.root)
  await a.start()
  await unlock()
  assert((await v('clip_get', { id })).markdown.includes(body))
  // Quit as the window asks for it (its "Try again" after a Quit that was held): the app writes and ends by itself.
  await a.call('app_quit')
  await until(() => a.child.exitCode !== null, 'quit through the window')
  await a.stop()
  await scanClosed(a.root)
}

function feedServer() {
  return createServer((req, res) => {
    if (req.url === '/page') {
      res.setHeader('Content-Type','text/html')
      return res.end('<html><title>Local page</title><body><p>Example page text.</p></body></html>')
    }
    res.setHeader('Content-Type','application/rss+xml')
    res.end('<rss version="2.0"><channel><title>' + feed + '</title><link>https://example.test/</link><description>local</description>' +
      [1,2].map(i => '<item><guid>local' + i + '</guid><title>Item ' + i + '</title><link>https://example.test/' + i + '</link><description>' + body + '</description></item>').join('') +
      '</channel></rss>')
  }).listen(0, '127.0.0.1')
}

async function feeds(a, v) {
  const url = 'http://127.0.0.1:' + a.feedPort + '/feed'
  await v('feed_find', { url })
  await v('clip_from_address', { url:url.replace('/feed','/page') })
  const sub = await v('feed_follow', { url, title:feed })
  await v('feeds_list')
  await v('feeds_counts')
  await v('feed_change', { id:sub.id, change:{ suggestFirst:true } })
  await v('feeds_check', { ids:[sub.id] })
  const scope = { kind:'all' }, query = { scope }
  const items = await until(async () => {
    const page = await v('articles_page', { query })
    return page.total === 2 && page.items
  }, 'RSS articles')
  await v('articles_groups', { query, by:'feed' })
  const id = items[0].id
  await v('article_get', { id })
  await v('article_flag', { id, flag:'starred', on:true })
  await v('articles_mark', { ids:[id], read:true })
  const marks = await v('articles_mark_all', { scope })
  await v('articles_mark_undo', marks.undo)
  const copy = await v('article_clip', { id })
  await v('article_clip_undo', copy.undo)
  await v('home_overview')
  await v('home_plan', { minutes:15 })
  await v('home_skip', { articleId:id })
  const removed = await v('feed_unfollow', { id:sub.id })
  await v('feed_unfollow_undo', removed.undo)
}

async function agent(a, vaultId, v) {
  await a.call('agents_get')
  const p = await port()
  const access = await a.call('agents_set', { enabled:true, port:p })
  assert(access.running)
  const acts = ['read_clips','search']
  const scopes = (path, protection) => [{ vaultId, mode:'only', memory:false, folders:[{ path, protection }] }]
  const archiveScope = scopes('Archive','normal')
  const { key, secret } = await a.call('agent_key_add', { name:'Test', acts, vaults:[vaultId], scopes:archiveScope })
  const id = key.id
  await a.call('agent_key_change', { id, acts })
  const privateTitle = 'Private note'
  async function request(expected = title) {
    const response = await fetch('http://127.0.0.1:' + p + '/mcp', {
      method:'POST', headers:{ Authorization:'Bearer ' + secret, Accept:'application/json, text/event-stream', 'Content-Type':'application/json' },
      body:JSON.stringify({ jsonrpc:'2.0', id:1, method:'tools/call', params:{ name:'list_clips', arguments:{} } })
    })
    if (expected === 'revoked') return assert.equal(response.status,401)
    assert.equal(response.status,200)
    const data = await response.text()
    const { result } = JSON.parse(data.replace(/^data: /, ''))
    const page = JSON.parse(result.content[0].text)
    assert.equal(data.includes(title), expected === title, 'MCP clip visibility')
    assert.equal(data.includes(privateTitle), expected === privateTitle, 'MCP private clip visibility')
    if (expected === 'locked') {
      assert(result.isError)
      return assert.equal(page.code, 'vault_locked')
    }
    assert(!result.isError)
    const titles = expected === 'hidden' ? [] : [expected]
    assert.equal(page.total, titles.length)
    assert.deepEqual(page.items.map(item => item.title), titles)
  }
  await request()
  const removed = await a.call('agent_key_remove', { id })
  await request('revoked')
  await a.call('agent_key_remove_undo', removed.undo)
  await request()

  // The job journal records filenames. Keep the marker in the content of this clip.
  const path = 'Private'
  await v('folder_add', { path })
  await v('clip_create', { folder:path, title:privateTitle, markdown:body })
  await a.call('agent_key_change', { id, scopes:scopes(path,'normal') })
  await request(privateTitle)
  const folder = (cmd, data) => v(cmd, { path, ...data })
  const finish = job => until(async () => {
    const active = (await v('jobs_list')).find(j => j.id === job.id)
    if (active?.error) throw Error(job.kind + ' failed')
    return !active || active.phase === 'done'
  }, job.kind)
  const check = await folder('folder_protect_check')
  assert.deepEqual(check.blockers, [])
  assert.equal(check.clips, 1)
  const setup = () => folder('folder_protect_setup', { password:'orchid valley anchor winter pencil', hello:false })
  const cancelled = await setup()
  await folder('folder_protect_cancel')
  await assert.rejects(folder('folder_protect_start', cancelled), { code:'conflict' })
  const current = { kind:'recovery', ...await setup() }
  await finish(await folder('folder_protect_start', { recoveryKey:current.recoveryKey }))
  assert.equal((await folder('folder_protection_status')).state, 'open')
  assert.equal((await folder('folder_job_files', { group:'converted' })).total, 1)
  // Protection ends the old grant. Sharing the open folder requires a new explicit choice.
  await request('hidden')
  await a.call('agent_key_change', { id, scopes:scopes(path,'open') })
  await request(privateTitle)
  assert.equal((await folder('folder_hello_set', { enabled:false })).hello, false)
  await folder('folder_password_change', { current, next:'raven stone tide maple lantern' })
  await folder('folder_recovery_new', { current })
  await folder('folder_recovery_cancel')
  const replacement = await folder('folder_recovery_new', { current })
  await folder('folder_recovery_confirm', replacement)
  await folder('folder_lock')
  assert.equal((await folder('folder_protection_status')).state, 'locked')
  await request('hidden')
  await assert.rejects(folder('folder_unlock', { with:current }), { code:'wrong_secret' })
  const next = { kind:'recovery', ...replacement }
  await folder('folder_unlock', { with:next })
  await request(privateTitle)
  await finish(await folder('folder_unprotect_start', { current:next }))
  const restored = (await v('folders_tree')).folders.find(f => f.path === path)
  assert.equal(restored.protection, undefined)
  assert.equal(restored.clips, 1)
  await a.call('agent_key_change', { id, scopes:archiveScope })
  await request()
  return request
}

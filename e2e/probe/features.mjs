import assert from 'node:assert/strict'
import { join, resolve } from 'node:path'
import { readFileSync, writeFileSync } from 'node:fs'
import { until } from './driver.mjs'
import { encrypted, passphrase } from './life.mjs'

export async function migration(a) {
  await a.start()
  const path = a.folder('Existing')
  writeFileSync(join(path,'Journal.md'),'Outside note')
  await a.call('vault_scan', { path })
  const { id:vaultId } = await a.call('vault_add', { name:'Existing', path })
  const v = (cmd, data) => a.call(cmd, { vaultId, ...data })
  await v('vault_open')
  const [otherNote] = await v('other_notes')
  await v('other_note_get', { id:otherNote.id })
  await v('vault_rename', { name:'Renamed' })
  const doc = await v('clip_create', { title:'Original', markdown:'Original bytes عربي' })
  const file = join(path, doc.relativePath)
  const original = readFileSync(file)
  const { recoveryKey } = await v('encryption_setup', { passphrase })
  await v('recovery_key_confirm', { recoveryKey })
  await v('encrypt_check')
  assert.equal((await v('encrypt_plan', { group:'will_encrypt' })).total, 1)
  await a.migration('encrypt_start', { vaultId, include:[] })
  let current = { kind:'recovery', recoveryKey }
  await v('vault_unlock', { with:current })
  const finished = async kind => until(async () => {
    const job = (await v('jobs_list')).find(j => j.kind === kind)
    if (job?.error) throw Error(kind + ' job failed')
    return job?.phase === 'done'
  }, kind)
  await finished('encrypt')
  assert.equal((await v('migration_files', { outcome:'converted' })).total, 1)
  for (const cmd of ['job_pause','job_resume','job_cancel']) {
    await assert.rejects(a.call(cmd, { jobId:'missing' }), { code:'not_found' })
  }
  await assert.rejects(v('migration_retry', { paths:[doc.relativePath] }), { code:'conflict' })
  await v('migration_dismiss')
  const replacement = 'river tiger window parcel meadow'
  await assert.rejects(v('rekey_start', { current:{ kind:'passphrase', passphrase }, next:passphrase }), { code:'weak_passphrase' })
  await v('rekey_start', { current, next:replacement })
  const next = (await v('encryption_status')).lastResult.recoveryKey
  assert(next && next !== recoveryKey)
  await a.migration('recovery_key_confirm', { vaultId, recoveryKey:next })
  await assert.rejects(v('vault_unlock', { with:{ kind:'passphrase', passphrase } }), { code:'wrong_secret' })
  current = { kind:'passphrase', passphrase:replacement }
  await v('vault_unlock', { with:current })
  await finished('rekey')
  await v('migration_dismiss')
  const folder = a.folder('export')
  const job = await v('export_plain_start', { folder })
  await finished(job.kind)
  assert(original.equals(readFileSync(join(folder, doc.relativePath))))
  await v('migration_dismiss')
  await a.migration('decrypt_start', { vaultId, current })
  await a.migration('vault_unlock', { vaultId, with:current })
  assert(original.equals(readFileSync(file)))
  const other = await a.call('vault_create', { name:'Other', path:a.folder('Other') })
  await a.call('vault_open', { vaultId:other.vault.id })
  await assert.rejects(v('clips_page', { query:{} }), { code:'vault_changed' })
  const removed = await v('vault_remove')
  await a.call('vault_remove_undo', removed.undo)
}

export async function library(a) {
  const { v } = await encrypted(a)
  // Wait for the window's initial save so it cannot overwrite the probe's edit.
  const layout = await until(async () => (await v('layout_get')).layout, 'initial layout')
  layout.left.w += 12
  await v('layout_set', { layout })
  assert.deepEqual(await v('layout_get'), { layout })
  const opml = { path:join(a.root,'feeds.opml') }
  await v('opml_export', opml)
  await v('opml_preview', opml)
  await v('opml_import', opml)
  const { id } = await v('clip_create', { title:'Example', markdown:'A -> B' })
  const ids = [id]
  await v('folder_add', { path:'Notes' })
  await v('folder_add', { path:'Outer' })
  await v('folder_move', { path:'Notes', parent:'Outer' })
  await v('folder_rename', { path:'Outer/Notes', name:'Archive' })
  await v('folder_set_default', { path:'Outer' })
  await v('folder_delete', { path:'Outer/Archive' })
  await v('folders_tree')
  await v('clip_progress_set', { id, progress:40 })
  await v('clip_suggestion_dismiss', { id })
  await v('clips_mark', { ids, read:true })
  const cat = await v('category_add', { name:'Projects' })
  await v('categories_list')
  await v('clips_set_category', { ids, categoryId:cat.id })
  await v('category_rename', { id:cat.id, name:'Plans' })
  await v('category_delete', { id:cat.id })
  await v('clips_groups', { query:{}, by:'folder' })
  await v('tags_list')
  await v('other_notes')
  await v('clip_titles', { text:'Ex' })
  await v('clip_links', { id })
  assert.equal((await v('clip_by_title', { title:'Example' })).id, id)
  await v('search_words')
  await v('switcher_find', { text:'Ex' })
  const canvas = await v('canvas_create', { name:'Board', clipIds:ids })
  await v('canvases_list')
  await v('canvas_get', { id:canvas.id })
  await v('canvas_save', { canvas, expectedRevision:canvas.revision })
  await v('canvas_rename', { id:canvas.id, name:'Updated' })
  await v('canvas_delete', { id:canvas.id })
  const view = { kind:'clips', name:'Cards', layout:'cards', status:'all', sort:'new', group:'none', flag:null, tag:null, hide:[], pictures:true }
  const first = await v('view_save', { view })
  const second = await v('view_save', { view:{ ...view, name:'Another' } })
  const rows = await v('views_list', { kind:'clips' })
  assert(rows.some(x => x.id === first.id))
  await v('views_order', { kind:'clips', ids:rows.map(x => x.id).reverse() })
  await v('view_delete', { id:second.id })
  for (const cmd of ['learning_clear','learning_reset']) await v('learning_undo', (await v(cmd)).undo)
  const data = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII='
  const { target } = await v('clip_picture_add', { id, name:'image.png', data })
  const path = join(a.root,'copy.png')
  await v('clip_picture_save_copy', { id, target, path })
  assert(readFileSync(path).equals(Buffer.from(data,'base64')))
}

export async function plugins(a) {
  const { v } = await encrypted(a)
  const { id } = await v('clip_create', { title:'Graph', markdown:'A -> B' })
  const folder = resolve('plugins/diagrams/dist')
  const { pluginId, capabilities } = JSON.parse(readFileSync(join(folder,'manifest.json')))
  await a.call('plugin_add_folder', { folder })
  const plugin = (cmd, data) => v(cmd, { pluginId, ...data })
  await plugin('plugin_get')
  await plugin('plugin_allow', { capabilities, hosts:[], keep:'always' })
  await a.call('plugin_set_enabled', { pluginId, enabled:true })
  await v('plugins_list')
  await v('contributions')
  await a.call('contribution_pin', { pluginId, place:'editorToolbar', command:'make-diagram', pinned:true })
  await plugin('plugin_settings_set', { values:{} })
  await plugin('plugin_options_remember', { values:null })
  const args = { theme:'light', options:{} }
  const preview = await plugin('plugin_preview', { ...args, previewId:'diagram', input:{ kind:'selection', text:'A -> B', block:'', direction:'ltr' } })
  assert.equal(preview.kind,'drawn')
  const result = await plugin('plugin_run', { ...args, command:'save-svg', input:{ kind:'clips', ids:[id] }, runId:'save' })
  assert.equal(result.kind,'file')
  await a.call('plugin_file_save', { fileId:result.fileId, path:join(a.root,'diagram.svg') })
  await a.call('plugin_run_cancel', { runId:'save' })
  await plugin('plugin_take_back')
  const removed = await a.call('plugin_delete', { pluginId })
  await a.call('plugin_delete_undo', removed.undo)
  assert.equal((await a.call('catalog_status')).state, 'not_configured')
  for (const cmd of ['catalog_refresh','catalog_page','catalog_entry','catalog_install','plugin_update_check','plugin_update']) {
    await assert.rejects(a.call(cmd, { pluginId }), { code:'catalog_unavailable' })
  }
}

export async function pdf(a) {
  const { v } = await encrypted(a)
  const { pluginId, capabilities } = JSON.parse(readFileSync('plugins/clip-to-pdf/dist/manifest.json'))
  await v('plugin_allow', { pluginId, capabilities, hosts:[], keep:'always' })
  await a.call('plugin_set_enabled', { pluginId, enabled:true })
  const { id } = await v('clip_create', { title:'Printed', markdown:'Example text' })
  const folder = a.folder('output')
  await v('vault_settings_get')
  await v('vault_settings_set', { change:{ exportFolder:folder } })
  const plan = await v('pdf_plan', { source:{ kind:'clips', ids:[id] } })
  assert(plan.plainWarning)
  const order = { title:'Sample', clipIds:[id], look:plan.look, folder, fileName:'sample.pdf', existing:'ask' }
  assert((await v('pdf_pages', { ...order, clipId:id })).pages > 0)
  const { job } = await v('pdf_make', order)
  assert(job)
  await until(async () => {
    const status = await v('pdf_job')
    if (status.error || status.phase === 'failed') throw Error('PDF failed ' + status.error?.code)
    return status.phase === 'done'
  }, 'PDF')
  assert.equal(readFileSync(join(folder,order.fileName)).subarray(0,5).toString(), '%PDF-')
  const done = () => until(async () => (await v('pdf_job')).phase === 'done', 'PDF again')
  // Replace is for the file the question was about; without its token both are kept.
  const exists = await v('pdf_make', order)
  assert.equal(exists.kind, 'fileExists')
  const kept = await v('pdf_make', { ...order, existing:'replace' })
  assert.equal(kept.job.fileName, exists.freeName)
  await done()
  const replaced = await v('pdf_make', { ...order, existing:'replace', replaceToken:exists.replaceToken })
  assert.equal(replaced.job.fileName, order.fileName)
  await done()
  const again = await v('pdf_again', { jobId:replaced.job.id })
  const stopped = await v('pdf_stop', { jobId:again.id })
  assert(['cancelled','done'].includes(stopped.phase))
}

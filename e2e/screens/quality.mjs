// Clip quality: three made-up article pages are clipped with the browser extension's own code, sent through the
// native host into the real app, and what the app shows is compared with the page (e2e/quality/pages/*/expect.json),
// in light and dark. Pictures of page and clip go to test_evidence/quality/ to be looked at side by side.
import assert from 'node:assert/strict'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { chromium } from 'playwright-core'
import { extract } from '../quality/extract.mjs'
import { seed, until, world } from './kit.mjs'

const out = resolve('test_evidence/quality')
const flat = text => text.replace(/\s+/g, ' ').trim()

/** What the reading view shows, read from the page the way a person would see it. */
const facts = () => {
  const prose = document.querySelector('.prose')
  const text = el => el.innerText.replace(/\s+/g, ' ').trim()
  return {
    title: text(document.querySelector('.clip-head h1, .peek h1, .content h1') ?? document.body).slice(0, 300),
    lang: prose.closest("[lang]")?.lang, dir: getComputedStyle(prose).direction,
    headings: [...prose.querySelectorAll('h1,h2,h3,h4,h5,h6')].map(h => ({ level: Number(h.tagName[1]), text: text(h) })),
    code: [...prose.querySelectorAll('pre')].map(pre => ({ text: (pre.querySelector('code') ?? pre).textContent.replace(/\n$/, ''), dir: getComputedStyle(pre).direction,
      label: text(pre.closest('.code, .codeblock, figure, div') ?? pre).slice(0, 40) })),
    tables: [...prose.querySelectorAll('table')].map(table => ({ rows: table.rows.length, columns: table.rows[0]?.cells.length ?? 0,
      cells: [...table.rows].map(row => [...row.cells].map(cell => text(cell))), align: [...(table.rows[1] ?? table.rows[0]).cells].map(cell => getComputedStyle(cell).textAlign) })),
    pictures: [...prose.querySelectorAll('img')].map(img => ({ src: decodeURIComponent(img.currentSrc || img.src), alt: img.alt, drawn: img.naturalWidth > 0 && img.clientWidth > 0,
      caption: text(img.closest('figure')?.querySelector('figcaption') ?? document.createElement('i')) })),
    pictureLinks: [...prose.querySelectorAll('.pic-link, a.picture, .picture-link')].map(text),
    quotes: [...prose.querySelectorAll('blockquote')].map(text),
    struck: [...prose.querySelectorAll('del, s')].map(text),
    rules: prose.querySelectorAll('hr').length,
    lists: [...prose.querySelectorAll('li')].map(li => {
      let depth = 1
      for (let p = li.parentElement.closest('li'); p; p = p.parentElement.closest('li')) depth++
      return { ordered: li.parentElement.tagName === 'OL', depth, text: text(li) }
    }),
    overflow: [...prose.querySelectorAll('*')].filter(el => el.scrollWidth > el.clientWidth + 2 && !['PRE', 'CODE', 'TABLE'].includes(el.tagName) && !el.closest('pre, table, .table-wrap')).map(el => el.tagName + ':' + text(el).slice(0, 40)).slice(0, 5),
    wide: document.documentElement.scrollWidth > document.documentElement.clientWidth + 2,
    text: text(prose),
  }
}

async function onePage(a, edge, name, vaultId, v, findings) {
  const page = a.page, expect = JSON.parse(readFileSync(resolve('e2e/quality/pages', name, 'expect.json'), 'utf8'))
  const url = a.web.base + '/q/' + name + '/index.html'
  const original = await edge.newPage({ viewport: { width: 1180, height: 900 } })
  await original.goto(url, { waitUntil: 'load' })
  writeFileSync(resolve(out, name + '-page.png'), await original.screenshot({ fullPage: true }))
  await original.close()
  const clip = await extract(edge, url, { vaultId, mode: 'article', targetFolder: 'Quality' })
  const reply = a.host('clip.save', clip.payload)
  const id = reply.itemId
  const doc = await v('clip_get', { id })
  assert(doc.encrypted, name + ': the clip is encrypted on disk')
  const found = await v('clips_page', { query: { search: expect.byline } })
  assert(found.items.some(item => item.id === id), name + ': searchable by author')
  writeFileSync(resolve(out, name + '.md'), doc.markdown)
  // Open it the way a person does: the quick switcher, by its title.
  await page.keyboard.press('Control+o')
  await page.getByRole('dialog').getByRole('combobox').or(page.getByRole('dialog').getByRole('textbox')).first().fill(expect.title.slice(0, 40))
  await page.getByRole('option', { name: new RegExp(expect.title.slice(0, 20).replace(/[.*+?^${}()|[\]\\]/g, '\\$&')) }).first().click()
  await page.locator('.prose').waitFor()
  for (const img of await page.locator('.prose img').all()) {
    await img.scrollIntoViewIfNeeded()
    await img.evaluate(el => el.decode())
  }
  await page.locator('.lib .doc').evaluate(el => { el.scrollTop = 0 })
  const seen = await page.evaluate(facts)
  const note = (what, ok, detail = '') => { findings.push({ page: name, what, ok: !!ok, detail: ok ? '' : String(detail).slice(0, 300) }) }

  for (const key of ['author', 'published', 'site', 'lang', 'dir'])
    note('property ' + key, doc.properties[key] === (key === 'author' ? expect.byline : expect[key]), doc.properties[key])
  note('reading language', seen.lang === expect.lang, seen.lang)
  note('title', flat(seen.title).includes(flat(expect.title)), seen.title)
  note('title shown once', seen.headings.filter(h => flat(h.text) === flat(expect.title)).length === 0, 'the first heading repeats the title')
  if (expect.dir) note('reading direction ' + expect.dir, seen.dir === expect.dir, seen.dir)
  note('headings in order', JSON.stringify(seen.headings.map(h => flat(h.text))) === JSON.stringify(expect.headings.map(h => flat(h.text))), JSON.stringify(seen.headings.map(h => h.text)))
  const depth = list => list.map((h, i) => i ? Math.sign(h.level - list[i - 1].level) : 0).join('')
  note('heading levels keep their shape', depth(seen.headings) === depth(expect.headings), depth(seen.headings) + ' vs ' + depth(expect.headings))
  note('code blocks: ' + expect.codeBlocks.length, seen.code.length === expect.codeBlocks.length, seen.code.length)
  expect.codeBlocks.forEach((block, i) => {
    note('code ' + (i + 1) + ' text exact', seen.code[i]?.text === block.text, JSON.stringify(seen.code[i]?.text ?? '').slice(0, 200))
    note('code ' + (i + 1) + ' left to right', seen.code[i]?.dir === 'ltr', seen.code[i]?.dir)
    if (block.language) note('code ' + (i + 1) + ' language "' + block.language + '" shown', (seen.code[i]?.label ?? '').toLowerCase().includes(block.language.toLowerCase()), seen.code[i]?.label)
  })
  note('tables: ' + expect.tables.length, seen.tables.length === expect.tables.length, seen.tables.length)
  expect.tables.forEach((table, i) => { const got = seen.tables[i]
    note('table ' + (i + 1) + ' is ' + table.rows + ' by ' + table.columns, got?.rows === table.rows && got?.columns === table.columns, got && got.rows + ' by ' + got.columns)
    if (table.header) note('table ' + (i + 1) + ' header', JSON.stringify(got?.cells[0].map(flat)) === JSON.stringify(table.header.map(flat)), JSON.stringify(got?.cells[0]))
    for (const cell of table.cells ?? []) note('table ' + (i + 1) + ' cell ' + cell.row + ',' + cell.column, flat(got?.cells[cell.row]?.[cell.column] ?? '') === flat(cell.text), got?.cells[cell.row]?.[cell.column])
    for (const column of table.rightAligned ?? []) note('table ' + (i + 1) + ' column ' + column + ' right-aligned', ['right', 'end'].includes(got?.align[column]), got?.align[column]) })
  for (const picture of expect.pictures) { const got = seen.pictures.find(p => p.alt === picture.alt)
    note('picture ' + picture.file + ' drawn', got?.drawn, got ? 'in the page but not drawn' : 'not in the page; pictures: ' + seen.pictures.map(p => p.src.split('/').pop()).join(', '))
    if (picture.caption) note('picture ' + picture.file + ' caption', seen.text.includes(flat(picture.caption)), 'caption missing') }
  note('pictures in the page order', (() => { const want = expect.pictures.map(p => p.file), got = seen.pictures.map(p => expect.pictures.find(e => e.alt === p.alt)?.file); return JSON.stringify(got) === JSON.stringify(want) })(), '')
  for (const junk of expect.junkPictures ?? []) note('no junk picture ' + junk, !seen.pictures.some(p => p.src.endsWith('/' + junk)), '')
  note('list items in order with nesting', seen.lists.length === expect.lists.length && expect.lists.every(({ ordered, depth, text }, i) =>
    seen.lists[i].ordered === ordered && seen.lists[i].depth === depth && seen.lists[i].text.startsWith(flat(text))), JSON.stringify(seen.lists))
  for (const quote of expect.quotes ?? []) note('quote kept', seen.quotes.some(q => q.includes(flat(typeof quote === 'string' ? quote : quote.text).slice(0, 60))), JSON.stringify(seen.quotes).slice(0, 200))
  for (const sentence of expect.mustContain) note('has: ' + sentence.slice(0, 50), seen.text.includes(flat(sentence)), 'missing')
  for (const junk of expect.mustNotContain) note('does not have: ' + junk.slice(0, 50), !seen.text.includes(flat(junk)), 'present')
  if (expect.strikethrough?.length) note('strikethrough kept', expect.strikethrough.every(s => seen.struck.some(x => x.includes(flat(s)))), JSON.stringify(seen.struck))
  if (expect.horizontalRules) note('divider kept', seen.rules >= expect.horizontalRules, seen.rules)
  note('nothing spills out of the column', !seen.overflow.length && !seen.wide, JSON.stringify(seen.overflow))

  const columns = [`<img src="${name}-page.png" alt="Original">`]
  for (const theme of ['light', 'dark']) {
    await a.call('app_settings_set', { change: { theme } })
    await page.evaluate(theme => { document.documentElement.dataset.theme = theme }, theme)
    await page.waitForTimeout(300)
    const scroller = () => { for (let at = document.querySelector(".prose"); at; at = at.parentElement) { if (/auto|scroll/.test(getComputedStyle(at).overflowY) && at.scrollHeight > at.clientHeight + 4) return at } return document.scrollingElement }
    const size = await page.evaluate("(() => { const el = (" + scroller + ")(); return { scroll: el.scrollHeight, client: el.clientHeight } })()")
    const frames = []
    for (let top = 0, n = 0; top < size.scroll && n < 24; top += size.client - 40, n++) {
      await page.evaluate("(" + scroller + ")().scrollTop = " + top)
      await page.waitForTimeout(150)
      const file = `${name}-clip-${theme}-${String(n + 1).padStart(2, "0")}.png`
      writeFileSync(resolve(out, file), await page.screenshot())
      frames.push(`<img src="${file}" alt="${theme} view ${n + 1}">`)
      if (top + size.client >= size.scroll) break
    }
    columns.push(frames.join(''))
    // Contrast of the reading text in this theme, measured on what is drawn.
    const low = await page.evaluate(() => {
      const lum = c => { const [r, g, b] = c.match(/[\d.]+/g).slice(0, 3).map(Number).map(v => v / 255).map(v => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4); return 0.2126 * r + 0.7152 * g + 0.0722 * b }
      const back = el => { for (let at = el; at; at = at.parentElement) { const c = getComputedStyle(at).backgroundColor; if (c && !/rgba\(0, 0, 0, 0\)|transparent/.test(c)) return c } return 'rgb(255,255,255)' }
      const bad = []
      for (const el of document.querySelectorAll('.prose p, .prose li, .prose td, .prose th, .prose h2, .prose h3, .prose h4, .prose blockquote, .prose pre, .prose figcaption, .prose a, .prose code')) {
        if (!el.innerText.trim()) continue
        const a = lum(getComputedStyle(el).color), b = lum(back(el)), ratio = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05)
        if (ratio < 4.5) bad.push(el.tagName + ' ' + ratio.toFixed(2) + ' ' + el.innerText.trim().slice(0, 30))
      }
      return bad.slice(0, 6)
    })
    note('readable contrast in ' + theme, !low.length, low.join(' | '))
  }
  await page.keyboard.press('Control+w')
  return `<h2>${name}</h2><section>${columns.map(html => '<div>' + html + '</div>').join('')}</section>`
}

export async function quality(a) {
  mkdirSync(out, { recursive: true })
  await world(a)
  const { vaultId, v } = await seed(a, { clips: false })
  const status = a.host('status', { requestId: 'meta-quality' })
  assert(status.features.includes('pageMetadata'))
  assert(!a.host('status', { requestId: 'older' }).features.includes('pageMetadata'))
  const edge = await chromium.launch({ channel: 'msedge', headless: true, args: ['--proxy-server=direct://'] })
  const findings = []
  const comparisons = []
  try {
    for (const name of ['engineering', 'magazine', 'arabic']) comparisons.push(await onePage(a, edge, name, vaultId, v, findings))
  }
  finally { await edge.close(); await a.call('app_settings_set', { change: { theme: 'system' } }).catch(() => {}) }
  writeFileSync(resolve(out, 'findings.json'), JSON.stringify(findings, null, 1))
  const lost = findings.filter(f => !f.ok)
  console.log('Clip quality:', findings.length - lost.length, 'of', findings.length, 'checks hold')
  writeFileSync(resolve(out, 'index.html'), `<!doctype html><meta charset="utf-8"><title>Clip comparisons</title>
    <style>body{font:16px system-ui}section{display:grid;grid-template-columns:repeat(3,1fr);gap:10px}img{width:100%}</style>
    <h1>Original, light clip and dark clip</h1>${comparisons.join('')}`)
  assert.equal(lost.length, 0, 'see test_evidence/quality/findings.json')
}
export default quality

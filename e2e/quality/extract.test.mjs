// Clips the three sample pages with the extension's own code and holds the result against expect.json.
// Run: node --test e2e/quality/extract.test.mjs
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { after, before, test } from 'node:test'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'
import { extract, serve } from './extract.mjs'
import { facts, plain } from './markdown-facts.mjs'

const pages = join(dirname(fileURLToPath(import.meta.url)), 'pages')
const one = (text) => text.replace(/\s+/g, ' ').trim()
const short = (text) => (text.length > 60 ? text.slice(0, 57) + '…' : text)

// ───────────────────────────────── knownLoss ─────────────────────────────────
// What the extension's extraction really loses on these pages today. Each entry is a check that
// FAILS; it stays in the run, marked "knownLoss", and is listed again at the end with the evidence.
// A check listed here that starts to pass fails the run, so this list cannot go stale.
// Nothing here weakens an expectation: fix the extension, then delete the line.
const KNOWN_LOSS = { engineering: {}, magazine: {}, arabic: {} }
// ──────────────────────────────────────────────────────────────────────────────

let server, browser
const losses = []
before(async () => {
  server = await serve(pages)
  browser = await chromium.launch({ channel: 'msedge', headless: true })
})
after(async () => {
  await browser?.close()
  await server?.close()
  if (!losses.length) return
  console.log('\nknownLoss: what the extension loses (' + losses.length + ')')
  for (const { page, id, why, evidence } of losses) console.log(`  [${page}] ${id}\n      why: ${why}\n      saw: ${evidence}`)
})

/** Links of the Markdown as { label, url }. */
const links = (markdown) => Array.from(markdown.matchAll(/(?<!!)\[((?:\\.|!\[(?:\\.|[^\]\\])*\]\([^()\s]*\)|[^\]\\])*)\]\(([^()\s]+)/g),
  (match) => ({ label: plain(match[1]), url: match[2] }))

/** Every check of one page: [id, function that throws when the clip does not have it]. */
function checks(expect, { payload, sent, frames }, pageUrl) {
  const markdown = payload.markdown, found = facts(markdown), list = []
  const check = (id, run) => list.push([id, run])
  const has = (text) => found.text.includes(one(text))

  check('payload: the clip.save fields, one message, within the size limits', () => {
    const allowed = ['requestId', 'vaultId', 'mode', 'url', 'capturedAt', 'markdown', 'title', 'tags', 'category', 'targetFolder', 'author', 'published', 'site', 'lang', 'dir']
    assert.deepEqual(Object.keys(payload).filter((key) => !allowed.includes(key)), [])
    assert.equal(payload.mode, 'article')
    assert.equal(payload.url, pageUrl)
    assert.match(payload.capturedAt, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}[+-]\d\d:\d\d$/)
    assert.deepEqual(payload.tags, [])
    assert.equal(sent.length, 1)
    assert.deepEqual(sent[0], { protocolVersion: 1, type: 'clip.save', payload })
    assert.equal(frames[0].readUInt32LE(), frames[0].length - 4)
    assert.deepEqual(JSON.parse(frames[0].subarray(4)), sent[0])
    assert(frames[0].length - 4 <= 2 * 1024 * 1024 && Buffer.byteLength(markdown) <= 1024 * 1024)
  })
  check('title', () => assert.equal(payload.title, expect.title))
  for (const key of ['author', 'published', 'site', 'lang', 'dir'])
    check('metadata: ' + key, () => assert.equal(payload[key], key === 'author' ? expect.byline : expect[key]))
  if (expect.byline) {
    check('byline: the author is in the clip', () => assert(Object.values(payload).some((value) => typeof value === 'string' &&
      value !== markdown && value.includes(expect.byline)) || found.text.slice(0, 600).includes(expect.byline),
    `"${expect.byline}" is in no payload field and not near the top of the Markdown`))
  }
  if (expect.dir === 'rtl') {
    check('direction: the payload says the page is ' + expect.lang + ' / rtl', () =>
      assert(Object.keys(payload).some((key) => /lang|dir/i.test(key)), 'no lang or dir field; fields: ' + Object.keys(payload).join(', ')))
  }
  check('text: no replacement or direction-control characters', () => assert.doesNotMatch(markdown, /[\ufffd\u200e\u200f\u202a-\u202e\u2066-\u2069]/))

  check('headings: texts and levels in order', () => assert.deepEqual(found.headings, expect.headings))
  check('headings: number per level', () => {
    const counts = {}
    for (const { level } of found.headings) counts['h' + level] = (counts['h' + level] ?? 0) + 1
    assert.deepEqual(counts, expect.headingCounts)
  })

  check(`code: ${expect.codeBlocks.length} blocks`, () => assert.equal(found.codeBlocks.length, expect.codeBlocks.length))
  expect.codeBlocks.forEach((block, index) => {
    const name = `code ${index + 1} (${block.language || 'no language'})`
    check(name + ': text exact', () => assert.equal(found.codeBlocks[index]?.text, block.text))
    check(name + (block.language ? ': language kept' : ': no language made up'), () => assert.equal(found.codeBlocks[index]?.language, block.language))
  })

  expect.tables.forEach((table, index) => {
    const name = `table ${index + 1}`, got = found.tables[index]
    check(`${name}: a table of ${table.rows} rows × ${table.columns} columns`, () => {
      assert(got, `the Markdown has ${found.tables.length} tables`)
      assert.deepEqual([got.rows.length, got.columns], [table.rows, table.columns])
      assert(got.rows.every((row) => row.length === table.columns))
    })
    if (table.header) check(name + ': header row', () => assert.deepEqual(got?.rows[0], table.header))
    for (const cell of table.cells) {
      check(`${name}: cell [${cell.row}][${cell.column}] is "${short(cell.text)}"`, () => assert.equal(got?.rows[cell.row]?.[cell.column], cell.text))
      check(`${name}: text of cell "${short(cell.text)}" is in the clip`, () => assert(has(cell.text)))
    }
    if (table.rightAligned) {
      check(name + ': number columns right-aligned', () => assert.deepEqual(table.rightAligned.map((column) => got?.align[column]), table.rightAligned.map(() => 'right')))
    }
    if (table.caption) check(name + ': caption text is in the clip', () => assert(has(table.caption)))
  })

  const fits = (picture, file) => (picture.acceptable ?? [picture.file]).includes(file)
  for (const picture of expect.pictures) {
    const name = 'picture ' + picture.file, got = found.pictures.find(({ file }) => fits(picture, file))
    check(name + ': present', () => {
      assert(got, 'pictures in the clip: ' + (found.pictures.map(({ file }) => file).join(', ') || 'none'))
      assert.equal(got.url, new URL(got.file, pageUrl).href)
      if (got.file.endsWith('.svg')) assert(got.png, 'diagram embedded as a PNG')
    })
    check(name + ': alt text', () => assert.equal(got?.alt, picture.alt))
    if (picture.caption) check(name + ': caption', () => assert.equal(got?.caption, picture.caption))
    if (picture.linkTo) check(name + ': links to ' + picture.linkTo, () => assert.equal(got?.linkTo, picture.linkTo))
    if (picture.inlineAfter) {
      check(name + ': inline in its sentence', () => {
        assert.equal(got?.alone, false)
        assert(markdown.includes(picture.inlineAfter + ' !['))
      })
    }
  }
  check('pictures: in the order of the page', () => {
    const order = found.pictures.map(({ file }) => expect.pictures.findIndex((picture) => fits(picture, file))).filter((index) => index >= 0)
    assert.deepEqual(order, [...order].sort((a, b) => a - b))
    assert.equal(new Set(order).size, order.length, 'a picture is in the clip twice')
  })
  check('pictures: none from outside the article', () =>
    assert.deepEqual(found.pictures.map(({ file }) => file).filter((file) => !expect.pictures.some((picture) => fits(picture, file))), []))

  expect.quotes.forEach((quote, index) => {
    const name = `quote ${index + 1}${quote.kind ? ' ' + quote.kind : ''} "${short(quote.text)}"`
    check(name + `: quoted at depth ${quote.depth}`, () => {
      const got = found.quotes.find(({ text }) => text === quote.text)
      assert(got, 'quoted paragraphs: ' + JSON.stringify(found.quotes.map(({ text }) => short(text))))
      assert.equal(got.depth, quote.depth)
    })
    if (quote.attribution) check(name + ': attribution', () => assert(found.quotes.some(({ text }) => text === quote.attribution), `"${quote.attribution}" is not in a quote` + (has(quote.attribution) ? '' : ', nor anywhere in the clip')))
  })

  if (expect.lists.length) {
    check('lists: items in order, numbered or not', () => assert.deepEqual(found.lists.map(({ ordered, text }) => ({ ordered, text })), expect.lists.map(({ ordered, text }) => ({ ordered, text }))))
    check('lists: nesting (an inner item starts at or after the text of its parent, as CommonMark asks)', () =>
      assert.deepEqual(found.lists.map(({ depth, text }) => `${depth} ${short(text)}`), expect.lists.map(({ depth, text }) => `${depth} ${short(text)}`)))
  }

  for (const text of expect.strikethrough ?? []) check(`strikethrough: ${text}`, () => assert(markdown.includes(`~~${text}~~`), 'the words are there without marks: ' + has(text)))
  for (const text of expect.bold ?? []) check(`bold: ${text}`, () => assert(markdown.includes(`**${text}**`)))
  for (const text of expect.italic ?? []) check(`italic: ${text}`, () => assert(new RegExp(`(?<!\\*)\\*${text}\\*(?!\\*)`).test(markdown)))
  for (const text of expect.boldItalic ?? []) check(`bold italic: ${text}`, () => assert(markdown.includes(`***${text}***`)))
  for (const text of expect.inlineCode ?? []) check(`inline code: ${text}`, () => assert(markdown.includes('`' + text + '`')))
  for (const link of expect.links ?? []) check(`link: ${short(link.text)}`, () => assert(links(markdown).some(({ label, url }) => label === link.text && url === link.href)))
  for (const ref of expect.footnoteRefs ?? []) {
    check(`footnote ${ref.text}: links to ${ref.target}`, () => assert(links(markdown).some(({ label, url }) => label === ref.text && url.endsWith(ref.target))))
  }
  if (expect.horizontalRules !== undefined) check('horizontal rules: ' + expect.horizontalRules, () => assert.equal(found.rules, expect.horizontalRules))

  if (expect.definitionList) {
    check('definition list: each term, then its definition', () => {
      let from = 0
      for (const { term, definition } of expect.definitionList) {
        const at = found.text.indexOf(term + ' ' + definition, from)
        assert(at >= 0, term)
        from = at
      }
    })
    check('definition list: terms stand out from their definitions', () => {
      for (const { term, definition } of expect.definitionList) {
        assert(new RegExp(`(\\*\\*${term}\\*\\*|^${term}\\n: )`, 'm').test(markdown) || markdown.includes(`<dt>${term}</dt>`),
          `"${term}" is a plain paragraph like "${short(definition)}"`)
      }
    })
  }
  if (expect.arabicIndicDigits) check('Arabic-Indic digits kept', () => assert(markdown.includes(expect.arabicIndicDigits)))
  for (const text of expect.mixedDirection ?? []) check(`mixed Arabic and English: ${short(text)}`, () => assert(markdown.includes(text)))

  expect.mustContain.forEach((text, index) => check(`mustContain ${index + 1}: ${short(text)}`, () => assert(has(text))))
  for (const text of expect.mustNotContain) {
    check(`mustNotContain: ${text}`, () => assert(!markdown.includes(text) && !found.text.includes(text) && !payload.title.includes(text), 'it is in the clip'))
  }
  for (const file of expect.junkPictures ?? []) check(`mustNotContain picture: ${file}`, () => assert(!markdown.includes(file)))
  return list
}

/** What expect.json says must be true of the page itself, or a failed check would say nothing about the extension. */
async function source(pageUrl, expect) {
  const page = await browser.newPage()
  try {
    await page.goto(pageUrl)
    const seen = await page.evaluate(() => {
      const one = (text) => (text ?? '').replace(/\s+/g, ' ').trim()
      const article = document.querySelector('article')
      return {
        title: one(article.querySelector('h1').textContent), lang: document.documentElement.lang, dir: document.documentElement.dir || 'ltr',
        byline: one(article.querySelector('[rel=author]').textContent),
        headings: Array.from(article.querySelectorAll('h2, h3, h4, h5, h6'), (node) => one(node.textContent)),
        codeBlocks: Array.from(article.querySelectorAll('pre'), (pre) => ({
          language: /language-([\w.+#-]+)/.exec(pre.querySelector('code')?.className ?? '')?.[1] ?? '', text: pre.textContent.replace(/\n$/, '') })),
        tables: Array.from(article.querySelectorAll('table'), (table) => Array.from(table.rows, (row) => Array.from(row.cells, (cell) => one(cell.textContent)))),
        pictures: Array.from(article.querySelectorAll('img'), (image) => ({ alt: image.alt, shown: image.currentSrc.split('/').pop(), loaded: image.naturalWidth > 0,
          caption: one(image.closest('figure')?.querySelector('figcaption')?.textContent) })),
        quotes: Array.from(article.querySelectorAll('blockquote p, blockquote footer, aside.pullquote p'), (node) => one(node.textContent)),
        text: one(article.textContent), all: one(document.body.textContent),
        files: Array.from(document.images, (image) => image.getAttribute('src')?.split('/').pop()),
      }
    })
    assert.equal(seen.title, expect.title)
    assert.deepEqual([seen.lang, seen.dir, seen.byline], [expect.htmlLang ?? expect.lang, expect.dir, expect.byline])
    for (const { text } of expect.headings) assert(seen.headings.includes(text), text)
    assert.deepEqual(seen.codeBlocks, expect.codeBlocks)
    expect.tables.forEach((table, index) => {
      assert.deepEqual([seen.tables[index].length, seen.tables[index][0].length], [table.rows, table.columns])
      if (table.header) assert.deepEqual(seen.tables[index][0], table.header)
      for (const cell of table.cells) assert.equal(seen.tables[index][cell.row][cell.column], cell.text)
    })
    for (const picture of expect.pictures) {
      const shown = seen.pictures.find(({ alt }) => alt === picture.alt)
      assert(shown, picture.file)
      if (picture.caption) assert.equal(shown.caption, picture.caption)
    }
    for (const quote of expect.quotes) {
      assert(seen.quotes.includes(quote.text), quote.text)
      if (quote.attribution) assert(seen.quotes.includes(quote.attribution), quote.attribution)
    }
    for (const { text } of expect.lists) assert(seen.text.includes(text), text)
    for (const text of expect.mustContain) assert(seen.text.includes(one(text)), text)
    for (const text of expect.mustNotContain) assert(seen.all.includes(text), 'not on the page: ' + text)
    for (const file of expect.junkPictures ?? []) assert(seen.files.includes(file), 'not on the page: ' + file)
  } finally {
    await page.close()
  }
}

for (const name of ['engineering', 'magazine', 'arabic']) {
  test(name, async (t) => {
    const expect = JSON.parse(readFileSync(join(pages, name, 'expect.json'), 'utf8'))
    const pageUrl = server.url + name + '/'
    await t.test('expect.json is true of the page', () => source(pageUrl, expect))
    const clip = await extract(browser, pageUrl, { vaultId: '00000000-0000-4000-8000-000000000001' })
    const known = { ...KNOWN_LOSS[name] }
    for (const [id, run] of checks(expect, clip, pageUrl)) {
      const why = known[id]
      delete known[id]
      if (why === undefined) { await t.test(id, run); continue }
      let evidence
      try { run() } catch (error) { evidence = one(String(error.message)).slice(0, 300) }
      if (evidence === undefined) await t.test(id, () => assert.fail('this is in knownLoss but the clip has it now: take it off the list'))
      else {
        losses.push({ page: name, id, why, evidence })
        // The assertion failed above. It fails here again, as a "todo", without the stack: the list at the end has the rest.
        await t.test(id, { todo: 'knownLoss: ' + why }, () => { throw Object.assign(Error(evidence), { stack: 'saw: ' + evidence }) })
      }
    }
    assert.deepEqual(Object.keys(known), [], 'knownLoss names checks that do not exist')
  })
}

test('the other two choices of the popup: Page and Selection', async () => {
  const pageUrl = server.url + 'engineering/'
  const expect = JSON.parse(readFileSync(join(pages, 'engineering', 'expect.json'), 'utf8'))
  const whole = await extract(browser, pageUrl, { mode: 'page' })
  assert.equal(whole.payload.mode, 'page')
  assert.equal(whole.payload.vaultId, undefined)
  const page = facts(whole.payload.markdown)
  // The whole page keeps what the article extractor takes away, wanted or not.
  assert.deepEqual(page.codeBlocks, expect.codeBlocks)
  assert(page.text.includes('Postmortems archive') && page.text.includes(expect.quotes[0].attribution))

  const part = await extract(browser, pageUrl, { mode: 'selection', select: 'article blockquote', targetFolder: 'Quotes', tags: ['wal'], category: 'Storage' })
  assert.equal(part.payload.mode, 'selection')
  assert.deepEqual([part.payload.targetFolder, part.payload.tags, part.payload.category], ['Quotes', ['wal'], 'Storage'])
  assert.deepEqual(facts(part.payload.markdown).quotes.map(({ text }) => text), [expect.quotes[0].text, expect.quotes[0].attribution])
  // With "Article" as the default the popup asks for no mode, and a selection wins.
  const chosen = await extract(browser, pageUrl, { select: 'article blockquote' })
  assert.equal(chosen.payload.mode, 'selection')
})

// Reads the facts of a Markdown clip that expect.json speaks about: headings, code blocks, tables,
// pictures, quotes, lists and the plain text. A small, strict reader on purpose: what it does not
// find, a Markdown renderer would not show as that thing either.

const one = (text) => text.replace(/\s+/g, ' ').trim()

/** Inline Markdown as the text a reader sees: no marks, links as their label, pictures as their alt. */
export function plain(text) {
  let out = ''
  for (let at = 0; at < text.length;) {
    const char = text[at]
    if (char === '\\' && /[!-/:-@[-`{-~]/.test(text[at + 1] ?? '')) { out += text[at + 1]; at += 2; continue }
    if (char === '`') {
      const ticks = /^`+/.exec(text.slice(at))[0], end = text.indexOf(ticks, at + ticks.length)
      if (end > 0) { out += text.slice(at + ticks.length, end).replace(/^ (.+) $/s, '$1'); at = end + ticks.length; continue }
    }
    if (char === '!' && text[at + 1] === '[') { at++; continue }
    if (char === '[') { at++; continue }
    if (char === ']' && text[at + 1] === '(') {
      let depth = 0, end = at + 1
      for (; end < text.length; end++) {
        if (text[end] === '\\') end++
        else if (text[end] === '(') depth++
        else if (text[end] === ')' && --depth === 0) break
      }
      at = end + 1
      continue
    }
    if (char === '*' || (char === '~' && text[at + 1] === '~')) { at += char === '~' ? 2 : 1; continue }
    if (text.startsWith('&amp;', at)) { out += '&'; at += 5; continue }
    if (text.startsWith('&lt;', at)) { out += '<'; at += 4; continue }
    out += char
    at++
  }
  return one(out)
}

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)\s*$/
const RULE = /^ {0,3}([-*_])(?: *\1){2,} *$/
const TABLE_RULE = /^ *\|?(?: *:?-+:? *\|)+ *:?-*:? *$/
const ITEM = /^( *)([-*+]|\d{1,9}[.)]) +(.*)$/
const PICTURE = /(\[)?!\[((?:\\.|[^\]\\])*)\]\(([^()\s]+)(?:\s+"[^"]*")?\)(?:\]\(([^()\s]+)(?:\s+"[^"]*")?\))?/g
const cells = (row) => row.trim().replace(/^\|/, '').replace(/\|$/, '').split(/(?<!\\)\|/).map((cell) => plain(cell.replaceAll('\\|', '|')))
const fileOf = (url) => decodeURIComponent(new URL(url, 'http://x/').pathname.split('/').pop())

export function facts(markdown) {
  const lines = markdown.replace(/\r\n?/g, '\n').split('\n')
  const found = { headings: [], codeBlocks: [], tables: [], pictures: [], quotes: [], lists: [], rules: 0, text: '' }
  const texts = []
  let stack = [] // open list items: { content: column where the item's own text starts }
  for (let at = 0; at < lines.length; at++) {
    const line = lines[at]
    const fence = FENCE.exec(line)
    if (fence) {
      const body = []
      for (at++; at < lines.length && !new RegExp(`^ {0,3}${fence[1][0]}{${fence[1].length},}\\s*$`).test(lines[at]); at++) body.push(lines[at])
      found.codeBlocks.push({ language: fence[2], text: body.join('\n') })
      texts.push(body.join(' '))
      continue
    }
    if (!line.trim()) continue
    const quote = /^((?: {0,3}> ?)+)(.*)$/.exec(line)
    const body = quote ? quote[2] : line
    if (quote && body.trim()) {
      const depth = quote[1].replaceAll(' ', '').length, last = found.quotes.at(-1)
      // Lines of one paragraph follow each other; a blank quoted line ends it.
      if (last && last.depth === depth && last.line === at - 1) { last.text = one(last.text + ' ' + plain(body)); last.line = at }
      else found.quotes.push({ depth, text: plain(body), line: at })
    }
    const heading = /^ {0,3}(#{1,6}) +(.*?)(?: +#+)? *$/.exec(body)
    const item = ITEM.exec(body)
    if (!item && !/^ /.test(body)) stack = []
    if (heading) found.headings.push({ level: heading[1].length, text: plain(heading[2]) })
    else if (RULE.test(body)) { found.rules++; continue }
    else if (body.includes('|') && TABLE_RULE.test(lines[at + 1] ?? '')) {
      const align = cells(lines[at + 1]).map((rule) => /^:-+:$/.test(rule) ? 'center' : rule.endsWith(':') ? 'right' : rule.startsWith(':') ? 'left' : '')
      const rows = [cells(body)]
      for (at += 2; at < lines.length && lines[at].includes('|') && lines[at].trim(); at++) rows.push(cells(lines[at]))
      at--
      found.tables.push({ rows, align, columns: rows[0].length })
      texts.push(rows.flat().join(' '))
      continue
    } else if (item) {
      const indent = item[1].length
      // CommonMark: an item belongs to the item above when it starts at or after that item's text.
      while (stack.length && indent < stack.at(-1).content) stack.pop()
      const shallow = stack.length === 0 && indent > 0
      stack.push({ content: indent + item[2].length + 1 })
      found.lists.push({ ordered: /\d/.test(item[2]), depth: stack.length, indent, text: plain(item[3]), ...(shallow ? { shallow } : {}) })
    }
    for (const match of body.matchAll(PICTURE)) {
      const next = lines.slice(at + 1).find((later) => later.replace(/^[> ]+/, '').trim())?.replace(/^[> ]+/, '').trim() ?? ''
      const caption = /^\*(?!\*)(.+)\*$/.exec(next)
      const png = match[3].startsWith('data:image/png;base64,iVBORw0KGgo')
      const url = png ? match[0].match(/ "([^"]+)"\)/)?.[1] : match[3]
      found.pictures.push({ alt: plain(match[2]), url, file: fileOf(url), png,
        ...(match[1] && match[4] ? { linkTo: fileOf(match[4]) } : {}),
        ...(caption && one(body) === match[0] ? { caption: plain(caption[1]) } : {}),
        alone: one(body) === match[0] })
    }
    texts.push(plain(body.replace(/^ {0,3}#{1,6} +/, '').replace(ITEM, '$3')))
  }
  found.text = one(texts.join(' '))
  return found
}

// A made-up site on 127.0.0.1 for the real app: two feeds (English and Arabic), their article pages with
// pictures, a feed that fails, and the clip-quality pages under /q/. The debug hub allows exactly this one port.
import { createServer } from 'node:http'
import { deflateSync } from 'node:zlib'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { extname, join, normalize, resolve } from 'node:path'

const TYPES = { '.html': 'text/html; charset=utf-8', '.png': 'image/png', '.svg': 'image/svg+xml', '.jpg': 'image/jpeg', '.json': 'application/json', '.css': 'text/css' }
const esc = s => s.replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]))
export const ENGLISH = [
  'Borrowing rules that read like prose', 'A database is a file you can trust', 'Clocks that agree a little', 'Sync is a feature, not a place',
  'What a write-ahead log buys you', 'The cost of one more index', 'Lifetimes without the fear', 'Small tools, long lives',
  'Reading lists are not to-do lists', 'Why merges need a memory', 'Notes that outlive their app', 'Latency budgets for one person',
]
export const ARABIC = ['ملفّاتك لك، فلا تتركها رهينة تطبيق', 'قائمة القراءة ليست واجباً مدرسياً', 'مكتبة Rust للملفات: درس في البساطة', 'كيف تحفظ المقالات لتقرأها بعد سنوات', 'الخصوصية تبدأ من القرص']
const crcTable = Array.from({ length: 256 }, (_, n) => { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; return c >>> 0 })
const crc = data => { let c = 0xffffffff; for (const byte of data) c = crcTable[(c ^ byte) & 255] ^ (c >>> 8); return (c ^ 0xffffffff) >>> 0 }
const chunk = (type, data) => { const out = Buffer.alloc(12 + data.length); out.writeUInt32BE(data.length); out.write(type, 4, "latin1"); data.copy(out, 8); out.writeUInt32BE(crc(out.subarray(4, 8 + data.length)), 8 + data.length); return out }
/** A PNG no two articles share: a coloured field with a disc whose place and colour follow the number. (The hub refuses SVG.) */
function picture(n) {
  const w = 320, h = 180, hue = k => [0, 2, 4].map(i => Math.round(128 + 90 * Math.sin((n * 47 + k) / 57.3 + i * 2.1)))
  const field = hue(0), disc = hue(150), cx = 60 + (n * 53) % 200, raw = Buffer.alloc((w * 3 + 1) * h)
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) { const inside = (x - cx) ** 2 + (y - 90) ** 2 < 55 ** 2, at = y * (w * 3 + 1) + 1 + x * 3; (inside ? disc : field).forEach((v, i) => { raw[at + i] = v }) }
  const head = Buffer.alloc(13); head.writeUInt32BE(w); head.writeUInt32BE(h, 4); head[8] = 8; head[9] = 2
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", head), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))])
}

function body(n, title, arabic, base) {
  const words = arabic
    ? ['نفترض أنّ تطبيق الملاحظات الذي نستخدمه اليوم سيبقى معنا إلى الأبد، لكنّ التجربة تقول غير ذلك.', 'حين تكون الملفات نصوصاً بسيطة على قرصك، تستطيع أن تفتحها بأيّ محرّر بعد عشر سنوات.', 'الفكرة ليست معاداة التطبيقات، بل ألّا يكون خروجك منها مكلفاً.']
    : ['The interesting part is not the mechanism but what it lets you stop worrying about.', 'Most of the cost shows up later, when the thing you built has to be read by someone else.', 'A small, boring format tends to outlive the clever one that replaced it.']
  const para = k => `<p>${esc(words[(n + k) % words.length])} ${esc(words[(n + k + 1) % words.length])} <em>${esc(title)}</em>.</p>`
  return `<p><img src="${base}/pic/${n}.png" alt="${esc(arabic ? 'صورة المقال ' + n : 'Picture for article ' + n)}"></p>${para(0)}<h2>${esc(arabic ? 'لماذا يهمّ هذا' : 'Why it matters')}</h2>${para(1)}` +
    `<pre><code class="language-rust">fn keep(note: &amp;str) -&gt; usize {\n    note.len() + ${n}\n}</code></pre><blockquote><p>${esc(words[n % words.length])}</p></blockquote>` +
    `<ul><li>${esc(arabic ? 'نقطة أولى' : 'First point')}</li><li>${esc(arabic ? 'نقطة ثانية' : 'Second point')}</li></ul>${para(2)}${para(3)}${para(4)}`
}
function feed(base, name, titles, arabic) {
  const now = Date.now()
  const items = titles.map((title, i) => { const n = (arabic ? 100 : 0) + i + 1
    return `<item><guid isPermaLink="false">${arabic ? 'ar' : 'en'}-${n}</guid><title>${esc(title)}</title><link>${base}/a/${n}</link><author>${arabic ? 'ليلى الحسن' : 'Mara Lindqvist'}</author>` +
      `<pubDate>${new Date(now - i * 5400e3).toUTCString()}</pubDate><description>${esc(body(n, title, arabic, base))}</description></item>` }).join('')
  return `<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel><title>${esc(name)}</title><link>${base}/</link><description>${esc(name)}</description>${arabic ? '<language>ar</language>' : ''}${items}</channel></rss>`
}

/** Starts the site. `quality` is the folder of the clip-quality pages. Answers { base, close, hits }. */
export async function site(port, quality = resolve('e2e/quality/pages')) {
  const base = 'http://127.0.0.1:' + port, hits = []
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, base), path = decodeURIComponent(url.pathname)
    hits.push(path)
    const send = (type, text, code = 200) => { res.writeHead(code, { 'Content-Type': type, 'Cache-Control': 'no-store' }); res.end(text) }
    try {
      if (path === '/feeds/eng.xml') return send('application/rss+xml', feed(base, 'Field Notes', ENGLISH, false))
      if (path === '/feeds/ar.xml') return send('application/rss+xml', feed(base, 'مدوّنة المدار', ARABIC, true))
      if (path === '/feeds/broken.xml') return send('text/plain', 'down for repairs', 500)
      const pic = /^\/pic\/(\d+)\.png$/.exec(path)
      if (pic) return send('image/png', picture(Number(pic[1])))
      const article = /^\/a\/(\d+)$/.exec(path)
      if (article || path === '/') { const n = Number(article?.[1] ?? 1), arabic = n > 100, title = (arabic ? ARABIC[n - 101] : ENGLISH[n - 1]) ?? 'Field Notes'
        return send(TYPES['.html'], `<!doctype html><html lang="${arabic ? 'ar' : 'en'}" dir="${arabic ? 'rtl' : 'ltr'}"><head><meta charset="utf-8"><title>${esc(title)}</title>` +
          `<link rel="alternate" type="application/rss+xml" title="${arabic ? 'مدوّنة المدار' : 'Field Notes'}" href="${base}/feeds/${arabic ? 'ar' : 'eng'}.xml"></head><body><nav>Home · Archive · About</nav><article><h1>${esc(title)}</h1>${body(n, title, arabic, base)}</article><footer>Field Notes, made up for tests</footer></body></html>`) }
      if (path.startsWith('/q/')) { const file = normalize(join(quality, path.slice(3)))
        if (!file.startsWith(quality)) return send('text/plain', 'no', 403)
        return send(TYPES[extname(file)] ?? 'application/octet-stream', await readFile(file.endsWith('\\') || !extname(file) ? join(file, 'index.html') : file)) }
      send('text/plain', 'not found', 404)
    } catch { send('text/plain', 'not found', 404) }
  }).listen(port, '127.0.0.1')
  await once(server, 'listening')
  return { base, hits, close: () => new Promise(done => { server.closeAllConnections?.(); server.close(done) }) }
}
if (/[\\/]site\.mjs$/.test(process.argv[1] ?? '') && process.argv[2]) { const s = await site(Number(process.argv[2])); console.log('site', s.base) }

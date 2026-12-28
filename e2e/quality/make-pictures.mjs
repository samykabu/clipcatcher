// Draws the pictures of the three sample pages: `node e2e/quality/make-pictures.mjs`.
// PNGs are written by hand (zlib only); every picture has its own colours, shape and label,
// so a wrong or missing one is plain in a screenshot. The result is committed; rerun to change it.
import { deflateSync, crc32 } from 'node:zlib'
import { mkdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const pages = join(dirname(fileURLToPath(import.meta.url)), 'pages')

// 5×7 dot letters, one number per row.
const FONT = {
  A: [14, 17, 17, 31, 17, 17, 17], B: [30, 17, 17, 30, 17, 17, 30], C: [14, 17, 16, 16, 16, 17, 14],
  D: [30, 17, 17, 17, 17, 17, 30], E: [31, 16, 16, 30, 16, 16, 31], F: [31, 16, 16, 30, 16, 16, 16],
  G: [14, 17, 16, 23, 17, 17, 15], H: [17, 17, 17, 31, 17, 17, 17], I: [14, 4, 4, 4, 4, 4, 14],
  J: [7, 2, 2, 2, 2, 18, 12], K: [17, 18, 20, 24, 20, 18, 17], L: [16, 16, 16, 16, 16, 16, 31],
  M: [17, 27, 21, 21, 17, 17, 17], N: [17, 25, 21, 19, 17, 17, 17], O: [14, 17, 17, 17, 17, 17, 14],
  P: [30, 17, 17, 30, 16, 16, 16], Q: [14, 17, 17, 17, 21, 18, 13], R: [30, 17, 17, 30, 20, 18, 17],
  S: [15, 16, 16, 14, 1, 1, 30], T: [31, 4, 4, 4, 4, 4, 4], U: [17, 17, 17, 17, 17, 17, 14],
  V: [17, 17, 17, 17, 17, 10, 4], W: [17, 17, 17, 21, 21, 27, 17], X: [17, 17, 10, 4, 10, 17, 17],
  Y: [17, 17, 10, 4, 4, 4, 4], Z: [31, 1, 2, 4, 8, 16, 31],
  0: [14, 17, 19, 21, 25, 17, 14], 1: [4, 12, 4, 4, 4, 4, 14], 2: [14, 17, 1, 2, 4, 8, 31],
  3: [30, 1, 1, 14, 1, 1, 30], 4: [2, 6, 10, 18, 31, 2, 2], 5: [31, 16, 30, 1, 1, 17, 14],
  6: [6, 8, 16, 30, 17, 17, 14], 7: [31, 1, 2, 4, 8, 8, 8], 8: [14, 17, 17, 14, 17, 17, 14],
  9: [14, 17, 17, 15, 1, 2, 12], '-': [0, 0, 0, 31, 0, 0, 0], ' ': [0, 0, 0, 0, 0, 0, 0],
}

const rgb = hex => [1, 3, 5].map(at => parseInt(hex.slice(at, at + 2), 16))

const SHAPES = {
  circle: (x, y, w, h) => Math.hypot(x - w / 2, y - h * 0.45) < h * 0.3,
  ring: (x, y, w, h) => { const d = Math.hypot(x - w / 2, y - h * 0.45); return d < h * 0.32 && d > h * 0.2 },
  triangle: (x, y, w, h) => y > h * 0.12 && y < h * 0.72 && Math.abs(x - w / 2) < (y - h * 0.12) * 0.7,
  diamond: (x, y, w, h) => Math.abs(x - w / 2) / (w * 0.3) + Math.abs(y - h * 0.45) / (h * 0.34) < 1,
  bars: (x, y, w, h) => { const i = Math.floor(x / (w / 9)); return i % 2 === 1 && y < h * 0.74 && y > h * (0.7 - 0.14 * ((i + 1) / 2)) },
  stripes: (x, y, w, h) => y < h * 0.74 && Math.floor((x + y) / (h / 7)) % 2 === 0,
  checker: (x, y, w, h) => y < h * 0.74 && (Math.floor(x / (h / 5)) + Math.floor(y / (h / 5))) % 2 === 0,
  cross: (x, y, w, h) => (Math.abs(x - w / 2) < h * 0.08 && y > h * 0.1 && y < h * 0.74) || (Math.abs(y - h * 0.42) < h * 0.08 && Math.abs(x - w / 2) < h * 0.34),
  dots: (x, y, w, h) => y < h * 0.74 && Math.hypot((x % (h / 4)) - h / 8, (y % (h / 4)) - h / 8) < h / 14,
  wave: (x, y, w, h) => Math.abs(y - h * 0.42 - Math.sin(x / (w / 14)) * h * 0.16) < h * 0.07,
  frame: (x, y, w, h) => { const m = h * 0.1; return x > m && x < w - m && y > m && y < h * 0.72 && !(x > 2 * m && x < w - 2 * m && y > 2 * m && y < h * 0.62) },
  none: () => false,
}

function chunk(type, data) {
  const head = Buffer.alloc(4)
  head.writeUInt32BE(data.length)
  const body = Buffer.concat([Buffer.from(type), data])
  const sum = Buffer.alloc(4)
  sum.writeUInt32BE(crc32(body))
  return Buffer.concat([head, body, sum])
}

/** A PNG with a shape and, at the bottom, the label in a white band. */
function png({ w, h, bg, fg, shape, label = '' }) {
  const back = rgb(bg), front = rgb(fg), white = [255, 255, 255], dark = [20, 20, 30]
  const inShape = SHAPES[shape]
  const scale = Math.max(1, Math.min(Math.floor(h * 0.2 / 9), Math.floor((w - 8) / (label.length * 6 || 1))))
  const band = label ? scale * 9 : 0, textX = scale * 2, textY = h - band + scale
  const lit = (x, y) => {
    const col = Math.floor((x - textX) / (scale * 6)), dx = Math.floor((x - textX) / scale) % 6, dy = Math.floor((y - textY) / scale)
    const rows = FONT[label[col]]
    return x >= textX && rows !== undefined && dx < 5 && dy >= 0 && dy < 7 && (rows[dy] >> (4 - dx)) & 1
  }
  const raw = Buffer.alloc((w * 3 + 1) * h)
  for (let y = 0, at = 0; y < h; y++) {
    raw[at++] = 0
    for (let x = 0; x < w; x++) {
      const colour = y >= h - band ? (lit(x, y) ? dark : white) : inShape(x, y, w, h) ? front : back
      raw[at++] = colour[0]; raw[at++] = colour[1]; raw[at++] = colour[2]
    }
  }
  const header = Buffer.alloc(13)
  header.writeUInt32BE(w, 0)
  header.writeUInt32BE(h, 4)
  header.set([8, 2, 0, 0, 0], 8)
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', header),
    chunk('IDAT', deflateSync(raw, { level: 9 })), chunk('IEND', Buffer.alloc(0))])
}

const svg = (w, h, inner) =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" font-family="Segoe UI, Arial, sans-serif">${inner}</svg>\n`

const PICTURES = {
  engineering: {
    // In the article.
    'fig-latency.png': { w: 960, h: 540, bg: '#0b3954', fg: '#ffb703', shape: 'bars', label: 'ENG-1 LATENCY BARS' },
    'badge-wal.png': { w: 240, h: 120, bg: '#2a9d8f', fg: '#e9f5db', shape: 'diamond', label: 'ENG-2 WAL' },
    'ring-large.png': { w: 1000, h: 600, bg: '#3d348b', fg: '#f7b801', shape: 'ring', label: 'ENG-3 RING LARGE' },
    'ring-diagram.svg': svg(640, 360, `<rect width="640" height="360" fill="#3d348b"/>
  <circle cx="320" cy="160" r="110" fill="none" stroke="#f7b801" stroke-width="36"/>
  <path d="M320 50 l24 -34 l-48 0 z" fill="#f18701"/>
  <rect y="290" width="640" height="70" fill="#fff"/>
  <text x="20" y="338" font-size="38" font-weight="700" fill="#14141e">ENG-3 RING (SVG)</text>`),
    // Around the article: a clip must not have these.
    'avatar-mara.png': { w: 48, h: 48, bg: '#6d597a', fg: '#eaac8b', shape: 'circle' },
    'promo-conference.png': { w: 300, h: 250, bg: '#d00000', fg: '#ffffff', shape: 'cross', label: 'JUNK AD' },
    'related-thumb.png': { w: 320, h: 180, bg: '#444444', fg: '#bbbbbb', shape: 'checker', label: 'JUNK RELATED' },
    'logo.svg': svg(180, 40, `<rect width="180" height="40" rx="6" fill="#0b3954"/><text x="12" y="27" font-size="18" fill="#fff">Tidewater Eng</text>`),
  },
  magazine: {
    'hero.png': { w: 1200, h: 675, bg: '#1d3557', fg: '#f1faee', shape: 'triangle', label: 'MAG-1 HERO LIGHTHOUSE' },
    'portrait.png': { w: 800, h: 600, bg: '#9d0208', fg: '#ffba08', shape: 'circle', label: 'MAG-2 PORTRAIT' },
    'portrait-wide.png': { w: 1400, h: 700, bg: '#6a040f', fg: '#ffba08', shape: 'circle', label: 'MAG-2 PORTRAIT WIDE' },
    'gallery-1.png': { w: 900, h: 600, bg: '#006d77', fg: '#ffddd2', shape: 'stripes', label: 'MAG-3 GALLERY ONE' },
    'gallery-1-small.png': { w: 450, h: 300, bg: '#006d77', fg: '#ffddd2', shape: 'stripes', label: 'MAG-3 SMALL' },
    'gallery-2.png': { w: 900, h: 600, bg: '#588157', fg: '#dad7cd', shape: 'dots', label: 'MAG-4 GALLERY TWO' },
    'gallery-3-800.png': { w: 800, h: 533, bg: '#7b2cbf', fg: '#e0aaff', shape: 'wave', label: 'MAG-5 THREE 800' },
    'gallery-3-1600.png': { w: 1600, h: 1066, bg: '#7b2cbf', fg: '#e0aaff', shape: 'wave', label: 'MAG-5 THREE 1600' },
    'gallery-4.png': { w: 900, h: 600, bg: '#bc6c25', fg: '#fefae0', shape: 'frame', label: 'MAG-6 GALLERY FOUR' },
    'placeholder.png': { w: 1, h: 1, bg: '#eeeeee', fg: '#eeeeee', shape: 'none' },
    'avatar-elodie.png': { w: 56, h: 56, bg: '#335c67', fg: '#fff3b0', shape: 'circle' },
    'promo-subscribe.png': { w: 300, h: 250, bg: '#d00000', fg: '#ffffff', shape: 'cross', label: 'JUNK AD' },
    'related-thumb.png': { w: 320, h: 180, bg: '#444444', fg: '#bbbbbb', shape: 'checker', label: 'JUNK RELATED' },
  },
  arabic: {
    'map-wadi.png': { w: 960, h: 540, bg: '#264653', fg: '#e9c46a', shape: 'wave', label: 'AR-1 FOLDERS MAP' },
    'chart-growth.svg': svg(720, 400, `<rect width="720" height="400" fill="#fdf0d5"/>
  <rect x="80" y="250" width="90" height="90" fill="#c1121f"/><rect x="230" y="190" width="90" height="150" fill="#c1121f"/>
  <rect x="380" y="130" width="90" height="210" fill="#780000"/><rect x="530" y="60" width="90" height="280" fill="#003049"/>
  <line x1="50" y1="340" x2="680" y2="340" stroke="#003049" stroke-width="4"/>
  <text x="700" y="42" font-size="30" font-weight="700" fill="#003049" text-anchor="end" direction="rtl">AR-2 نمو المكتبة</text>`),
    'avatar-layla.png': { w: 48, h: 48, bg: '#8338ec', fg: '#ffbe0b', shape: 'circle' },
    'related-thumb.png': { w: 320, h: 180, bg: '#444444', fg: '#bbbbbb', shape: 'checker', label: 'JUNK RELATED' },
  },
}

for (const [page, files] of Object.entries(PICTURES)) {
  mkdirSync(join(pages, page), { recursive: true })
  for (const [name, spec] of Object.entries(files)) {
    const data = typeof spec === 'string' ? Buffer.from(spec) : png(spec)
    if (data.length > 40_000) throw Error(`${page}/${name} is ${data.length} bytes; keep pictures under 40 kB`)
    writeFileSync(join(pages, page, name), data)
    console.log(`${page}/${name}`.padEnd(40), data.length)
  }
}

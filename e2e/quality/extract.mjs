// Runs the extension's own capture on a page and gives back what the extension would send to the app.
//
// The extension's worker injects dist/content.js and dist/capture-page.js into the tab's isolated
// world and runs `clipperFeedCapture.convertCapture(clipperFeedReadPage(mode), mode)` there
// (apps/extension/src/capture.ts, captureClip). The same two scripts are built here from the same
// sources with the same esbuild settings as `npm run bundle:capture`, put into an isolated world of
// the page, and the same expression is run. The result goes through the extension's own
// `sendClipSave` (src/bridge.ts) with a recording stand-in for chrome.runtime.sendNativeMessage,
// so the envelope and the size limits are the extension's too. Nothing is written to apps/extension.
import { randomUUID } from 'node:crypto'
import { createReadStream, existsSync, statSync } from 'node:fs'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { dirname, extname, join, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { build, transform } from 'esbuild'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const source = join(root, 'apps/extension/src')

let built
/** The page scripts and the bridge, built once from apps/extension/src. */
function extension() {
  return built ??= (async () => {
    // dist/capture-page.js: the same flags as "bundle:capture" in apps/extension/package.json.
    const page = await build({ entryPoints: [join(source, 'capture.ts')], bundle: true, format: 'iife',
      globalName: 'clipperFeedCapture', target: 'es2022', write: false, logLevel: 'silent' })
    // dist/content.js: tsc emits it as a plain script; only the types go.
    const content = await transform(await readFile(join(source, 'content.ts'), 'utf8'), { loader: 'ts', target: 'es2022' })
    // dist/bridge.js. Its constants module is generated from packages/contracts at build time; here it is that source.
    const bridge = await build({ entryPoints: [join(source, 'bridge.ts')], bundle: true, format: 'esm', platform: 'node',
      target: 'es2022', write: false, logLevel: 'silent', banner: { js: 'const chrome = { runtime: {} };' },
      plugins: [{ name: 'contracts-runtime', setup(b) {
        b.onResolve({ filter: /contracts-runtime\.js$/ }, () => ({ path: join(root, 'packages/contracts/src/index.ts') }))
      } }] })
    const module = await import('data:text/javascript;base64,' + Buffer.from(bridge.outputFiles[0].contents).toString('base64'))
    return { inject: content.code + '\n' + page.outputFiles[0].text, sendClipSave: module.sendClipSave }
  })()
}

/**
 * Clips `pageUrl` as the extension does.
 *
 * options.mode       undefined: what the popup asks for when it opens with "Article" as the default
 *                    (the selection if there is one, else the article, else the page);
 *                    "article" | "page" | "selection": that tab of the popup.
 * options.select     CSS selector of the element to select first (for "selection").
 * options.vaultId, tags, category, targetFolder, title, requestId: what the popup's fields would hold.
 * options.capturedAt replaces the capture time, for repeatable output.
 *
 * Returns { payload, sent, frames, capture }:
 *   payload  the clip.save payload;
 *   sent     the messages given to chrome.runtime.sendNativeMessage, in order (always one: the extension never splits a clip);
 *   frames   the same as the bytes Chrome writes to the native host: 4-byte little-endian length, then UTF-8 JSON;
 *   capture  the CaptureResult of the extension ({ ok, mode, title, url, markdown, capturedAt, fallback? }).
 * A capture that fails throws, with the CaptureResult as `error.capture`.
 */
export async function extract(browser, pageUrl, options = {}) {
  const { inject, sendClipSave } = await extension()
  const page = await browser.newPage()
  try {
    await page.goto(pageUrl, { waitUntil: 'load' })
    if (options.select) {
      await page.evaluate((selector) => {
        const range = document.createRange()
        range.selectNodeContents(document.querySelector(selector))
        getSelection().removeAllRanges()
        getSelection().addRange(range)
      }, options.select)
    }
    // chrome.scripting.executeScript runs in an isolated world: the page's DOM, none of its script state.
    const cdp = await page.context().newCDPSession(page)
    const { frameTree } = await cdp.send('Page.getFrameTree')
    const { executionContextId: contextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frameTree.frame.id, worldName: 'clipperfeed' })
    const run = async (expression) => {
      const { result, exceptionDetails } = await cdp.send('Runtime.evaluate', { expression, contextId, returnByValue: true })
      if (exceptionDetails) throw Error('Capture script failed: ' + (exceptionDetails.exception?.description ?? exceptionDetails.text))
      return result.value
    }
    await run(inject + '\nundefined')
    const mode = JSON.stringify(options.mode ?? null)
    const capture = await run(`clipperFeedCapture.convertCapture(clipperFeedReadPage(${mode}), ${mode})`)
    if (!capture?.ok) throw Object.assign(Error('The extension could not capture the page: ' + capture?.reason), { capture })
    if (options.capturedAt) capture.capturedAt = options.capturedAt

    // The popup's clipPayload() and the worker's runAction(): the fields, their defaults and their order.
    const sent = []
    const api = { send(host, message, reply) {
      sent.push(message)
      reply({ protocolVersion: 1, type: 'clip.result', payload: { requestId: message.payload.requestId, ok: true, itemId: 'not-saved' } })
    } }
    await sendClipSave({
      ...(options.vaultId ? { vaultId: options.vaultId } : {}),
      requestId: options.requestId ?? randomUUID(),
      mode: capture.mode,
      url: capture.url,
      capturedAt: capture.capturedAt,
      author: capture.author, published: capture.published, site: capture.site, lang: capture.lang, dir: capture.dir,
      markdown: capture.markdown,
      title: (options.title ?? capture.title).trim(),
      tags: options.tags ?? [],
      category: options.category?.trim() || undefined,
      targetFolder: options.targetFolder || undefined,
    }, { api }).catch((error) => { if (!sent.length) throw error })
    const frames = sent.map((message) => {
      const data = Buffer.from(JSON.stringify(message))
      const head = Buffer.alloc(4)
      head.writeUInt32LE(data.length)
      return Buffer.concat([head, data])
    })
    return { payload: sent[0].payload, sent, frames, capture }
  } finally {
    await page.close()
  }
}

const TYPES = { '.html': 'text/html; charset=utf-8', '.png': 'image/png', '.jpg': 'image/jpeg', '.svg': 'image/svg+xml',
  '.json': 'application/json', '.css': 'text/css', '.js': 'text/javascript' }

/** Serves `dir` on 127.0.0.1. `port` 0 takes a free one. */
export async function serve(dir, port = 0) {
  const base = resolve(dir)
  const server = createServer((request, response) => {
    let path = resolve(base, '.' + decodeURIComponent(new URL(request.url, 'http://x').pathname))
    if (path !== base && !path.startsWith(base + sep)) return response.writeHead(403).end()
    if (existsSync(path) && statSync(path).isDirectory()) path = join(path, 'index.html')
    if (!existsSync(path)) return response.writeHead(404).end()
    response.writeHead(200, { 'content-type': TYPES[extname(path)] ?? 'application/octet-stream', 'cache-control': 'no-store' })
    createReadStream(path).pipe(response)
  }).listen(port, '127.0.0.1')
  await once(server, 'listening')
  return {
    url: `http://127.0.0.1:${server.address().port}/`,
    close: () => new Promise((done) => { server.closeAllConnections(); server.close(done) }),
  }
}

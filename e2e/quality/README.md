# Clip quality: the input half

Three made-up article pages and a harness that clips them with the browser extension's own code, so the result can be sent to the desktop app and compared with the page.

- `pages/<engineering|magazine|arabic>/index.html`: the page as a site would serve it, junk included; all files are local.
- `pages/<name>/expect.json`: what a clip of that page must have (title, headings, exact code, tables, pictures, quotes, sentences) and must not have (`mustNotContain`, `junkPictures`). Table `rows` count the header row; `cells[].row` 0 is the first row.
- `make-pictures.mjs`: draws the pictures (`node e2e/quality/make-pictures.mjs`); each has its own colours, shape and label.
- `extract.mjs`: `extract(browser, pageUrl, options)` returns `{ payload, sent, frames, capture }`; `serve(dir, port?)` returns `{ url, close }`.
- `markdown-facts.mjs`: reads headings, code blocks, tables, pictures, quotes and lists out of a Markdown clip.
- `extract.test.mjs`: clips the three pages and checks them against `expect.json`.

Run: `node --test e2e/quality/extract.test.mjs` (needs Edge; nothing is installed, no app is started, nothing outside this folder is written).

How `extract` reaches the extension: it builds `apps/extension/src/content.ts` and `src/capture.ts` in memory with the flags of `npm run bundle:capture`, puts them into an isolated world of the page (as `chrome.scripting.executeScript` does) and runs the expression the worker runs, `clipperFeedCapture.convertCapture(clipperFeedReadPage(mode), mode)`. The result goes through the extension's `sendClipSave` (`src/bridge.ts`) with a recording stand-in for `chrome.runtime.sendNativeMessage`, so the envelope and the size checks are the extension's. Only the few lines that copy the popup's fields into the payload (`clipPayload` in `popup.ts`, `runAction` in `background.ts`) are repeated in `extract.mjs`.

Pictures travel as absolute URLs inside `payload.markdown`: keep `serve()` running while the app shows the clip.

`knownLoss` in `extract.test.mjs` lists what the extraction loses today. Those checks still run and show as `⚠ … # knownLoss` with the evidence at the end; one that starts to pass fails the run until it is taken off the list.

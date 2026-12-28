// What the PDF preview really shows. Its sheets are sandboxed frames the page cannot look into, so a test
// looks at them the way a person does: a picture of each sheet, and how much of it is ink. A blank sheet
// has none. Used by the window tests that open the Clip to PDF window; no test of its own.
import assert from "node:assert/strict";

/** The dark dots of one element as it is on the screen now, and all its dots. */
export async function inkOf(sheet) {
  const png = (await sheet.screenshot()).toString("base64");
  const lab = await sheet.page().context().browser().newPage();
  try {
    return await lab.evaluate(async (data) => {
      const image = new Image();
      image.src = "data:image/png;base64," + data;
      await image.decode();
      const canvas = new OffscreenCanvas(image.width, image.height), pen = canvas.getContext("2d");
      pen.drawImage(image, 0, 0);
      const dots = pen.getImageData(0, 0, image.width, image.height).data;
      let dark = 0;
      for (let i = 0; i < dots.length; i += 4) if (dots[i] * 0.299 + dots[i + 1] * 0.587 + dots[i + 2] * 0.114 < 128) dark++;
      return { dark, all: dots.length / 4 };
    }, png);
  } finally { await lab.close(); }
}

/** How many sheets a person can see: in the page, with a size, and not transparent. */
export const sheetsShown = (preview) => preview.locator(".pdf-paper iframe").evaluateAll((frames) => frames.filter((frame) => {
  const box = frame.getBoundingClientRect();
  return box.width > 0 && box.height > 0 && Number(getComputedStyle(frame.parentElement).opacity) > 0;
}).length);

/** Makes the hub's answer with the pages take `ms`, so the loading state is there to be seen and not passed by chance. 0: no longer. */
export const slowPages = (page, ms) => page.evaluate((wait) => {
  const api = window.__TAURI_INTERNALS__;
  if (window.__pagesWait === undefined) {
    const original = api.invoke;
    api.invoke = async (name, ...rest) => {
      if (name === "pdf_pages" && window.__pagesWait) await new Promise((done) => setTimeout(done, window.__pagesWait));
      return original(name, ...rest);
    };
  }
  window.__pagesWait = wait;
}, ms);

/** The preview (`.pdf-preview`) is preparing its pages: it says so to assistive technology and in words, and shows no sheet. */
export async function preparing(preview) {
  await preview.waitFor();
  assert.equal(await preview.getAttribute("aria-busy"), "true", "the preview says it is busy while the pages are prepared");
  assert.match(await preview.getByRole("status").innerText(), /^Preparing pages/);
  assert.equal(await sheetsShown(preview), 0, "no sheet is shown while the pages are prepared");
}

/** The preview says it is ready, and it is: every named sheet is on the screen with something painted on it. */
export async function painted(preview, titles, paper) {
  await preview.and(preview.page().locator("[aria-busy=false]")).waitFor();
  assert.match(await preview.getByRole("status").innerText(), new RegExp("^\\d+ pages? · " + paper + "$"));
  assert.equal(await preview.locator(".pdf-paper iframe").evaluateAll((frames) => frames.map((frame) => frame.title).join()), titles.join());
  assert.equal(await sheetsShown(preview), titles.length, "every sheet is shown");
  for (const title of titles) {
    const { dark, all } = await inkOf(preview.locator(`iframe[title="${title}"]`));
    assert.ok(all > 10000, `${title}: the sheet has a size (${all} dots)`);
    assert.ok(dark >= 40 && dark < all / 2, `${title}: something is painted on the sheet (${dark} dark dots of ${all})`);
  }
}

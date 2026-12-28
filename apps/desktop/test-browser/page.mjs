// Shared by the editor's browser tests: one dev server and one headless Edge for all of them.
import { after, before } from "node:test";
import { start } from "./serve.mjs";

let app;
before(async () => { app = await start(); }, { timeout: 180_000 });
after(async () => { await app?.stop(); });

/** Open the editor page. Returns helpers that read and drive it the way a person would. */
export async function open(query = "", size = { width: 1280, height: 800 }) {
  const context = await app.browser.newContext({ viewport: size, permissions: ["clipboard-read", "clipboard-write"] });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await page.goto(app.url("test-pages/editor.html?" + query));
  await page.waitForSelector(".cm-content", { timeout: 60_000 });
  await page.waitForFunction(() => window.editor?.current);
  const value = () => page.evaluate(() => window.editor.current.getValue());
  const note = (name) => page.evaluate((key) => window.notes[key], name);
  const doc = () => page.evaluate(() => window.cfeView().state.doc.toString());
  const head = () => page.evaluate(() => window.cfeView().state.selection.main.head);
  /** Put the caret before (or after) the first place `text` is found in the document. */
  const caret = async (text, afterIt = false, nth = 0) => {
    await page.evaluate(([needle, end, skip]) => {
      const view = window.cfeView();
      const all = view.state.doc.toString();
      let at = -1;
      for (let i = 0; i <= skip; i++) at = all.indexOf(needle, at + 1);
      if (at < 0) throw new Error("not in the note: " + needle);
      view.dispatch({ selection: { anchor: at + (end ? needle.length : 0) }, scrollIntoView: true });
      view.focus();
    }, [text, afterIt, nth]);
    await page.waitForTimeout(30);
  };
  /** Select the first place `text` is found. */
  const select = async (text) => {
    await page.evaluate((needle) => {
      const view = window.cfeView();
      const at = view.state.doc.toString().indexOf(needle);
      if (at < 0) throw new Error("not in the note: " + needle);
      view.dispatch({ selection: { anchor: at, head: at + needle.length }, scrollIntoView: true });
      view.focus();
    }, text);
    await page.waitForTimeout(30);
  };
  const ime = async (text) => {
    const cdp = await context.newCDPSession(page);
    for (let i = 1; i <= text.length; i++) await cdp.send("Input.imeSetComposition", { text: text.slice(0, i), selectionStart: i, selectionEnd: i });
    await cdp.send("Input.insertText", { text });
    await cdp.detach();
    await page.waitForTimeout(30);
  };
  const close = async () => { await context.close(); if (errors.length) throw new Error("page errors: " + errors.join("; ")); };
  return { page, context, value, note, doc, head, caret, select, ime, close, errors };
}

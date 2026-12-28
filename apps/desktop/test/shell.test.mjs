// The rules of the new frame, taken from the real modules: tabs and panes, shortcuts, the registry,
// what is remembered, right-to-left text, the fence around the old stylesheet, and colour contrast.
import assert from "node:assert/strict";
import { mkdirSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { build } from "esbuild";

const here = dirname(fileURLToPath(import.meta.url));
const outfile = resolve(here, "generated", "shell.mjs");
mkdirSync(dirname(outfile), { recursive: true });
await build({ stdin: { resolveDir: resolve(here, "../src"), contents: `
  export * as L from "./shell/layout";
  export * as K from "./shell/keys";
  export * as R from "./shell/registry";
  export * as S from "./shell/storage";
  export { dirOf, isRtl, bidi } from "./ui/bidi";
  export { ICONS } from "./ui/icons";
  export { listCount, plural } from "./ui/InfiniteList";
` }, bundle: true, format: "esm", platform: "node", outfile, packages: "external", jsx: "automatic", logLevel: "silent" });
const { L, K, R, S, dirOf, isRtl, bidi, ICONS, listCount, plural } = await import(pathToFileURL(outfile));

test("restoring a library tab never restores a destructive selection", () => {
  const saved = L.defaultLayout([L.loc("clips.library", { q: "Rust", picking: true, sel: ["old"] })]);
  assert.deepEqual(L.curLoc(L.restore(saved, () => true)).params, { q: "Rust", picking: false, sel: [] });
});

const home = () => L.defaultLayout([L.loc("home"), L.loc("clips"), L.loc("canvas")]);
const titles = (layout, pane = 0) => layout.panes[pane].tabs.map((tab) => L.locOf(tab).view + (tab.pinned ? "*" : ""));
const any = () => true;

test("a vault starts with its home pages, the first pinned and in front", () => {
  const layout = home();
  assert.deepEqual(titles(layout), ["home*", "clips", "canvas"]);
  assert.equal(L.curLoc(layout).view, "home");
  assert.equal(L.defaultLayout().panes[0].tabs[0].pinned, false);
});

test("going somewhere adds a step, and back and forward walk the steps", () => {
  let layout = L.focusTab(home(), 0, "t2");
  layout = L.navigate(layout, L.loc("clips", { folder: "Rust" }));
  layout = L.navigate(layout, L.loc("clip", { id: "c1" }));
  assert.equal(L.curTab(layout).hist.length, 3);
  layout = L.back(layout);
  assert.deepEqual(L.curLoc(layout).params, { folder: "Rust" });
  assert.ok(L.canForward(L.curTab(layout)));
  // A new step from the middle drops what was ahead.
  layout = L.navigate(layout, L.loc("search"));
  assert.deepEqual(L.curTab(layout).hist.map((at) => at.view), ["clips", "clips", "search"]);
  assert.equal(L.forward(layout), layout);
  // Going to where the tab already is changes nothing.
  assert.equal(L.navigate(layout, L.loc("search")), layout);
});

test("a pinned tab stays where it is; the place opens in a new tab", () => {
  const layout = L.navigate(home(), L.loc("clip", { id: "c1" }));
  assert.deepEqual(titles(layout), ["home*", "clips", "canvas", "clip"]);
  assert.equal(L.curLoc(layout).view, "clip");
});

test("history is cut at its limit", () => {
  let layout = L.focusTab(home(), 0, "t2");
  for (let i = 0; i < 80; i++) layout = L.navigate(layout, L.loc("clip", { id: i }));
  assert.equal(L.curTab(layout).hist.length, L.LIMITS.history);
  assert.equal(L.curLoc(layout).params.id, 79);
});

test("showing a page reuses the tab that has it, front tabs first", () => {
  let layout = L.show(home(), L.loc("canvas"), (at) => at.view === "canvas");
  assert.equal(layout.panes[0].tabs.length, 3);
  assert.equal(L.curLoc(layout).view, "canvas");
  // Other parameters become a step in that tab.
  layout = L.show(layout, L.loc("clips", { folder: "Rust" }), (at) => at.view === "clips");
  assert.equal(L.curTab(layout).id, "t2");
  assert.equal(L.curTab(layout).hist.length, 2);
  // Nothing matches: a new tab.
  layout = L.show(layout, L.loc("clip", { id: "c9" }), (at) => at.view === "clip" && at.params.id === "c9");
  assert.equal(layout.panes[0].tabs.length, 4);
  // The empty "new tab" page is used up instead of leaving it behind.
  let fresh = L.openTab(home(), L.loc(L.NEW_TAB));
  fresh = L.show(fresh, L.loc("search"), (at) => at.view === "search");
  assert.deepEqual(titles(fresh), ["home*", "clips", "canvas", "search"]);
  assert.equal(L.curTab(fresh).hist.length, 1);
});

test("closing a tab shows its neighbour; the last tab leaves the new-tab page", () => {
  let layout = L.focusTab(home(), 0, "t2");
  layout = L.closeTab(layout, "t2");
  assert.equal(L.curLoc(layout).view, "canvas");
  layout = L.closeTab(L.closeTab(layout, "t3"), "t1");
  assert.deepEqual(titles(layout), [L.NEW_TAB]);
  assert.equal(L.closeTab(layout, "nope"), layout);
});

test("close others keeps the tab and the pinned ones", () => {
  const layout = L.closeOthers(L.openTab(home(), L.loc("search")), "t3");
  assert.deepEqual(titles(layout), ["home*", "canvas"]);
  assert.equal(layout.panes[0].active, "t3");
});

test("pinning moves a tab to the front group, unpinning behind it", () => {
  let layout = L.togglePin(home(), "t3");
  assert.deepEqual(titles(layout), ["home*", "canvas*", "clips"]);
  layout = L.togglePin(layout, "t1");
  assert.deepEqual(titles(layout), ["canvas*", "home", "clips"]);
});

test("tabs move by drag and by keyboard, and pinned ones keep the front", () => {
  let layout = L.moveTab(home(), "t3", 0, "t2");
  assert.deepEqual(titles(layout), ["home*", "canvas", "clips"]);
  layout = L.moveTab(layout, "t3", 0, null);
  assert.deepEqual(titles(layout), ["home*", "clips", "canvas"]);
  // Dropping a plain tab before the pinned one puts it right after the pinned group.
  assert.deepEqual(titles(L.moveTab(layout, "t3", 0, "t1")), ["home*", "canvas", "clips"]);
  assert.deepEqual(titles(L.nudgeTab(layout, "t3", -1)), ["home*", "canvas", "clips"]);
  assert.equal(L.nudgeTab(layout, "t2", -1), layout, "a plain tab does not jump over a pinned one");
  assert.equal(L.nudgeTab(layout, "t3", 1), layout);
  assert.equal(L.moveTab(layout, "t2", 0, "t2"), layout);
});

test("split opens a second pane on the same place; with two panes it sends the tab over", () => {
  let layout = L.split(L.focusTab(home(), 0, "t2"), "col");
  assert.equal(layout.panes.length, 2);
  assert.equal(layout.splitDir, "col");
  assert.equal(layout.cur, 1);
  assert.equal(L.curLoc(layout).view, "clips");
  assert.notEqual(L.curTab(layout).id, "t2");
  // The only tab of a pane cannot be sent away.
  assert.equal(L.split(layout), layout);
  layout = L.split({ ...layout, cur: 0 });
  assert.deepEqual(titles(layout, 0), ["home*", "canvas"]);
  assert.equal(layout.cur, 1);
  assert.equal(L.curTab(layout).id, "t2");
  // Dragging the last tab out of a pane closes that pane.
  let one = L.moveTab(layout, "t2", 0, null);
  one = L.moveTab(one, L.curPane({ ...one, cur: 1 }).tabs[0].id, 0, null);
  assert.equal(one.panes.length, 1);
  assert.equal(one.cur, 0);
});

test("closing a pane keeps its tabs, and closing its last tab closes the pane", () => {
  const two = L.split(home());
  const joined = L.closePane(two);
  assert.equal(joined.panes.length, 1);
  assert.equal(joined.panes[0].tabs.length, 4);
  assert.equal(joined.panes[0].tabs[0].pinned, true);
  const gone = L.closeTab(two, L.curTab(two).id);
  assert.equal(gone.panes.length, 1);
  assert.equal(gone.cur, 0);
});

test("stacking, cycling and sizes", () => {
  let layout = L.toggleStack(home());
  assert.equal(layout.panes[0].stacked, true);
  layout = L.cycleTab(layout, -1);
  assert.equal(L.curLoc(layout).view, "canvas");
  assert.equal(L.curLoc(L.cycleTab(layout, 1)).view, "home");
  assert.equal(L.setSide(layout, "left", { w: 20 }).left.w, 200);
  assert.equal(L.setSide(layout, "right", { w: 2000 }).right.w, 440);
  assert.equal(L.setRatio(layout, 0.9).ratio, 0.75);
  assert.equal(L.setPeekWidth(layout, 5).peekW, 30);
  assert.equal(L.setOpen(layout, "a", true).open.a, true);
  assert.equal(L.setOpen(L.setOpen(layout, "a", true), "a", true).open.a, true);
});

test("the side page belongs to the step, and can become a tab", () => {
  let layout = L.focusTab(home(), 0, "t2");
  layout = L.setPeek(layout, "t2", L.loc("clip", { id: "c1" }));
  assert.equal(L.curTab(layout).hist.length, 1);
  assert.equal(L.curLoc(layout).peek.params.id, "c1");
  layout = L.setPeek(layout, "t2", L.loc("clip", { id: "c2" }));
  const tabbed = L.peekToTab(layout, "t2", (at) => at.view === "clip" && at.params.id === "c2");
  assert.equal(tabbed.panes[0].tabs.length, 4);
  assert.equal(L.curLoc(tabbed).params.id, "c2");
  assert.equal(L.locOf(tabbed.panes[0].tabs[1]).peek, undefined);
  assert.equal(L.locOf(L.findTab(L.setPeek(layout, "t2", null), "t2")[1]).peek, undefined);
});

test("parameters compare by value", () => {
  assert.ok(L.sameParams({ a: 1, b: { c: [1, 2] } }, { b: { c: [1, 2] }, a: 1 }));
  assert.ok(L.sameParams({ a: 1, b: undefined }, { a: 1 }));
  assert.ok(!L.sameParams({ a: [1] }, { a: { 0: 1 } }));
  assert.ok(!L.sameLoc(L.loc("a"), { ...L.loc("a"), peek: L.loc("b") }));
});

test("a kept layout comes back as it was", () => {
  let layout = L.split(L.navigate(L.focusTab(home(), 0, "t2"), L.loc("clip", { id: "c1" })));
  layout = L.setTitle(L.setSide(L.setOpen(layout, "tree:x", true), "left", { w: 300, open: false }), "t2", "A clip");
  const back = L.restore(JSON.parse(JSON.stringify(layout)), any);
  assert.deepEqual(back, layout);
  // New tabs get ids that are not in use.
  assert.ok(!back.panes.flatMap((pane) => pane.tabs).some((tab) => tab.id === L.curTab(L.openTab(back, L.loc("x"))).id));
});

test("a kept layout that is damaged or names unknown pages is repaired", () => {
  assert.equal(L.restore(null, any), null);
  assert.equal(L.restore({ v: 2, panes: [] }, any), null);
  assert.equal(L.restore({ v: 1, panes: [{ tabs: [{ id: "t1", hist: [{ view: "gone", params: {} }], pos: 0 }] }] }, (view) => view !== "gone"), null);
  const raw = { v: 1, cur: 5, ratio: 9, splitDir: "x", seq: "no", left: { w: 9999, open: "yes" }, open: { a: true, b: "x" }, panes: [
    { active: "zz", tabs: [
      { id: "t1", pinned: false, pos: 1, title: "Old title", hist: [{ view: "clips", params: {} }, { view: "gone", params: {} }] },
      { id: "t1", pinned: true, pos: 7, hist: [{ view: "home", params: {}, peek: { view: "gone", params: {} } }] },
      { id: "t9", hist: "bad" }, null] },
    { tabs: [] }, "junk"] };
  const layout = L.restore(raw, (view) => view !== "gone");
  assert.equal(layout.panes.length, 1);
  assert.deepEqual(titles(layout), ["home*", "clips"]);
  assert.equal(layout.cur, 0);
  assert.equal(layout.ratio, 0.75);
  assert.equal(layout.left.w, 440);
  assert.equal(layout.left.open, true);
  assert.deepEqual(layout.open, { a: true });
  const [pinned, plain] = layout.panes[0].tabs;
  assert.equal(L.locOf(pinned).peek, undefined);
  assert.equal(plain.title, undefined, "the title belonged to the step that is gone");
  assert.notEqual(pinned.id, plain.id);
  assert.equal(layout.panes[0].active, pinned.id);
});

test("shortcuts have one spelling, and key presses map to it", () => {
  assert.equal(K.canonical("shift+ctrl+f"), "Ctrl+Shift+F");
  assert.equal(K.canonical("Alt+←"), "Alt+ArrowLeft");
  assert.equal(K.canonical("Ctrl+\\"), "Ctrl+\\");
  assert.equal(K.canonical("cmd+,"), "Ctrl+,");
  assert.equal(K.canonical("/"), "/");
  assert.equal(K.canonical("Ctrl++"), "Ctrl++");
  const press = (key, mods = {}) => K.fromEvent({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...mods });
  assert.equal(press("f", { ctrlKey: true, shiftKey: true }), "Ctrl+Shift+F");
  assert.equal(press("ArrowLeft", { altKey: true }), "Alt+ArrowLeft");
  assert.equal(press("?", { shiftKey: true }), "?");
  assert.equal(press("J", { shiftKey: true }), "Shift+J");
  assert.equal(press("Tab", { ctrlKey: true, shiftKey: true }), "Ctrl+Shift+Tab");
  assert.equal(press("Control", { ctrlKey: true }), "");
  assert.equal(press("p", { metaKey: true }), "Ctrl+P");
  assert.equal(K.pretty("Alt+ArrowLeft"), "Alt+←");
});

test("commands are found by key, respect typing and `when`, and can be given other keys", () => {
  K.resetCommands();
  let ran = [];
  K.registerCommand({ id: "a.find", title: "Find", keys: ["Ctrl+Shift+F", "/"], run: () => ran.push("find") });
  const off = K.registerCommand({ id: "a.split", title: "Split", keys: "ctrl+\\", when: () => ran.length < 2, run: () => ran.push("split") });
  assert.equal(K.commandFor("/", false).id, "a.find");
  assert.equal(K.commandFor("/", true), undefined, "plain keys do not fire while typing");
  assert.equal(K.commandFor("Ctrl+Shift+F", true).id, "a.find");
  assert.equal(K.commandFor("Ctrl+\\", false).id, "a.split");
  assert.equal(K.runCommand("a.split"), true);
  assert.equal(K.runCommand("a.find"), true);
  assert.equal(K.runCommand("a.split"), false, "`when` holds it back");
  assert.equal(K.commandFor("Ctrl+\\", false), undefined);
  assert.equal(K.runCommand("nope"), false);
  assert.deepEqual(K.conflicts(), []);
  K.setKeys("a.split", ["/"]);
  assert.deepEqual(K.conflicts(), [["/", ["a.find", "a.split"]]]);
  assert.deepEqual(K.keyOverrides(), { "a.split": ["/"] });
  K.setKeys("a.split", null);
  K.loadKeyOverrides({ "a.find": ["F3"], junk: "x" });
  assert.deepEqual(K.keysOf(K.listCommands()[0]), ["F3"]);
  assert.equal(K.commandFor("F3", true).id, "a.find", "function keys work while typing");
  off();
  assert.deepEqual(K.listCommands().map((command) => command.id), ["a.find"]);
  K.resetCommands();
});

test("the registry orders entries, replaces by id, and tells its listeners", () => {
  const registry = R.createRegistry();
  let calls = 0;
  registry.subscribe(() => calls++);
  registry.add({ id: "b", order: 20 });
  const first = { id: "a", order: 30 };
  const off = registry.add(first);
  registry.add({ id: "c" });
  assert.deepEqual(registry.all().map((item) => item.id), ["b", "a", "c"]);
  registry.add({ id: "a", order: 5, mine: true });
  assert.deepEqual(registry.all().map((item) => item.id), ["a", "b", "c"]);
  off();
  assert.equal(registry.get("a").mine, true, "removing an entry that was replaced leaves the new one");
  assert.equal(calls, 4);
});

test("a page decides when an open tab is the same thing", () => {
  R.resetRegistries();
  R.registerPage({ id: "x.home", title: "Home", icon: "today", component: () => null });
  R.registerPage({ id: "x.clip", title: (params) => "Clip " + params.id, icon: (params) => params.own ? "edit" : "clip", component: () => null, same: (a, b) => a.id === b.id });
  assert.ok(R.matcher(L.loc("x.home", { a: 1 }))(L.loc("x.home", { a: 2 })), "a page without `same` exists once");
  assert.ok(R.matcher(L.loc("x.clip", { id: 1 }))(L.loc("x.clip", { id: 1, mode: "edit" })));
  assert.ok(!R.matcher(L.loc("x.clip", { id: 1 }))(L.loc("x.clip", { id: 2 })));
  assert.ok(!R.matcher(L.loc("x.clip", { id: 1 }))(L.loc("x.home", { id: 1 })));
  assert.equal(R.pageTitle(L.loc("x.clip", { id: 7 })), "Clip 7");
  assert.equal(R.pageIcon(L.loc("x.clip", { own: true })), "edit");
  assert.equal(R.pageTitle(L.loc("gone")), "Not available");
  assert.ok(ICONS[R.pageIcon(L.loc("gone"))]);
  R.resetRegistries();
});

test("what is remembered is kept per vault", async () => {
  const store = S.memoryStore();
  await store.write("vault-a", "layout", { v: 1 });
  await store.write("vault-b", "layout", { v: 2 });
  assert.deepEqual(await store.read("vault-a", "layout"), { v: 1 });
  assert.deepEqual(await store.read("vault-b", "layout"), { v: 2 });
  assert.equal(await store.read("vault-c", "layout"), null);
  await store.remove("vault-a");
  assert.equal(await store.read("vault-a", "layout"), null);
  assert.deepEqual(await store.read("vault-b", "layout"), { v: 2 });
  // A vault whose id looks like part of another's does not share its data.
  await store.write("a", "layout", 1);
  await store.write("a/b", "layout", 2);
  await store.remove("a");
  assert.equal(await store.read("a/b", "layout"), 2);
});

test("quick changes are written once, and flush writes at once", async () => {
  const written = [];
  const save = S.saver((value) => { written.push(value); }, 20);
  save.save(1); save.save(2); save.save(3);
  assert.deepEqual(written, []);
  await new Promise((done) => setTimeout(done, 60));
  assert.deepEqual(written, [3]);
  save.save(4);
  save.flush();
  assert.deepEqual(written, [3, 4]);
  save.save(5);
  save.cancel();
  save.flush();
  assert.deepEqual(written, [3, 4]);
  // flush answers when a slow store (the vault's database) has the change, and a store that fails does not throw.
  const slow = [];
  const later = S.saver((value) => new Promise((done) => setTimeout(() => { slow.push(value); done(); }, 30)), 500);
  later.save("tabs");
  const wait = later.flush();
  assert.deepEqual(slow, []);
  await wait;
  assert.deepEqual(slow, ["tabs"]);
  const broken = S.saver(() => Promise.reject(new Error("locked")), 500);
  broken.save(1);
  await broken.flush();
  await later.flush();
});

test("text direction follows the first strong letter", () => {
  assert.equal(dirOf("ملفّاتك لك"), "rtl");
  assert.equal(dirOf("Rust ملفات"), "ltr");
  assert.equal(dirOf("2026 — مدونة المدار"), "rtl");
  assert.equal(dirOf("שלום"), "rtl");
  assert.equal(dirOf("123"), "ltr");
  assert.ok(!isRtl(""));
  assert.deepEqual(bidi("عربي"), { dir: "rtl", lang: "ar" });
  assert.deepEqual(bidi("English"), {});
});

test("list counts read well", () => {
  assert.equal(listCount(30, 412, "clips"), "30 of 412 clips");
  assert.equal(listCount(1, 1, "results"), "1 result");
  assert.equal(listCount(5000, 5000, "clips"), "5,000 clips");
  assert.equal(plural(0, "clips"), "0 clips");
});

/* ---------- colours ---------- */
const tokens = readFileSync(resolve(here, "../src/styles/tokens.css"), "utf8");
const theme = (name) => Object.fromEntries([...tokens.split(`html[data-theme="${name}"]{`)[1].split("}")[0].matchAll(/--([\w-]+):\s*(#[0-9a-f]{6})\b/g)].map((m) => [m[1], m[2]]));
const lum = (hex) => { const [r, g, b] = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((c) => c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const contrast = (a, b) => { const [hi, lo] = [lum(a), lum(b)].sort((x, y) => y - x); return (hi + 0.05) / (lo + 0.05); };
// [text, background, least ratio]: 4.5 for text, 3 for the edges of controls and focus rings.
const pairs = [
  ["control", "bg", 3], ["control", "bg2", 3], ["control", "bg3", 3],
  ["text", "bg", 4.5], ["text", "bg2", 4.5], ["text", "bg3", 4.5], ["text", "hover", 4.5], ["text", "press", 4.5],
  ["text2", "bg", 4.5], ["text2", "bg2", 4.5], ["text2", "bg3", 4.5], ["text2", "hover", 4.5],
  ["text3", "bg", 4.5], ["text3", "bg2", 4.5], ["text3", "bg3", 4.5], ["text3", "hover", 4.5],
  ["accent-text", "bg", 4.5], ["accent-text", "bg2", 4.5], ["accent-text", "accent-soft", 4.5], ["on-accent", "accent", 4.5], ["on-accent", "accent-h", 4.5],
  ["danger", "bg", 4.5], ["danger", "danger-soft", 4.5], ["warn", "bg", 4.5], ["warn", "bg3", 4.5], ["warn", "warn-soft", 4.5],
  ["mark-text", "mark", 4.5], ["tip-text", "tip-bg", 4.5],
  ["text", "c-eng-s", 4.5], ["text", "c-des-s", 4.5], ["text", "c-res-s", 4.5], ["text", "c-ar-s", 4.5], ["text", "c-none-s", 4.5],
  ["accent", "bg", 3], ["accent", "bg2", 3], ["accent", "bg3", 3], ["sw-off", "bg", 3], ["sw-off", "bg2", 3],
  ["c-eng", "bg2", 3], ["c-des", "bg2", 3], ["c-res", "bg2", 3], ["c-ar", "bg2", 3], ["c-none", "bg2", 3],
];
for (const name of ["light", "dark"]) test(`the ${name} theme meets WCAG AA`, () => {
  const t = theme(name);
  const low = pairs.map(([fg, bg, least]) => [fg, bg, least, t[fg] && t[bg] ? contrast(t[fg], t[bg]) : 0]).filter(([, , least, ratio]) => ratio < least);
  assert.deepEqual(low.map(([fg, bg, least, ratio]) => `${fg} on ${bg}: ${ratio.toFixed(2)} < ${least}`), []);
});

test("both themes define the same tokens", () => {
  assert.deepEqual(Object.keys(theme("light")).sort(), Object.keys(theme("dark")).sort());
});

test("every icon draws something and none carries script", () => {
  for (const [name, svg] of Object.entries(ICONS)) {
    assert.match(svg, /^<(path|circle|rect|g)\b/, name);
    assert.ok(!/script|on\w+=|href/i.test(svg), name);
  }
  for (const used of ["today", "clip", "feed", "search", "settings", "folder", "folderPlus", "vault", "pin", "split", "splitD", "stack", "sideL", "sideR", "back", "fwd", "fit", "x", "plus", "more", "chevR", "chevD", "chevU", "chevL", "kbd", "moon", "warn", "check"])
    assert.ok(ICONS[used], used);
});

test("the layout saver writes one after the other, and flush waits for the write that is on its way and for what came after", async () => {
  const log = [];
  let running = 0, most = 0;
  const slow = S.saver(async (value) => {
    running += 1; most = Math.max(most, running);
    log.push("start " + value);
    await new Promise((done) => setTimeout(done, 40));
    log.push("end " + value);
    running -= 1;
  }, 10);
  slow.save("a");
  await new Promise((done) => setTimeout(done, 25)); // the timer has started the write of "a"
  assert.deepEqual(log, ["start a"]);
  // The window is asked to write everything now: nothing new is waiting, but "a" is not in the store yet.
  let answered = false;
  const first = slow.flush().then(() => { answered = true; });
  await Promise.resolve();
  assert.equal(answered, false, "flush does not answer while a write is on its way");
  await first;
  assert.deepEqual(log, ["start a", "end a"]);
  // A newer layout while a write runs: it waits its turn, and flush answers after it, not before.
  slow.save("b");
  await new Promise((done) => setTimeout(done, 25));
  slow.save("c");
  await slow.flush();
  assert.deepEqual(log, ["start a", "end a", "start b", "end b", "start c", "end c"]);
  assert.equal(most, 1, "two writes of the whole layout never overlap");
  // A store that fails does not stop the next write.
  let fail = true;
  const shaky = S.saver(async (value) => { if (fail) { fail = false; throw new Error("locked"); } log.push("kept " + value); }, 10);
  shaky.save(1);
  await shaky.flush();
  shaky.save(2);
  await shaky.flush();
  assert.equal(log.at(-1), "kept 2");
});

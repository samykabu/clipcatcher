// The frame on its own, with made-up pages and data, for the browser tests in test/shell-ui.test.mjs and for
// comparing with the design (test-pages/shell-shots.mjs). Not part of the app. It is also a worked example of
// everything a part can do: read it beside plan/cutting-mat-frontend.md.
//   ?theme=light|dark   ?demo=home|split|down|stack|right|peek|states|many   ?keep=1 (remember in localStorage)
import { useState } from "react";
import { createRoot } from "react-dom/client";
import "../src/styles/index.css";
import { Banner, Button, Card, Checkbox, Chip, Dialog, EmptyState, ErrorState, Field, Icon, IconButton, InfiniteList, Labeled, LoadingCards, Segmented, Switch, Tag, Tree,
  ask, confirm, listCount, openMenu, toast, usePaging } from "../src/ui/index";
import type { TreeNode } from "../src/ui/index";
import { Crumb, PageActions, PeekNav, RightPanel, Shell, StatusItem, leftPanels, memoryStore, newItems, registerCommand, registerPage, ribbonActions, rightPanels,
  setShellStore, setTheme, setVaultSlot, shell, sidebarSections, startShell, statusItems, useKeys, useLayout, useOpen, usePage, usePageTitle, useUnsaved } from "../src/shell/index";
import type { PageProps } from "../src/shell/index";

const query = new URLSearchParams(location.search);
setTheme(query.get("theme") === "dark" ? "dark" : "light");
if (!query.get("keep")) setShellStore(memoryStore());
startShell();

/* ---------- made-up data ---------- */
const titles = ["Your files should outlive the app", "Merging edits without a server", "How two copies agree", "Offline is a normal state", "Conflict-free does not mean carefree",
  "Notes that survive a new laptop", "What borrow checking teaches about ownership", "SQLite as a document format", "ملفّاتك لك، فلا تتركها رهينة تطبيق"];
const clips = Array.from({ length: 465 }, (_, i) => ({ id: "c" + (i + 1), title: i < titles.length ? titles[i]! : `Field test ${i + 1}: plain text journals`,
  text: "Most apps ask you to trust them with your work. The better ones hand it back in a form you can read without them.", folder: i < 9 ? "Engineering / Local-first" : "Research / Archive" }));
let folders: { id: string; name: string; parent: string | null; count: number }[] = [
  { id: "inbox", name: "Inbox", parent: null, count: 6 }, { id: "eng", name: "Engineering", parent: null, count: 23 }, { id: "rust", name: "Rust", parent: "eng", count: 9 },
  { id: "db", name: "Databases", parent: "eng", count: 5 }, { id: "lf", name: "Local-first", parent: "eng", count: 9 }, { id: "des", name: "Design", parent: null, count: 11 },
  { id: "res", name: "Research", parent: null, count: 420 }, { id: "habits", name: "Reading habits", parent: "res", count: 8 }, { id: "arch", name: "Archive", parent: "res", count: 412 },
  { id: "ar", name: "قراءات عربية", parent: null, count: 3 }];
const files: Record<string, string[]> = { lf: titles.slice(0, 9), arch: ["A week with plain text journals", "Field test: plain text journals", "Journals, a year on", "What I stopped tracking", "Margins", "Slow notes", "Index cards"] };
const feeds = [{ id: "rw", name: "Rust Weekly", cat: "eng", unread: 5 }, { id: "sd", name: "Small Databases", cat: "eng", unread: 4 }, { id: "qi", name: "Quiet Interfaces", cat: "des", unread: 3 },
  { id: "md", name: "مدونة المدار", cat: "ar", unread: 2 }, { id: "sp", name: "Sync Papers", cat: "res", unread: 0 }];
const cats = [{ id: "eng", name: "Engineering" }, { id: "des", name: "Design" }, { id: "res", name: "Research" }, { id: "ar", name: "عربي" }];
const bump = { fns: new Set<() => void>(), now() { this.fns.forEach((fn) => fn()); } };
const useData = () => { const [, set] = useState(0); useState(() => { const fn = () => set((n) => n + 1); bump.fns.add(fn); return fn; }); };

/* ---------- pages ---------- */
function Home() {
  const [seg, setSeg] = useState<"10" | "20" | "40">("20");
  const [on, setOn] = useState(true), [checked, setChecked] = useState(false), [dialog, setDialog] = useState(false), [draft, setDraft] = useState("");
  useUnsaved(draft ? "Save or clear your draft first." : null);
  return <div className="content"><Crumb><Icon name="today" size={14} /><b>Home</b></Crumb>
    <div className="scroll" style={{ padding: "20px 28px" }}>
      <h1 style={{ font: "600 26px/1.2 var(--display)" }}>Your clips</h1>
      <p className="muted" style={{ marginBottom: 16 }}>Thursday 24 December · 465 clips in the <b>Personal</b> vault</p>
      <div className="row" style={{ flexWrap: "wrap", marginBottom: 14 }} data-demo="buttons">
        <Button kind="primary" icon="clip" onClick={() => toast(<>Saved <b>Offline is a normal state</b> to Local-first.</>, { undo: () => toast("Put back.") })}>Clip</Button>
        <Button icon="edit" onClick={() => setDialog(true)}>New note</Button><Button kind="quiet">Later</Button><Button kind="danger" icon="trash"
          onClick={() => void confirm({ title: "Remove the folder Rust?", body: "Its 9 clips move to Inbox. No file is deleted.", action: "Remove folder", danger: true }).then((yes) => { if (yes) toast("Removed Rust.", { undo: () => {} }); })}>Remove</Button>
        <Button size="sm" onClick={() => toast("Sync Papers could not be reached.", { bad: true, action: ["Show fix", () => shell.open("demo.states")] })}>Fail</Button>
        <Button size="lg" disabled>Disabled</Button>
        <IconButton icon="more" label="More" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget, [{ head: "Sort" }, { label: "Newest first", checked: true, run: () => {} },
          { label: "Oldest first", checked: false, run: () => {} }, "-", { label: "Rename", icon: "edit", keys: "F2", run: () => void ask({ title: "Rename view", label: "Name", action: "Rename", initial: "All clips" }).then((name) => name && toast(`Renamed to ${name}.`)) },
          { label: "Delete view", icon: "trash", danger: true, run: () => {} }])} />
      </div>
      <div className="row" style={{ flexWrap: "wrap", marginBottom: 14 }} data-demo="controls">
        <Segmented label="Time you have" value={seg} onChange={setSeg} options={[{ id: "10", label: "10 min" }, { id: "20", label: "20 min" }, { id: "40", label: "40 min" }]} />
        <Switch label="Only unread" on={on} onChange={setOn} /><Checkbox label="Pick" on={checked} onChange={setChecked} />
        <Chip>plain</Chip><Chip on onClick={() => {}}>Unread</Chip><Chip category="eng">Engineering</Chip><Chip category="ar">عربي</Chip><Chip kind="warn" icon="warn">moved</Chip><Chip kind="bad">failed</Chip>
        <Chip kind="dash" onRemove={() => {}} removeLabel="Remove filter">tag: rust</Chip><Tag name="local-first" onClick={() => {}} /><kbd>Ctrl+P</kbd>
        <Field icon="search" label="Filter" placeholder="Filter this view" style={{ width: 160 }} />
      </div>
      <div style={{ maxWidth: 360, marginBottom: 18 }}><Switch label="Show pictures" hint="Pictures come from the copy the app keeps." on={on} onChange={setOn}>Show pictures</Switch>
        <Labeled label="Draft" hint="While this holds text, the tab cannot be left."><input className="input" aria-label="Draft" value={draft} onChange={(event) => setDraft(event.target.value)} /></Labeled></div>
      <div className="cards" style={{ padding: 0 }}>{clips.slice(0, 4).map((clip, i) => <Card key={clip.id} title={clip.title} text={clip.text} clipped={i % 2 === 0} read={i === 3}
        picture={<svg viewBox="0 0 160 90"><rect width="160" height="90" fill="var(--bg3)" /><circle cx={40 + i * 20} cy="45" r="18" fill="var(--c-eng)" opacity=".5" /></svg>}
        meta={<><Icon name="folder" size={12} />{clip.folder}</>} onOpen={() => shell.open("demo.clip", { id: clip.id })} />)}</div>
    </div>
    <StatusItem>4 demo cards</StatusItem>
    {dialog && <Dialog title="New note" icon="edit" onClose={() => setDialog(false)} footer={<><span className="sp" /><Button onClick={() => setDialog(false)}>Cancel</Button>
      <Button kind="primary" onClick={() => { setDialog(false); toast("Note created in Inbox."); }}>Create</Button></>}>
      <Labeled label="Title"><input className="input" dir="auto" /></Labeled><Labeled label="Folder" hint="The next clip goes here too."><select className="select"><option>Inbox</option><option>Engineering / Local-first</option></select></Labeled></Dialog>}
  </div>;
}

function Clips({ params }: PageProps<{ folder?: string; open?: string }>) {
  const page = usePage();
  const all = params.folder ? clips.filter((clip) => clip.folder.endsWith(folders.find((f) => f.id === params.folder)?.name ?? "\u0000")) : clips;
  const { shown, more } = usePaging(all.length, 30, params.folder ?? "");
  const [busy, setBusy] = useState(false);
  const name = params.folder ? folders.find((f) => f.id === params.folder)?.name ?? "Clips" : "Clips";
  usePageTitle(name);
  const peekId = useLayout((l) => { const tab = l.panes.flatMap((p) => p.tabs).find((t) => t.id === page.tabId); return (tab?.hist[tab.pos]?.peek?.params.id as string | undefined) ?? null; });
  const at = all.findIndex((clip) => clip.id === peekId);
  const step = (by: 1 | -1) => { const next = all[at + by]; if (next) page.openPeek("demo.clip", { id: next.id }); };
  useKeys({ J: () => step(1), K: () => step(-1) });
  return <div className="content"><Crumb><button type="button" onClick={() => page.go({})}>Clips</button>{params.folder && <><Icon name="chevR" size={12} /><b dir="auto">{name}</b></>}</Crumb>
    <PageActions><span className="list-count">{listCount(shown, all.length, "clips")}</span></PageActions>
    <InfiniteList keepKey={`demo.clips:${page.tabId}:${params.folder ?? ""}`} shown={shown} total={all.length} noun="clips" busy={busy} label="Clips"
      onMore={() => { setBusy(true); return new Promise<void>((done) => setTimeout(() => { more(); setBusy(false); done(); }, 150)); }}>
      <div className="cards">{all.slice(0, shown).map((clip, i) => <div key={clip.id} data-idx={i} tabIndex={-1} style={{ display: "contents" }}><Card title={clip.title} text={clip.text} clipped open={clip.id === peekId}
        rtl={/[\u0600-\u06ff]/.test(clip.title)} meta={<><Icon name="folder" size={12} />{clip.folder}</>} onOpen={() => page.openPeek("demo.clip", { id: clip.id })}
        picture={<svg viewBox="0 0 160 90"><rect width="160" height="90" fill="var(--bg3)" /><rect x={20 + (i % 5) * 12} y="30" width="60" height="34" rx="4" fill="var(--c-des)" opacity=".45" /></svg>} /></div>)}</div>
    </InfiniteList>
    {at >= 0 && <PeekNav index={at} total={all.length} onStep={step} />}
    <StatusItem>{listCount(shown, all.length, "clips")}</StatusItem>
  </div>;
}

function Clip({ params, place }: PageProps<{ id: string }>) {
  const clip = clips.find((item) => item.id === params.id);
  usePageTitle(clip?.title);
  if (!clip) return <div className="content"><EmptyState icon="file" title="This clip is not here any more" /></div>;
  const rtl = /[\u0600-\u06ff]/.test(clip.title);
  return <div className="content">{place === "tab" && <Crumb><span>{clip.folder}</span><Icon name="chevR" size={12} /><b dir="auto">{clip.title}</b></Crumb>}
    <PageActions><IconButton icon="star" label="Star" onClick={() => toast("Starred.")} /><IconButton icon="edit" label="Edit" onClick={() => toast("The editor comes from its own part.")} /></PageActions>
    <div className="scroll" style={{ padding: "22px 36px" }} dir={rtl ? "rtl" : undefined} lang={rtl ? "ar" : undefined}>
      <h1 style={{ font: "600 28px/1.25 var(--read-head)", marginBottom: 12 }}>{clip.title}</h1>
      {Array.from({ length: 6 }, (_, i) => <p key={i} style={{ font: "17px/1.66 var(--read)", marginBottom: "1em" }}>{rtl ? "القراءة ليست سباقًا، وما نحتفظ به أهم مما نمرّ عليه. نحتفظ بالملفات نصًّا بسيطًا لنقرأها بعد سنوات." : clip.text + " " + clip.text}</p>)}</div>
    <StatusItem>6 min read, 812 words</StatusItem>
    <RightPanel id="props"><h3>Properties</h3>{[["Folder", clip.folder], ["Source", "fieldnotes.example"], ["Saved", "today"], ["Reading", "6 min"]].map(([k, v]) =>
      <div className="rprop" key={k}><span className="k">{k}</span><span className="v" dir="auto">{v}</span></div>)}</RightPanel>
    <RightPanel id="outline"><h3>Outline</h3><div className="ol"><button type="button"><b dir="auto">{clip.title}</b></button><button type="button" className="l2">What it means</button><button type="button" className="l2">Where it stops</button></div></RightPanel>
  </div>;
}

function States({ params }: PageProps<{ which: "empty" | "loading" | "error" | "banner" }>) {
  const page = usePage();
  return <div className="content"><Crumb><b>States</b></Crumb>
    <PageActions><Segmented label="State" value={params.which} onChange={(which) => page.setParams({ which })}
      options={[{ id: "empty", label: "Empty" }, { id: "loading", label: "Loading" }, { id: "error", label: "Error" }, { id: "banner", label: "Banner" }]} /></PageActions>
    {params.which === "empty" ? <EmptyState icon="folder" title="No clips in this folder yet" actions={<><Button kind="primary">How to clip a page</Button><Button onClick={() => shell.open("demo.clips")}>Show all clips</Button></>}>
      Clip a page from your browser and choose this folder, or drag clips here from another one.</EmptyState>
      : params.which === "loading" ? <LoadingCards label="Reading your vault, 53 files" />
      : params.which === "error" ? <ErrorState title="The folder could not be read" message="Windows did not let ClipCatcher open it. Nothing was changed." detail="io_error: access denied" onRetry={() => toast("Tried again.")} />
      : <><Banner title="The vault is read-only right now" icon="lock" actions={<Button size="sm">Check again</Button>}>2 new clips are waiting and will be saved when writing works again.</Banner>
        <EmptyState icon="info" title="The page goes on under a banner" /></>}
  </div>;
}

registerPage({ id: "demo.home", title: "Home", icon: "today", component: Home, ribbon: { order: 10 }, start: { order: 10, label: "Go home" } });
registerPage<{ folder?: string }>({ id: "demo.clips", title: "Clips", icon: "clip", component: Clips, params: {}, ribbon: { order: 20 }, start: { order: 20, label: "Open your clips" } });
registerPage<{ id: string }>({ id: "demo.clip", title: (params) => clips.find((clip) => clip.id === params.id)?.title ?? "Clip", icon: "clip", component: Clip, same: (a, b) => a.id === b.id });
registerPage({ id: "demo.canvas", title: "Whole library", icon: "canvas", component: () => <div className="content"><EmptyState icon="canvas" title="The canvas comes from its own part" /></div>, ribbon: { order: 30, label: "Canvases" } });
registerPage({ id: "demo.articles", title: "All articles", icon: "feed", component: () => <div className="content"><EmptyState icon="feed" title="Feeds come from their own part" /></div>,
  ribbon: { order: 40, label: "Feeds", useBadge: () => 18 } });
registerPage<{ which: string }>({ id: "demo.states", title: "States", icon: "info", component: States as never, params: { which: "empty" }, ribbon: { order: 50, label: "States", keys: "Ctrl+Shift+F" } });
registerCommand({ id: "demo.states", title: "Show the states", keys: "Ctrl+Shift+F", run: () => shell.open("demo.states") });
ribbonActions.add({ id: "demo.palette", place: "mid", order: 10, icon: "cmd", label: "Command palette", keys: "Ctrl+P", run: () => toast("The palette comes from its own part.") });
ribbonActions.add({ id: "demo.pdf", place: "mid", order: 20, icon: "pdf", label: "Clip to PDF", run: () => toast("Clip to PDF is a plugin.") });
ribbonActions.add({ id: "demo.agents", place: "bottom", order: 10, icon: "agent", label: "AI agents", run: () => toast("Settings come from their own part.") });
ribbonActions.add({ id: "demo.settings", place: "bottom", order: 90, icon: "settings", label: "Settings", keys: "Ctrl+,", run: () => toast("Settings come from their own part.") });
rightPanels.add({ id: "props", order: 10, icon: "props", label: "Properties", empty: "Open an article or a clip to see its properties here." });
rightPanels.add({ id: "outline", order: 20, icon: "outline", label: "Outline and links", empty: "Open an article or a clip to see its outline and links here." });

/* ---------- left sidebar ---------- */
function HomeRow() {
  const view = useLayout((l) => l.panes[l.cur]?.tabs.find((t) => t.id === l.panes[l.cur]!.active)?.hist.at(-1)?.view);
  return <Tree label="Home" open={{}} onToggle={() => {}} selected={view === "demo.home" ? "home" : null} nodes={[{ id: "home", label: "Home", icon: "today" }]} onOpen={() => shell.open("demo.home")} />;
}
function ClipTree() {
  useData();
  const open = useLayout((l) => l.open);
  const [renaming, setRenaming] = useState<string | null>(null);
  const sel = useLayout((l) => { const tab = l.panes[l.cur]!.tabs.find((t) => t.id === l.panes[l.cur]!.active)!; const at = tab.hist[tab.pos]!; return at.view === "demo.clips" ? (at.params.folder as string) ?? "v1" : at.view === "demo.clip" ? "f:" + at.params.id : null; });
  const build = (parent: string | null): TreeNode[] => folders.filter((f) => f.parent === parent).map((f) => {
    const kids = build(f.id), mine = (files[f.id] ?? []).slice(0, 6).map((title, i): TreeNode => ({ id: "f:c" + (f.id === "lf" ? i + 1 : 100 + i), label: title, icon: "file", className: "filerow" + (i === 2 ? " unread" : ""), drag: "clip:c" + (f.id === "lf" ? i + 1 : 100 + i) }));
    return { id: f.id, label: f.name, icon: "folder", count: f.count, pad: true, lazy: f.count > 0, children: kids.length || mine.length ? [...kids, ...mine] : undefined, showAll: (files[f.id]?.length ?? 0) > 6 ? f.count : undefined,
      drag: "folder:" + f.id, accepts: ["folder", "clip"], canRename: true, extra: f.id === "lf" ? <span className="def" data-tip="The next clip goes here">next clip</span> : undefined };
  });
  const views: TreeNode[] = [{ id: "v1", label: "All clips", icon: "cards", count: 465 }, { id: "v2", label: "By folder", icon: "board" }, { id: "v3", label: "Table", icon: "table" },
    { id: "v4", label: "Saved by day", icon: "timeline" }, { id: "v5", label: "To file", icon: "cards", count: 6 }];
  return <><Tree label="Views of clips" nodes={views} open={{}} onToggle={() => {}} selected={sel} onOpen={(node, how) => shell.open("demo.clips", {}, how)} /><div style={{ height: 6 }} />
    <Tree label="Clip folders" nodes={build(null)} open={Object.fromEntries(folders.map((f) => [f.id, open["tree:" + f.id] ?? ["eng", "lf", "res", "arch"].includes(f.id)]))}
      onToggle={(id, on) => shell.setOpen("tree:" + id, on)} selected={sel} renaming={renaming} onRenaming={setRenaming}
      onOpen={(node, how) => node.id.startsWith("f:") ? shell.open("demo.clip", { id: node.id.slice(2) }, how) : shell.open("demo.clips", { folder: node.id }, how)}
      onRename={(node, name) => { folders = folders.map((f) => f.id === node.id ? { ...f, name } : f); bump.now(); toast(`Renamed to ${name}.`); }}
      onDrop={(what, onto) => { if (what.kind === "folder") { const before = folders; folders = folders.map((f) => f.id === what.id ? { ...f, parent: onto.id } : f); bump.now();
        toast(<>Moved <b>{before.find((f) => f.id === what.id)?.name}</b> into {onto.label}.</>, { undo: () => { folders = before; bump.now(); } }); } else toast(`Moved 1 clip to ${onto.label}.`, { undo: () => {} }); }}
      onMenu={(node, at) => openMenu(at, [{ label: "Open in new tab", icon: "plus", run: () => shell.open("demo.clips", { folder: node.id }, { newTab: true }) },
        { label: "Rename", icon: "edit", keys: "F2", run: () => setRenaming(node.id) }, "-", { label: "Remove folder", icon: "trash", danger: true, run: () => toast("Removed.", { undo: () => {} }) }])} /></>;
}
function FeedTree() {
  const [open, setOpen] = useOpen("tree:feeds:eng", true);
  const nodes: TreeNode[] = [{ id: "all", label: "All articles", icon: "feed", strong: true, count: 18 }, { id: "later", label: "Read later", icon: "later", count: 2 }, { id: "star", label: "Starred", icon: "star", count: 1 }];
  return <><Tree label="Shelves" nodes={nodes} open={{}} onToggle={() => {}} onOpen={() => shell.open("demo.articles")} /><div style={{ height: 6 }} />
    <Tree label="Feeds" open={{ eng: open, des: true, res: true, ar: true }} onToggle={(id, on) => { if (id === "eng") setOpen(on); }} onOpen={() => shell.open("demo.articles")}
      onDrop={(what, onto) => toast(`${feeds.find((f) => f.id === what.id)?.name} is now in ${onto.label}.`, { undo: () => {} })}
      nodes={cats.map((cat) => ({ id: cat.id, label: cat.name, swatch: cat.id, strong: true, accepts: ["feed"], count: feeds.filter((f) => f.cat === cat.id).reduce((n, f) => n + f.unread, 0),
        children: feeds.filter((f) => f.cat === cat.id).map((f): TreeNode => ({ id: f.id, label: f.name, lead: <span aria-hidden="true" className="fav" style={{ background: `var(--c-${cat.id})` }}>{f.name[0]}</span>, count: f.unread, className: f.unread ? "unread" : "", drag: "feed:" + f.id,
          extra: f.id === "sp" ? <Chip kind="warn" icon="warn" title="The site moved this feed">moved</Chip> : undefined })) }))} /></>;
}
leftPanels.add({ id: "lib", order: 10, icon: "folder", label: "Library" });
leftPanels.add({ id: "search", order: 20, icon: "search", label: "Search", component: () => <><div style={{ padding: 4 }}><Field icon="search" label="Search" placeholder="Search articles and clips" /></div><div className="empty-s">Type to search titles and text.</div></> });
leftPanels.add({ id: "marks", order: 30, icon: "bookmark", label: "Read later and starred", component: () => <div className="empty-s">Nothing waiting.</div> });
leftPanels.add({ id: "tags", order: 40, icon: "tag", label: "Tags", component: () => <div className="empty-s">No tags yet.</div> });
sidebarSections.add({ id: "demo.home", panel: "lib", order: 0, title: "", component: HomeRow });
sidebarSections.add({ id: "demo.clips", panel: "lib", order: 10, title: "Clips", component: ClipTree,
  actions: () => <><IconButton small icon="folderPlus" label="New folder" onClick={() => toast("New folder.")} /><IconButton small icon="cards" label="New view of clips" onClick={() => toast("New view.")} /></> });
sidebarSections.add({ id: "demo.canvases", panel: "lib", order: 20, title: "Canvases", component: () => <Tree label="Canvases" open={{}} onToggle={() => {}} onOpen={() => shell.open("demo.canvas")}
  nodes={[{ id: "whole", label: "Whole library", icon: "canvas" }, { id: "map", label: "Local-first map", icon: "canvas" }]} /> });
sidebarSections.add({ id: "demo.feeds", panel: "lib", order: 30, title: "Feeds", component: FeedTree });
newItems.add({ id: "note", order: 10, label: "New note", icon: "edit", run: () => toast("New note.") });
newItems.add({ id: "folder", order: 20, label: "New clip folder", icon: "folder", run: () => toast("New folder.") });

/* ---------- status bar and vault ---------- */
statusItems.add({ id: "next", order: 10, side: "left", component: () => <button type="button" className="si" data-tip="Where the next clip goes" onClick={() => toast("Folder menu.")}><span>Clips go to Engineering / Local-first</span></button> });
statusItems.add({ id: "fix", order: 10, side: "right", component: () => <button type="button" className="si warn" onClick={() => shell.open("demo.states", { which: "error" })}><Icon name="warn" size={14} />1 feed needs a fix</button> });
statusItems.add({ id: "unread", order: 20, side: "right", component: () => <button type="button" className="si" data-tip="Check all feeds now" onClick={() => toast("Feeds checked. Nothing new.")}><Icon name="refresh" size={14} />18 unread, checked 4 min ago</button> });
statusItems.add({ id: "browser", order: 30, side: "right", component: () => <span className="si"><Icon name="globe" size={14} />Browser connected</span> });
const vaults = [{ id: "personal", name: "Personal", note: "Encrypted, unlocked", brief: "encrypted", path: "D:\\Notes" }, { id: "company", name: "Company", note: "Not encrypted", path: "D:\\Work notes" }];
let vault = vaults[0]!;
const vaultFns = new Set<() => void>();
setVaultSlot({ useVault: () => { const [, set] = useState(0); useState(() => { const fn = () => set((n) => n + 1); vaultFns.add(fn); return fn; }); return vault; },
  menu: (now) => [{ head: "Vaults on this computer" }, ...vaults.map((item) => ({ label: item.name, icon: "vault" as const, checked: item.id === now.id,
    run: () => { const why = shell.unsaved(); if (why.length) return void toast(why[0]); vault = item; vaultFns.forEach((fn) => fn()); } }))] });

/* ---------- start ---------- */
const demo = query.get("demo") ?? "home";
createRoot(document.getElementById("root")!).render(<Shell home={[{ view: "demo.home" }, { view: "demo.clips" }, { view: "demo.canvas" }, { view: "demo.articles" }]} />);
const settle = () => new Promise((done) => setTimeout(done, 60));
void (async () => {
  while (!document.querySelector("#app .tab")) await settle();
  if (query.get("keep")) return;
  if (demo === "split" || demo === "down") { shell.open("demo.clips"); shell.split(demo === "down" ? "col" : "row"); }
  if (demo === "stack") { shell.toggleStack(); shell.open("demo.clips"); }
  if (demo === "right" || demo === "peek") { shell.open("demo.clips"); if (demo === "peek") shell.peek("demo.clip", { id: "c1" }); else shell.open("demo.clip", { id: "c1" }); shell.setSide("right", { open: demo === "right" }); }
  if (demo === "states") shell.open("demo.states", { which: query.get("which") ?? "empty" });
  if (demo === "many") for (let i = 10; i < 34; i++) shell.open("demo.clip", { id: "c" + i }, { background: true });
})();
Object.assign(window, { shell });

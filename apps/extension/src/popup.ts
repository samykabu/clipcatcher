import type { PageLookupResultPayload } from "@clipperfeed/contracts";
import type { FeedCount, FolderList, PopupOperation, VaultList, WaitingClip, WorkerReply } from "./background.js";
import type { VaultInfo } from "./bridge.js";
import { displayName, publication } from "./metadata.js";
import type { CaptureMode, CaptureResult } from "./capture.js";
import { isRestrictedTabUrl, type DetectedFeed } from "./detection.js";
import { initiallyClosed, label, leaf, newFolderPath, parentOf, treeRows, type Folder } from "./folders.js";
import { renderMarkdown } from "./markdown.js";
import { readDraft, readVault, writeDraft, type Draft } from "./memory.js";
import { applyStoredTheme, applyTheme, DEFAULTS, readSettings, vaultFor, writeSettings, type Settings } from "./settings.js";
import { bdi, button, DOWNLOAD, el, icon, webLink, WEBSITE, type Icon } from "./ui.js";

type Screen = "recover" | "loading" | "clip" | "folders" | "feeds" | "saved" | "repeat" | "offline" | "restricted";
type Capture = Extract<CaptureResult, { ok: true }>;
type Child = Node | string | false | undefined;
interface Receipt { opId: string; itemId: string; filePath: string; title: string; folder: string; vault: string; waiting: boolean; waitingIn?: "folder" }
interface View { sub?: HTMLElement; body: Child[]; foot?: HTMLElement }
type SaveResult = { ok: boolean; error?: { message: string }; itemId?: string; filePath?: string; waiting?: boolean; waitingIn?: "folder" };

const POLL_MS = 2_000;
const PENDING_MS = 500;
/** How often to look for an app that was just started: about a minute in all. */
const START_TRIES = 30;
const LOOKUP_WAIT_MS = 1_500;
/** A changed note this long is not kept as a draft: the browser's memory store is small. */
const MAX_DRAFT_MARKDOWN = 200_000;

applyStoredTheme();

const connection = document.querySelector<HTMLElement>("#conn")!;
const feedSlot = document.querySelector<HTMLElement>("#feedline")!;
const tabs = document.querySelector<HTMLElement>("#tabs")!;
const main = document.querySelector<HTMLElement>("#screen")!;
const live = document.querySelector<HTMLElement>("#live")!;

let settings: Settings = DEFAULTS;
let screen: Screen = "loading";
let tab = { tabId: -1, url: "" };
let notice: string | undefined;
let busy = false;
/** `retry` says why the app could not be started. `missing`: the browser finds no app on this computer. */
let offlineReason: { title: string; text: string; retry?: string; missing?: boolean } | undefined;
let poll: ReturnType<typeof setTimeout> | undefined;

/** The app's vaults, the one this clip goes to, and the one the settings gave. */
let vaults: VaultInfo[] = [];
let legacyVault = false;
let vault: string | undefined;
let usual: string | undefined;
let rule: string | undefined;
let menuOpen = false;

let folders: Folder[] = [];
let clips: number | undefined;
/** The folder a clip starts in, and the folder of this clip. */
let home = "", dest = "";
let recents: string[] = [];

let capture: Capture | undefined;
let captureProblem: string | undefined;
let mode: CaptureMode | undefined;
let title: string | undefined;
let author: string | undefined;
let published: string | undefined;
/** The note as the owner changed it. */
let edited: string | undefined;
let tags: string[] = [];
let category = "", typingCategory = false;
let propsOpen = false;
let view: Settings["view"] = "rendered";

let feeds: DetectedFeed[] | undefined;
let feedsReady: Promise<void> = Promise.resolve();
let lookup: PageLookupResultPayload | undefined;
let lookupReady: Promise<void> = Promise.resolve();
const following = new Map<string, string | undefined>();
const feedCategory = new Map<string, string>();
const feedNote = new Map<string, string>();

/** The feeds of the vault, when the app can list them. */
let feedList: FeedCount | undefined;

let receipt: Receipt | undefined;
let waiting: WaitingClip[] = [];

let pick = "", query = "", closed = new Set<string>(), adding = false, addError = "";

// --- Talking to the worker -------------------------------------------------

async function ask<T>(kind: string, payload?: object, opId?: string): Promise<WorkerReply & { result?: T }> {
  try {
    return await chrome.runtime.sendMessage({ kind, payload, opId }) ??
      { ok: false, error: { kind: "worker", message: "The extension did not answer. Try again." } };
  } catch {
    return { ok: false, error: { kind: "worker", message: "The extension did not answer. Try again." } };
  }
}

const unreachable = new Set(["host_missing", "host_disconnected", "host_transport", "hub_unavailable", "timeout"]);

function say(text: string): void {
  live.textContent = "";
  // A changed node is announced; the same text twice is not.
  setTimeout(() => { live.textContent = text; }, 30);
}

function show(next: Screen, spoken?: string): void {
  screen = next;
  menuOpen = false;
  render();
  if (spoken) say(spoken);
}

const parseTags = (text: string): string[] =>
  [...new Set(text.split(/[,،]/).map((tag) => tag.trim().replace(/^#/, "").slice(0, 64)).filter(Boolean))].slice(0, 32);

function saveDraft(): void {
  if (!tab.url || screen === "saved" || busy) return;
  void writeDraft(tab.url, {
    title, author, published, tags: tags.join(", "), category, folder: dest === home ? undefined : dest,
    newFolder: folders.some((folder) => folder.path === dest && folder.isNew), once: !settings.lastFolder, mode,
    ...(vault !== undefined && vault !== usual ? { vault } : {}),
    ...(edited !== undefined && edited.length <= MAX_DRAFT_MARKDOWN ? { markdown: edited } : {}),
  });
}

// --- Vaults ----------------------------------------------------------------

const nameOf = (id: string | undefined): string =>
  vaults.find((entry) => entry.id === id)?.name ?? settings.vaults.find((entry) => entry.id === id)?.name ?? "your vault";
const isLocked = (): boolean => vaults.find((entry) => entry.id === vault)?.locked === true;
/** The app can only keep the page for later: the vault is locked, or another vault is open in the app. */
const mustWait = (): boolean => vaults.some((entry) => entry.id === vault && (entry.locked || !entry.open));
/** The vaults the owner lets this browser save to, as the app lists them now. One whose folder is out of reach is left out. */
const offered = (): VaultInfo[] => {
  const reachable = vaults.filter(({ available }) => available);
  const can = reachable.filter(({ id }) => settings.vaults.find((known) => known.id === id)?.allowed !== false);
  return can.length > 0 ? can : reachable.length > 0 ? reachable : vaults;
};

/** The vault for this page: the one chosen here, else the rule's or the default. */
function settleVault(wanted: string | undefined): void {
  const choice = vaultFor(tab.url, settings);
  const known = (id: string | undefined): string | undefined =>
    (vaults.length > 0 ? offered() : settings.vaults.filter(({ allowed }) => allowed)).find((entry) => entry.id === id)?.id;
  usual = known(choice?.vault.id) ?? offered()[0]?.id ?? choice?.vault.id;
  rule = choice?.rule && usual === choice.vault.id ? choice.rule : undefined;
  vault = known(wanted) ?? usual;
}

// --- Loading ---------------------------------------------------------------

async function start(): Promise<void> {
  render();
  settings = await readSettings();
  applyTheme(settings.theme);
  propsOpen = settings.props === "open" || (settings.props === "left" && settings.propsOpen);
  view = settings.view;
  const [active] = await chrome.tabs.query({ active: true, currentWindow: true });
  tab = { tabId: active?.id ?? -1, url: active?.url ?? "" };
  if (tab.tabId < 0 || isRestrictedTabUrl(tab.url)) {
    feeds = [];
    show("restricted", "This page cannot be clipped.");
    return;
  }
  const draft = await readDraft(tab.url);
  if (draft) {
    ({ title, author, published, category, mode } = draft);
    tags = parseTags(draft.tags);
    edited = draft.markdown;
    dest = draft.folder ?? "";
    if (draft.newFolder && draft.folder) folders = [{ path: draft.folder, isNew: true }];
  }
  settleVault(draft?.vault);
  feedsReady = ask<DetectedFeed[]>("detect", tab).then((reply) => {
    feeds = reply.ok ? reply.result ?? [] : [];
    if (screen !== "loading") render();
  });
  // "Article" also takes a selection when there is one, then the whole page when no article is found.
  const captured = readPage(mode ?? (settings.what === "article" ? undefined : settings.what));
  await connect(captured, draft);
}

async function readPage(next: CaptureMode | undefined = mode): Promise<void> {
  const reply = await ask<Capture>("preview", { ...tab, mode: next });
  if (reply.ok && reply.result) {
    capture = reply.result;
    mode = capture.mode;
    title ??= capture.title;
    author ??= capture.author;
    published ??= capture.published;
    captureProblem = undefined;
    notice = capture.fallback === "empty_selection" ? "Nothing is selected, so the whole page will be saved."
      : capture.fallback === "no_article" ? "No article was found, so the whole page will be saved." : undefined;
  } else {
    capture = undefined;
    mode = next;
    captureProblem = reply.error?.message ?? "The page could not be read.";
    notice = captureProblem;
  }
}

async function connect(captured: Promise<void>, draft: Pick<Draft, "folder" | "vault"> | undefined): Promise<void> {
  clearTimeout(poll);
  const reply = await ask<VaultList>("vaults");
  await captured;
  const list = reply.ok ? reply.result : undefined;
  if (!list?.connected || list.vaults.length === 0) {
    await goOffline(reply);
    poll = setTimeout(() => void connect(Promise.resolve(), draft), POLL_MS);
    return;
  }
  const reconnected = offlineReason !== undefined;
  offlineReason = undefined;
  // The worker has just written the app's vaults into the settings.
  settings = await readSettings();
  vaults = list.vaults;
  legacyVault = list.legacy;
  settleVault(vault ?? draft?.vault);
  if (await resume()) return;
  const sent = await ask<{ saved: number; waiting: WaitingClip[] }>("flush");
  waiting = sent.result?.waiting ?? [];
  if (sent.result?.saved) notice = sent.result.saved === 1 ? "The page that waited is saved." : `The ${sent.result.saved} pages that waited are saved.`;
  await loadFolders(draft?.folder);
  startLookup();
  if (screen === "feeds") render();
  else show("clip", notice ?? (reconnected ? "Connected to ClipCatcher." : undefined));
}

let recoveryKey: string;
let outstandingSave = false;
async function goOffline(reply: WorkerReply): Promise<void> {
  outstandingSave = (await tabOperation())?.last.kind === "clip";
  if (outstandingSave) notice = "The previous save will be checked when ClipCatcher reconnects.";
  const kind = reply.error?.kind;
  offlineReason ??= { title: "", text: "" };
  Object.assign(offlineReason, { missing: kind === "host_missing" },
    kind === "vault_unavailable"
      ? { title: "Choose your notes folder", text: "ClipCatcher is running but its notes folder is not available. Open the app and choose one." }
      : kind === "version_mismatch"
        ? { title: "Update ClipCatcher", text: "The desktop app and this extension are different versions. Update both, then try again." }
        : kind === "host_missing"
          ? { title: "Get the ClipCatcher app", text: "This button saves pages to the ClipCatcher app on your computer. It is not installed here yet." }
          : { title: "ClipCatcher is not running", text: "This button hands pages to the app on this computer, and the app writes them into your vault. This window connects by itself when the app opens." });
  waiting = (await ask<WaitingClip[]>("waiting")).result ?? [];
  if (screen !== "offline" && screen !== "feeds") show("offline", offlineReason.title);
  else if (screen === "offline") render();
}

function forgetOperation(key: string): Promise<void> {
  return chrome.storage.session.remove([key, "at:" + key]);
}

async function tabOperation() {
  const stored = await chrome.storage.session.get(null);
  const keys = Object.keys(stored).filter(key =>
    (key.startsWith("operation:") || key === "lastOperation") &&
    stored[key]?.payload?.tabId === tab.tabId && stored[key]?.payload?.url === tab.url);
  const key = keys.find(k => stored[k].kind === "clip") ?? keys[0];
  return key ? { key, last: stored[key] as PopupOperation } : undefined;
}

/** Finish an operation whose answer was lost, for example because the popup closed. */
async function resume(): Promise<boolean> {
  const operation = await tabOperation();
  if (!operation) return false;
  const { key, last } = operation;
  const check = () => ask<SaveResult>("operation.status", { opId: last.opId });
  let reply = await check();
  // Still being written: asking to save again now could make a second copy.
  while (reply.ok && reply.state === "pending") {
    await new Promise((done) => setTimeout(done, PENDING_MS));
    reply = await check();
  }
  if ((!reply.ok && reply.state !== "done") || reply.state === "unknown") {
    recoveryKey = key;
    notice = reply.error?.message ?? "Open and unlock " + nameOf(last.payload.vault) + " in ClipCatcher to check the previous save.";
    show("recover", notice);
    return true;
  }
  await forgetOperation(key);
  if (last.kind !== "clip" || last.payload.url !== tab.url) return false;
  const result = reply.result;
  if (reply.ok && reply.state === "done" && result?.ok) {
    vault = last.payload.vault;
    await loadFolders(undefined);
    startLookup();
    showReceipt(last.opId, result, last.payload.title, last.payload.targetFolder ?? "");
    return true;
  }
  notice = result?.error?.message ?? reply.error?.message ?? "The last save did not reach ClipCatcher. Save again.";
  return false;
}

async function loadFolders(draftFolder: string | undefined): Promise<void> {
  const [memory, reply] = await Promise.all([readVault(vault!), ask<FolderList>("folders", { vault })]);
  const made = folders.filter(({ isNew }) => isNew);
  const list = reply.ok ? reply.result : undefined;
  const real = list?.folders ?? [];
  folders = [...real, ...made.filter(({ path }) => !real.some((folder) => folder.path === path))];
  clips = list?.clips;
  // Only a complete list proves that a folder is gone.
  const gone = (path: string): boolean => path !== "" && list !== undefined && !list.truncated &&
    !folders.some((folder) => folder.path === path);
  home = settings.lastFolder ? memory.folder : "";
  recents = memory.recents.filter((path) => !gone(path));
  if (gone(home)) {
    notice = `The folder ${leaf(home)} is gone. Clips go to the Clips folder.`;
    home = "";
  } else if (!reply.ok) {
    notice = "Your folders could not be listed. The usual folder still works.";
  }
  dest = draftFolder === undefined || gone(draftFolder) ? home : draftFolder;
}

/** What the app knows about this page and the vault's feeds. A vault that is locked or not open tells nothing. */
function startLookup(): void {
  lookup = undefined;
  feedList = undefined;
  following.clear();
  lookupReady = feedsReady.then(loadLookup);
  const asked = vault;
  if (!mustWait()) {
    void ask<FeedCount>("feeds", { vault }).then((reply) => {
      if (asked !== vault || !reply.ok || !reply.result || reply.result.locked) return;
      feedList = reply.result;
      if (screen === "feeds") render();
    });
  }
}

async function loadLookup(): Promise<void> {
  if (mustWait()) return;
  const asked = vault;
  const reply = await ask<PageLookupResultPayload>("lookup", {
    url: tab.url, title: title?.trim().slice(0, 512) || undefined, feedUrls: feeds?.map(({ url }) => url) ?? [],
    vault, tabId: tab.tabId,
  });
  if (!reply.ok || !reply.result || asked !== vault) return;
  lookup = reply.result;
  for (const feed of lookup.following) following.set(feed.feedUrl, feed.category);
  if (screen === "clip" || screen === "feeds") render();
}

// --- Actions ---------------------------------------------------------------

const markdown = (): string => edited ?? capture?.markdown ?? "";

/** The clip as it is on screen now. */
function clipPayload(page: Capture) {
  return {
    author: displayName(author), published: publication(published), site: page.site, lang: page.lang, dir: page.dir,
    ...tab, mode: page.mode, markdown: markdown(), capturedAt: page.capturedAt,
    title: (title ?? "").trim(), tags, category: category.trim() || undefined, targetFolder: dest || undefined,
    vault: vault!, once: !settings.lastFolder,
  };
}

function ready(): boolean {
  if (!title?.trim()) {
    notice = "Give the clip a title.";
    show(screen === "offline" ? "offline" : "clip", notice);
    document.querySelector<HTMLElement>("#title")?.focus();
    return false;
  }
  if (!markdown().trim()) {
    notice = "The note is empty. There is nothing to save.";
    show(screen === "offline" ? "offline" : "clip", notice);
    return false;
  }
  return true;
}

async function save(confirmed = false): Promise<void> {
  if (busy || !capture || !vault || !ready()) return;
  // What was on screen when Save was pressed is what gets saved and shown.
  const sent = clipPayload(capture);
  busy = true;
  render();
  say("Saving");
  if (!confirmed) {
    await Promise.race([lookupReady, new Promise((done) => setTimeout(done, LOOKUP_WAIT_MS))]);
    if (lookup?.clip) {
      busy = false;
      show("repeat", "You already clipped this page");
      return;
    }
  }
  const opId = crypto.randomUUID();
  const reply = await ask<SaveResult>("clip", sent, opId);
  busy = false;
  const result = reply.result;
  if (reply.ok && result?.ok) {
    await forgetOperation("operation:" + opId);
    showReceipt(opId, result, sent.title, sent.targetFolder ?? "");
    return;
  }
  if (unreachable.has(reply.error?.kind ?? "")) {
    // The save may have arrived. `connect` asks about it before anything is sent again.
    saveDraft();
    screen = "loading";
    await connect(Promise.resolve(), { folder: dest, vault });
    return;
  }
  if (reply.ok || reply.state === "done") await forgetOperation("operation:" + opId);
  const code = reply.error?.bridgeCode ?? reply.error?.kind;
  if (code === "vault_changed" || code === "vault_unknown") {
    // The folders on screen belong to a vault the app no longer offers.
    folders = [];
    vault = undefined;
    notice = "ClipCatcher no longer offers that vault. Check the vault and the folder, then save again.";
    screen = "loading";
    await connect(Promise.resolve(), undefined);
    return;
  }
  notice = result?.error?.message ?? reply.error?.message ?? "The clip could not be saved.";
  show("clip", notice);
}

function showReceipt(opId: string, result: SaveResult, name: string, folder: string): void {
  receipt = { opId, itemId: result.itemId ?? "", filePath: result.filePath ?? "", title: name, folder, vault: vault!, waitingIn: result.waitingIn, waiting: result.waiting === true };
  void readVault(vault!).then((memory) => {
    home = settings.lastFolder ? memory.folder : "";
    recents = memory.recents;
    folders = folders.map((entry) => entry.path === folder ? { ...entry, isNew: false } : entry);
    if (!receipt!.waiting && !folders.some(f => f.protected && (folder === f.path || folder.startsWith(f.path + "/")))) {
      lookup = {
        ...(lookup ?? { requestId: opId, complete: true, following: [], categories: [] }),
        clipCount: (lookup?.clipCount ?? 0) + 1,
        clip: { itemId: receipt!.itemId, title: name, filePath: receipt!.filePath },
      };
    }
    notice = undefined;
    show("saved", receipt!.waitingIn === "folder" ? `Saved to ${leaf(folder)}. Unlock the folder to read it.` : !receipt!.waiting ? `Saved to ${nameOf(vault)}, in ${leaf(folder)}.`
      : isLocked() ? "Saved. You can read it after unlocking." : `Saved. It is filed when you open ${nameOf(vault)} in the app.`);
  });
}

const undoMessages: Record<string, string> = {
  changed: "The file was changed after it was saved, so it was kept.",
  expired: "It is too late to undo this here. Delete the clip in the app.",
  unknown: "ClipCatcher cannot match this clip, so it was kept.",
};

async function undo(): Promise<void> {
  if (!receipt || busy) return;
  busy = true;
  render();
  const reply = await ask<string>("undo", { opId: receipt.opId, vault: receipt.vault });
  busy = false;
  if (reply.ok && (reply.result === "removed" || reply.result === "missing")) {
    const wasWaiting = receipt.waiting;
    receipt = undefined;
    await loadFolders(undefined);
    startLookup();
    notice = reply.result === "missing" ? "The clip was already gone."
      : wasWaiting ? "The waiting clip was removed." : "The clip is in the recycle bin.";
    show("clip", notice);
    return;
  }
  notice = reply.ok ? undoMessages[reply.result ?? ""] ?? "The clip was kept." : reply.error?.message;
  show("saved", notice);
}

/** Asks again when the browser stopped the worker before it answered. */
async function askToOpen(target: object): Promise<WorkerReply & { result?: string }> {
  const reply = await ask<string>("open", target);
  return reply.error?.kind === "worker" ? ask<string>("open", target) : reply;
}

async function openInApp(target: object): Promise<void> {
  if (busy) return;
  busy = true;
  let reply = await askToOpen(target);
  if (reply.ok && reply.result === "starting") {
    notice = "Starting ClipCatcher";
    render();
    say(notice);
    // A starting app does not know what to show yet, so ask again when it answers.
    reply = { ok: false, error: { kind: "not_running", message: "ClipCatcher did not start. Open it from the Start menu." } };
    for (let tries = 0; tries < START_TRIES; tries++) {
      await new Promise((done) => setTimeout(done, POLL_MS));
      const status = await ask<{ payload: { connected: boolean } }>("status");
      if (!status.ok || !status.result?.payload.connected) continue;
      reply = await askToOpen(target);
      break;
    }
  }
  busy = false;
  if (reply.ok) {
    window.close();
    return;
  }
  notice = reply.error?.message ?? "ClipCatcher could not be opened. Try again.";
  render();
  say(notice);
}

async function startApp(): Promise<void> {
  if (busy || !offlineReason) return;
  busy = true;
  render();
  const reply = await askToOpen({});
  busy = false;
  if (reply.ok) {
    say("Starting ClipCatcher");
    offlineReason.text = "ClipCatcher is starting. This window connects by itself.";
  } else {
    offlineReason.retry = reply.error?.kind === "not_running"
      ? "It could not be started from here. Open the Start menu, type ClipCatcher and press Enter."
      : reply.error?.message ?? "ClipCatcher could not be opened. Try again.";
    say(offlineReason.retry);
  }
  render();
}

/** Keeps this page in the browser until the app can take it. */
async function keep(): Promise<void> {
  if (outstandingSave || busy || !capture || !vault || !ready()) return;
  if (!settings.lastFolder) dest = "";
  else if (!dest) dest = (await readVault(vault)).folder;
  busy = true;
  render();
  const reply = await ask<WaitingClip[]>("queue", clipPayload(capture), crypto.randomUUID());
  busy = false;
  if (reply.ok) {
    waiting = reply.result ?? [];
    notice = undefined;
    render();
    say("This page waits until the app opens.");
  } else {
    notice = reply.error?.message ?? "The page could not be kept.";
    render();
    say(notice);
  }
}

async function dropWaiting(opId: string): Promise<void> {
  const reply = await ask<WaitingClip[]>("waiting.drop", { opId });
  waiting = reply.result ?? (await ask<WaitingClip[]>("waiting")).result ?? waiting;
  notice = reply.ok ? undefined : reply.error?.message ?? "Could not remove the waiting page.";
  render();
  say(notice ?? "Removed from the waiting pages.");
}

async function follow(feed: DetectedFeed): Promise<void> {
  if (busy) return;
  busy = true;
  feedNote.delete(feed.url);
  render();
  say("Following");
  const chosen = feedCategory.get(feed.url)?.trim() || undefined;
  const opId = crypto.randomUUID();
  const reply = await ask<{ ok: boolean; error?: { message: string }; waiting?: boolean }>("subscribe", {
    ...tab, feedUrl: feed.url, title: feed.title?.slice(0, 256), category: chosen?.slice(0, 256), vault,
  }, opId);
  busy = false;
  if (reply.state === "done") await forgetOperation("operation:" + opId);
  if (reply.ok && reply.result?.ok) {
    following.set(feed.url, chosen);
    say(reply.result.waiting ? "The feed is added after you unlock." : "You are following this feed.");
  } else {
    const text = reply.result?.error?.message ?? (unreachable.has(reply.error?.kind ?? "")
      ? "Open ClipCatcher on this computer, then follow this feed." : reply.error?.message) ?? "The feed could not be followed.";
    feedNote.set(feed.url, text);
    say(text);
  }
  render();
}

async function chooseMode(next: CaptureMode): Promise<void> {
  if (busy) return;
  const before = capture?.title;
  mode = next;
  busy = true;
  render();
  await readPage(next);
  busy = false;
  // The note on screen is a new one: changes made to the old one do not belong to it.
  edited = undefined;
  if (title === before && capture) title = capture.title;
  saveDraft();
  render();
  say(notice ?? `${next === "article" ? "Article" : next === "page" ? "Page" : "Selection"} ready`);
}

async function chooseVault(id: string): Promise<void> {
  menuOpen = false;
  if (id === vault) {
    render();
    document.querySelector<HTMLElement>("#vault")?.focus();
    return;
  }
  vault = id;
  folders = [];
  busy = true;
  render();
  await loadFolders(undefined);
  busy = false;
  notice = undefined;
  startLookup();
  saveDraft();
  render();
  document.querySelector<HTMLElement>("#vault")?.focus();
  say(`This clip goes to ${nameOf(vault)}.`);
}

function chooseFolder(): void {
  pick = dest;
  query = "";
  adding = false;
  closed = initiallyClosed(folders, pick);
  show("folders");
  document.querySelector<HTMLElement>("#find")?.focus();
  revealPick();
}

function revealPick(): void {
  main.querySelector('.node[aria-selected="true"]')?.scrollIntoView?.({ block: "nearest" });
}

function useFolder(path = pick): void {
  dest = path;
  notice = undefined;
  saveDraft();
  show("clip", `This clip goes to ${leaf(dest)}.`);
  document.querySelector<HTMLElement>("#folder")?.focus();
}

function addFolder(): void {
  const field = document.querySelector<HTMLInputElement>("#new-name")!;
  const made = newFolderPath(pick, field.value, folders);
  if ("error" in made) {
    addError = made.error;
    render();
    say(addError);
    return;
  }
  if (!folders.some((folder) => folder.path === made.path)) folders = [...folders, { path: made.path, clips: 0, isNew: true }];
  closed.delete(pick);
  pick = made.path;
  adding = false;
  query = "";
  render();
  focusNode(pick);
  say(`${leaf(pick)} is added when you save.`);
}

function backToClip(): void {
  notice = captureProblem;
  show(clipTab());
}

// --- Screens ---------------------------------------------------------------

/** Keeps the end of a long path visible, which is the part that tells folders apart. */
function pathText(text: string, className: string): HTMLElement {
  return el("span", { class: `cut start ${className}`, title: text }, el("bdi", { dir: "ltr" }, text));
}

function note(name: Icon, kind: string, ...children: Child[]): HTMLElement {
  return el("div", { class: `x-note ${kind}` }, icon(name, 16), el("div", { class: "grow" }, ...children));
}

function seg(name: string, prefix: string, options: [string, string][], chosen: string | undefined, use: (value: string) => void, small = false): HTMLElement {
  return el("div", { class: small ? "seg sm" : "seg", role: "group", "aria-label": name }, ...options.map(([value, text]) =>
    button(`${prefix}-${value}`, "", () => use(value), [text], { "aria-pressed": String(chosen === value) })));
}

function prop(name: string, sign: Icon, ...value: Child[]): HTMLElement {
  return el("div", { class: "x-prop" }, el("span", { class: "k" }, icon(sign, 13), name), el("span", { class: "v" }, ...value));
}

function tagRow(): HTMLElement {
  const add = (field: HTMLInputElement): void => {
    const next = parseTags([...tags, ...parseTags(field.value)].join(","));
    if (next.length === tags.length && !field.value.trim()) return;
    tags = next;
    saveDraft();
    render();
    document.querySelector<HTMLElement>("#tag-add")?.focus();
  };
  return prop("Tags", "tag",
    ...tags.map((tag, i) => button(`tag-${i}`, "tag", () => {
      tags = tags.filter((other) => other !== tag);
      saveDraft();
      render();
      document.querySelector<HTMLElement>("#tag-add")?.focus();
      say(`Removed tag ${tag}`);
    }, ["#", bdi(tag), icon("x", 10)], { "aria-label": `Remove tag ${tag}`, title: "Remove" })),
    tags.length < 32 && el("input", {
      id: "tag-add", dir: "auto", autocomplete: "off", maxlength: 64, placeholder: tags.length ? "add" : "add a tag", "aria-label": "Add a tag",
      keydown: ((event: KeyboardEvent) => {
        const field = event.target as HTMLInputElement;
        if (event.key === "Enter" || event.key === "," || event.key === "،") {
          event.preventDefault();
          add(field);
        } else if (event.key === "Backspace" && !field.value && tags.length > 0) {
          tags = tags.slice(0, -1);
          saveDraft();
          render();
        }
      }) as (event: never) => void,
      blur: ((event: Event) => { if ((event.target as HTMLInputElement).value.trim()) add(event.target as HTMLInputElement); }) as (event: never) => void,
    }));
}

function categoryRow(): HTMLElement {
  const suggested = isLocked() ? undefined : lookup?.suggestedCategory;
  const set = (value: string): void => {
    category = value;
    typingCategory = false;
    saveDraft();
    render();
  };
  const type = (): void => {
    typingCategory = true;
    render();
    document.querySelector<HTMLElement>("#category")?.focus();
  };
  if (category && !typingCategory) {
    return prop("Category", "grid",
      button("category-change", "chip on", type, [bdi(category, "cut")], { "aria-label": `Category ${category}. Change`, title: "Change" }),
      button("category-remove", "link", () => set(""), ["Remove"], { "aria-label": "Remove category" }));
  }
  if (suggested && !typingCategory) {
    return prop("Category", "grid",
      button("category-apply", "chip dash", () => set(suggested), [bdi(suggested, "cut"), "?", icon("check", 11)],
        { "aria-label": `Use the suggested category ${suggested}`, title: "Suggested from the page. Click to use it" }),
      button("category-other", "chip", type, ["Other"]));
  }
  return prop("Category", "grid",
    el("input", {
      id: "category", value: category, dir: "auto", list: "categories", autocomplete: "off", maxlength: 256,
      placeholder: isLocked() ? "none (no suggestion while locked)" : "none", "aria-label": "Category",
      input: (event: Event) => { category = (event.target as HTMLInputElement).value; typingCategory = true; saveDraft(); },
      change: () => { typingCategory = false; },
    }),
    el("datalist", { id: "categories" }, ...(lookup?.categories ?? []).map((name) => el("option", { value: name }))));
}

function properties(): HTMLElement {
  const suggested = !isLocked() && !category && lookup?.suggestedCategory;
  const summary = [`${tags.length} ${tags.length === 1 ? "tag" : "tags"}`, category || (suggested ? "category suggested" : "")]
    .filter(Boolean).join(" · ");
  const { host, pathname } = new URL(tab.url);
  return el("div", { class: "x-pwrap" },
    button("props", "x-ph", () => {
      propsOpen = !propsOpen;
      if (settings.props === "left") void writeSettings({ propsOpen });
      render();
    }, [icon(propsOpen ? "down" : "next", 12), el("b", {}, "Properties"), !propsOpen && bdi(summary, "cut sum")],
    { "aria-expanded": String(propsOpen), "aria-controls": "props-list" }),
    propsOpen && el("div", { id: "props-list", class: "x-props scroll", role: "group", "aria-label": "Properties" },
      prop("Source", "link", el("span", { class: "cut fixed", title: tab.url }, el("bdi", { dir: "ltr" }, host + pathname))),
      prop("Author", "person", el("input", {
        id: "author", value: author ?? "", dir: "auto", autocomplete: "off", maxlength: 200,
        placeholder: "Unknown", "aria-label": "Author",
        input: (event: Event) => { author = (event.target as HTMLInputElement).value; saveDraft(); },
      })),
      prop("Published", "clock", el("input", {
        id: "published", value: published ?? "", placeholder: "YYYY-MM-DD", maxlength: 10, dir: "ltr",
        "aria-label": "Published", input: (event: Event) => { published = (event.target as HTMLInputElement).value; saveDraft(); },
      })),
      prop("Saved", "clock", el("span", { class: "fixed" }, "now")),
      tagRow(), categoryRow()));
}

function preview(): HTMLElement {
  const text = markdown();
  if (!capture) {
    return el("div", { id: "preview", class: "x-prev scroll empty" }, captureProblem ?? "Reading the page");
  }
  if (view === "markdown") {
    const box = el("textarea", {
      id: "markdown", class: "x-prev x-md scroll", spellcheck: "false", dir: "auto",
      "aria-label": "The note as Markdown. You can change it before saving",
      input: (event: Event) => { edited = (event.target as HTMLTextAreaElement).value; saveDraft(); },
    });
    box.value = text;
    return box;
  }
  const box = el("div", {
    id: "preview", class: "x-prev md scroll", tabindex: 0, role: "region",
    "aria-label": "The note as it will read. To change it, switch to Markdown",
  });
  renderMarkdown(text, box);
  return box;
}

/** A pre-vault hub only reports a path. Its synthetic flags say nothing about protection. */
function vaultState(entry?: VaultInfo): { symbol: SVGSVGElement; label: string } {
  const state = (sign: Icon, label: string) => {
    const symbol = icon(sign, 16);
    symbol.classList.add("vault-" + sign);
    return { symbol, label };
  };
  if (!entry || legacyVault) return state("vault", "Encryption unknown");
  const partial = entry.encryption === "partial";
  const coverage = partial
    ? "Partly encrypted" + (entry.encryptedPercent === undefined ? "" : ` (${entry.encryptedPercent}%)`)
    : entry.encrypted ? "Encrypted" : "Not encrypted";
  if (entry.locked) return state("lock", coverage + ", locked");
  return state(partial ? "partial" : entry.encrypted ? "shield" : "folder", coverage);
}

function vaultMenu(): HTMLElement {
  const list = offered();
  const item = (id: string, entry: VaultInfo): HTMLElement => {
    const { symbol, label } = vaultState(entry);
    const details = [label, entry.open && vaults.length > 1 && "open in the app", entry.id === settings.defaultVault && "default"];
    return button(id, "", () => void chooseVault(entry.id),
      [symbol, el("span", { class: "vault-details grow" }, bdi(entry.name, "cut"), el("small", {}, details.filter(Boolean).join(", "))),
        entry.id === vault && icon("check", 14)],
      { role: "menuitemradio", "aria-checked": String(entry.id === vault), tabindex: -1 });
  };
  return el("div", { id: "vault-menu", class: "x-menu scroll", role: "menu", "aria-label": "Save this clip to", keydown: menuKey as (event: never) => void },
    el("div", { class: "x-lab" }, "Save this clip to"),
    ...list.map((entry, i) => item(`vault-${i}`, entry)),
    el("hr", {}),
    button("vault-settings", "", openSettings, [icon("settings", 14), "Choose which vaults appear here"], { role: "menuitem", tabindex: -1 }));
}

function menuKey(event: KeyboardEvent): void {
  const items = [...main.querySelectorAll<HTMLElement>("#vault-menu button")];
  const at = items.indexOf(document.activeElement as HTMLElement);
  const go = (index: number): void => items[(index + items.length) % items.length]?.focus();
  switch (event.key) {
    case "ArrowDown": go(at + 1); break;
    case "ArrowUp": go(at - 1); break;
    case "Home": go(0); break;
    case "End": go(-1); break;
    case "Tab":
    case "Escape": closeMenu(); break;
    default: return;
  }
  event.preventDefault();
  event.stopPropagation();
}

function closeMenu(): void {
  if (!menuOpen) return;
  menuOpen = false;
  render();
  document.querySelector<HTMLElement>("#vault")?.focus();
}

function why(): HTMLElement {
  const name = nameOf(vault), open = vaults.find((entry) => entry.open);
  const warn = (sign: Icon, ...text: Child[]): HTMLElement => el("p", { id: "why", class: "x-why warn" }, icon(sign, 13), el("span", {}, ...text));
  if (notice !== undefined) return warn("warn", notice);
  if (isLocked()) return warn("lock", bdi(name), " is locked. This page is saved now and waits, encrypted. You can read it after unlocking.");
  if (mustWait()) {
    return warn("info", ...(open ? ["The app has ", bdi(open.name), " open. "] : []), "This page is saved now and is filed when you open ", bdi(name), " in the app.");
  }
  if (lookup?.clip) {
    return el("p", { id: "why", class: "x-why" }, icon("file", 13),
      button("already", "link", () => show("repeat"), ["You already clipped this page"]));
  }
  if (vault !== usual) return warn("info", "Only this clip goes to ", bdi(name), ". Your usual vault here stays ", bdi(nameOf(usual)), ".");
  if (rule) return el("p", { id: "why", class: "x-why" }, icon("site", 13), el("span", {}, "Chosen by your rule for ", el("bdi", { dir: "ltr" }, rule)));

  return el("p", { id: "why", class: "x-why" }, el("span", {},
    vaults.length > 1 ? "Your default vault" : "Your vault", settings.lastFolder ? " and the folder you used last" : " and its Clips folder"));
}

function clipScreen(): View {
  const selected = vaultState(vaults.find(entry => entry.id === vault));
  const words = (markdown().match(/\S+/g) ?? []).length;
  const body: Child[] = [
    el("textarea", {
      id: "title", class: "x-title", rows: 1, dir: "auto", maxlength: 512, "aria-label": "Title", placeholder: "Title",
      input: (event: Event) => { title = (event.target as HTMLTextAreaElement).value.replace(/\n/g, " "); saveDraft(); },
      keydown: ((event: KeyboardEvent) => { if (event.key === "Enter") event.preventDefault(); }) as (event: never) => void,
    }, title ?? ""),
    el("div", { class: "row" },
      seg("What to save", "mode", [["article", "Article"], ["page", "Page"], ["selection", "Selection"]], mode, (value) => void chooseMode(value as CaptureMode)),
      el("span", { class: "grow" }),
      capture && el("span", { class: "muted small" }, `${words.toLocaleString("en")} ${words === 1 ? "word" : "words"}`)),
    properties(),
    el("div", { class: "x-pvh" }, el("span", { class: "x-lab" }, "Preview"), el("span", { class: "grow" }),
      seg("Preview as", "view", [["rendered", "Rendered"], ["markdown", "Markdown"]], view, (value) => {
        view = value as Settings["view"];
        render();
        document.querySelector<HTMLElement>(`#view-${view}`)?.focus();
      }, true)),
    preview(),
    el("div", { class: "x-dest2", role: "group", "aria-label": "Where it is saved" },
      button("vault", "", () => {
        menuOpen = !menuOpen;
        render();
        (main.querySelector<HTMLElement>('#vault-menu [aria-checked="true"]') ?? document.querySelector<HTMLElement>("#vault"))?.focus();
      }, [selected.symbol, el("b", { class: "cut" }, bdi(nameOf(vault))), icon("down", 11)],
      { "aria-haspopup": "menu", "aria-expanded": String(menuOpen), title: selected.label,
        "aria-label": `Vault: ${nameOf(vault)}, ${selected.label}. Change`, disabled: busy }),
      el("span", { class: "sl", "aria-hidden": "true" }, "/"),
      button("folder", "grow", chooseFolder, [icon("folder", 14), el("b", { class: "cut start" }, el("bdi", { dir: "ltr" }, label(dest))), icon("down", 11)],
        { "aria-label": `Folder: ${label(dest)}. Change`, title: label(dest), disabled: busy }),
      menuOpen && vaultMenu()),
    why(),
  ];
  const foot = el("div", { class: "x-f save" },
    button("save", "btn pri lg grow", () => void save(), [icon("clip", 16), busy ? "Saving to " : "Save to ", bdi(nameOf(vault), "cut")],
      { disabled: busy || !capture, "aria-keyshortcuts": "Alt+S", title: "Alt+S" }));
  return { body, foot };
}

function focusNode(path: string | undefined): void {
  if (path === undefined) return;
  for (const node of main.querySelectorAll<HTMLElement>(".node")) {
    node.tabIndex = node.dataset.path === path ? 0 : -1;
    if (node.dataset.path === path) node.focus();
  }
}

function toggle(path: string): void {
  if (!closed.delete(path)) closed.add(path);
  if (closed.has(path) && `${pick}/`.startsWith(`${path}/`)) pick = path;
  render();
  focusNode(path);
}

function treeKey(event: KeyboardEvent): void {
  const node = (event.target as HTMLElement).closest<HTMLElement>(".node");
  if (!node) return;
  const paths = [...main.querySelectorAll<HTMLElement>(".node")].map((item) => item.dataset.path!);
  const path = node.dataset.path!, at = paths.indexOf(path), open = node.getAttribute("aria-expanded");
  switch (event.key) {
    case "ArrowDown": focusNode(paths[at + 1]); break;
    case "ArrowUp": focusNode(paths[at - 1]); break;
    case "Home": focusNode(paths[0]); break;
    case "End": focusNode(paths.at(-1)); break;
    case "ArrowRight":
      if (open === "false") toggle(path);
      else if (open === "true") focusNode(paths[at + 1]);
      break;
    case "ArrowLeft":
      if (open === "true") toggle(path);
      else if (path && !query.trim()) focusNode(parentOf(path));
      break;
    case "Enter": useFolder(path); break;
    case " ": pick = path; render(); focusNode(path); break;
    default: return;
  }
  event.preventDefault();
}

function tree(): HTMLElement {
  const rows = treeRows(folders, clips, closed, query);
  const reachable = rows.some(({ path }) => path === pick) ? pick : rows[0]?.path;
  const flat = query.trim() !== "";
  const box = el("div", { id: "tree", class: "x-tree scroll", role: "tree", "aria-label": "All folders", keydown: treeKey as (event: never) => void },
    ...rows.map((row) => {
      const node = el("div", {
        class: "node", role: "treeitem", "aria-level": row.level, "aria-selected": String(row.path === pick),
        "aria-expanded": row.parent ? String(row.open) : undefined, tabindex: row.path === reachable ? 0 : -1,
        "aria-label": `${leaf(row.path)}${row.protected ? ", protected" : row.isNew ? ", new" : row.clips === undefined ? "" : `, ${row.clips} ${row.clips === 1 ? "clip" : "clips"}`}`,
        title: label(row.path), "data-path": row.path,
        click: () => { pick = row.path; adding = false; render(); focusNode(row.path); },
        dblclick: () => useFolder(row.path),
      },
      row.parent && row.path !== "" ? el("span", { class: "twist", click: (event: Event) => { event.stopPropagation(); toggle(row.path); } },
        icon(row.open ? "down" : "next", 12)) : el("span", { class: "twist" }),
      icon(row.protected ? "lock" : "folder", 16), bdi(flat ? label(row.path) : leaf(row.path), "cut"),
      row.path === pick && icon("check", 16),
      el("small", {}, row.isNew ? "New" : row.clips === undefined ? "" : String(row.clips)));
      node.style.paddingInlineStart = `${Math.min(5, row.level - 1) * 17}px`;
      return node;
    }));
  if (rows.length === 0) box.append(el("p", { class: "muted pad" }, "No folder with that name."));
  return box;
}

function folderScreen(): View {
  const recent = recents.slice(0, 4);
  return {
    sub: el("div", { class: "x-sub" }, button("cancel", "btn sm quiet", () => show("clip"), [icon("left", 14), "Back"]),
      el("b", { class: "cut" }, "Folder in ", bdi(nameOf(vault)))),
    body: [
      el("label", { class: "field", for: "find" }, icon("search", 15), el("input", {
        id: "find", type: "search", dir: "auto", placeholder: "Find a folder", "aria-label": "Find a folder", autocomplete: "off", value: query,
        input: (event: Event) => {
          query = (event.target as HTMLInputElement).value;
          main.querySelector("#tree")!.replaceWith(tree());
        },
        keydown: ((event: KeyboardEvent) => {
          if (event.key !== "ArrowDown" && event.key !== "Enter") return;
          event.preventDefault();
          const first = main.querySelector<HTMLElement>(".node");
          if (event.key === "Enter" && query.trim() && first) useFolder(first.dataset.path);
          else if (event.key === "Enter") useFolder();
          else focusNode(first?.dataset.path);
        }) as (event: never) => void,
      })),
      recent.length > 0 && el("div", {}, el("div", { class: "x-lab" }, "Recent"), el("div", { class: "x-chips" }, ...recent.map((path, i) =>
        button(`pick-${i}`, path === pick ? "chip on" : "chip", () => {
          for (let at = path; at; at = parentOf(at)) closed.delete(parentOf(at));
          pick = path;
          query = "";
          render();
          revealPick();
        }, [bdi(leaf(path), "cut")], { "aria-label": `Choose ${label(path)}`, title: label(path), "aria-pressed": String(path === pick) })))),
      tree(),
      adding
        ? el("div", { class: "stack" }, el("form", { class: "new-folder", submit: (event: Event) => { event.preventDefault(); addFolder(); } },
          el("input", { id: "new-name", class: "input grow", dir: "auto", placeholder: `New folder in ${leaf(pick)}`, "aria-label": `New folder in ${label(pick)}`, autocomplete: "off", maxlength: 120, "aria-invalid": addError ? "true" : undefined }),
          el("button", { id: "new-add", type: "submit", class: "btn" }, "Add"),
          button("new-cancel", "btn quiet", () => { adding = false; render(); document.querySelector<HTMLElement>("#new")?.focus(); }, ["Cancel"])),
        addError !== "" && el("p", { class: "muted small", role: "alert" }, addError))
        : button("new", "btn sm quiet start", () => {
          adding = true;
          addError = "";
          render();
          document.querySelector<HTMLElement>("#new-name")?.focus();
          revealPick();
        }, [icon("plus", 14), "New folder in ", bdi(leaf(pick), "cut")]),
    ],
    foot: el("div", { class: "x-f" }, pathText(label(pick), "muted small grow"),
      button("use", "btn pri", () => useFolder(), ["Use ", bdi(leaf(pick), "cut")], { "aria-label": `Use ${label(pick)}` })),
  };
}

function feedSection(feed: DetectedFeed, i: number): HTMLElement {
  const { host, pathname, search } = new URL(feed.url);
  const known = following.has(feed.url), topic = following.get(feed.url), text = feedNote.get(feed.url);
  return el("section", { class: "x-feed" },
    el("div", { class: "row" }, icon("rss", 16),
      el("div", { class: "grow min" }, el("b", { class: "cut" }, bdi(feed.title ?? host)),
        el("div", { class: "muted small cut", title: feed.url }, el("bdi", { dir: "ltr" }, host + pathname + search))),
      known ? el("span", { class: "chip on" }, icon("check", 12), "Following")
        : button(`follow-${i}`, "btn sm pri", () => void follow(feed), ["Follow"], { disabled: busy, "aria-label": `Follow ${feed.title ?? host}` })),
    known
      ? el("div", { class: "row" }, topic ? el("span", { class: "chip" }, bdi(topic, "cut")) : el("span", { class: "muted small" }, "No category"), el("span", { class: "grow" }),
        button(`manage-${i}`, "link", () => void openInApp({ view: "feeds", vault }), [icon("open", 14), "Manage feeds"]))
      : el("label", { class: "row small", for: `topic-${i}` }, el("span", { class: "muted" }, "Category"), el("input", {
        id: `topic-${i}`, class: "input grow", dir: "auto", list: "topics", autocomplete: "off", maxlength: 256, placeholder: "none", value: feedCategory.get(feed.url) ?? "",
        input: (event: Event) => { feedCategory.set(feed.url, (event.target as HTMLInputElement).value); },
      })),
    text !== undefined && el("p", { class: "x-why warn", role: "alert" }, icon("warn", 13), el("span", {}, text)));
}

function feedScreen(): View {
  const topics = [...new Set([...following.values(), ...(lookup?.categories ?? [])].filter((name): name is string => Boolean(name)))];
  const offline = offlineReason !== undefined || vault === undefined || vaults.length === 0;
  return {
    body: [
      feeds === undefined ? el("p", { class: "muted" }, "Looking for feeds")
        : feeds.length === 0 ? note("rss", "", el("b", {}, "No feed on this page"), el("div", { class: "muted small" }, "Try the home page of the site."))
          : el("div", { id: "page-feeds", class: "scroll pagefeeds" }, ...feeds.map(feedSection)),
      el("datalist", { id: "topics" }, ...topics.map((name) => el("option", { value: name }))),
      isLocked() ? note("lock", "warn", el("b", {}, bdi(nameOf(vault)), " is locked"),
        el("div", { class: "small" }, "Feeds are paused and their names are hidden. A feed you follow now is added after you unlock in the app."))
        : mustWait() && note("info", "warn", el("b", {}, bdi(nameOf(vault)), " is not open in the app"),
          el("div", { class: "small" }, "A feed you follow now is added when you open this vault in the app.")),
      feedList?.items !== undefined && feedList.items.length > 0 && el("div", { class: "yours" },
        el("div", { class: "x-lab row" }, el("span", { class: "grow cut" }, "Your feeds in ", bdi(nameOf(vault))),
          el("span", { class: "plain" }, `${feedList.unread ?? 0} unread`)),
        el("div", { id: "your-feeds", class: "scroll feedrows" }, ...feedList.items.map((row, i) =>
          button(`feed-${i}`, "x-row", () => void openInApp({ view: "feeds", vault }), [
            el("span", { class: "grow cut" }, el("b", { class: row.unread ? "" : "read" }, bdi(row.title)), row.category !== undefined && el("span", { class: "muted small" }, " ", bdi(row.category))),
            row.moved ? el("span", { class: "chip warn" }, icon("warn", 12), "moved") : el("span", { class: "n" }, row.unread ? String(row.unread) : ""),
          ], { "aria-label": `${row.title}, ${row.moved ? "moved, " : ""}${row.unread} unread. Open the reader` })))),
      offline && tab.tabId >= 0 && !isRestrictedTabUrl(tab.url) && note("offline", "warn", el("b", {}, "ClipCatcher is not running"),
        el("div", { class: "small" }, "Open the app to follow a feed.")),
      notice !== undefined && el("p", { class: "x-why warn" }, icon("warn", 13), el("span", {}, notice)),
    ],
    foot: el("div", { class: "x-f" }, el("span", { class: "grow muted small" }, "Reading happens in the app"),
      button("back", "btn", backToClip, [icon("clip", 14), "Clip this page"]),
      button("reader", "btn pri", () => void openInApp(mustWait() ? {} : { view: "feeds", vault }), ["Open reader"])),
  };
}

/** The screen behind the Clip tab. */
function clipTab(): Screen {
  if (tab.tabId < 0 || isRestrictedTabUrl(tab.url)) return "restricted";
  return offlineReason ? "offline" : vaults.length > 0 ? "clip" : "loading";
}

/** The folder of a saved file, as people read it. */
const folderOf = (filePath: string): string => label(parentOf(filePath).replace(/^clips\/?/, ""));

function okHead(sign: Icon, kind: string, heading: Child[], ...under: Child[]): HTMLElement {
  return el("div", { class: "x-ok" }, el("div", { class: `okic ${kind}` }, icon(sign, 22)), el("h2", {}, ...heading), ...under);
}

function savedScreen(): View {
  const { title: name, filePath, folder, itemId, waiting: waits } = receipt!;
  const vaultText = bdi(nameOf(receipt!.vault));
  const next = el("div", { class: "x-note" }, icon("folder", 16), el("div", { class: "grow min" },
    el("small", { class: "muted" }, "The next clip in ", bdi(nameOf(receipt!.vault)), " goes to"), el("b", { class: "cut block" }, bdi(label(home)))));
  const warning = notice !== undefined && el("p", { class: "x-why warn", role: "alert" }, icon("warn", 13), el("span", {}, notice));
  if (waits) {
    const locked = receipt!.waitingIn === "folder" || vaults.find((entry) => entry.id === receipt!.vault)?.locked !== false;
    return { body: [
      okHead("check", "", receipt!.waitingIn === "folder" ? ["Saved to ", bdi(leaf(folder))] : ["Saved"], el("div", { class: "muted" }, receipt!.waitingIn === "folder" ? "Unlock the folder to read it." : locked ? "You can read it after unlocking." : "You can read it after opening the vault in the app.")),
      locked
        ? note("lock", "", "It waits, encrypted, and is filed in ", el("b", {}, bdi(label(folder))), " in ", el("b", {}, vaultText), " when you unlock in the app.")
        : note("clock", "", "It waits and is filed in ", el("b", {}, bdi(label(folder))), " when you open ", el("b", {}, vaultText), " in the app."),
      warning,
      el("div", { class: "row center" },
        button("open", "btn pri", () => void openInApp({}), [locked ? "Open the app to unlock" : "Open the app"]),
        button("undo", "btn", () => void undo(), [icon("undo", 14), "Undo"], { disabled: busy })),
    ] };
  }
  return { body: [
    okHead("check", "", ["Saved to ", vaultText], el("b", { class: "cut block" }, bdi(name)),
      el("div", { class: "mono muted small wrap", dir: "auto" }, filePath || folderOf(filePath))),
    warning,
    el("div", { class: "row center" },
      button("open", "btn pri", () => void openInApp({ view: "clip", itemId, vault: receipt!.vault }), [icon("open", 14), "Open in app"]),
      button("undo", "btn", () => void undo(), [icon("undo", 14), "Undo"], { disabled: busy })),
    (tags.length > 0 || category) && el("div", { class: "x-props" },
      tags.length > 0 && prop("Tags", "tag", ...tags.map((tag) => el("span", { class: "tag" }, "#", bdi(tag)))),
      category && prop("Category", "grid", el("span", { class: "chip on" }, bdi(category, "cut")))),
    next,
  ] };
}

function repeatScreen(): View {
  const clip = lookup!.clip!;
  return {
    sub: el("div", { class: "x-sub" }, button("back", "btn sm quiet", () => show("clip"), [icon("left", 14), "Back"])),
    body: [
      okHead("info", "warn", ["You already clipped this page"], el("b", { class: "cut block" }, bdi(clip.title)),
        el("div", { class: "muted small" }, "In ", pathText(folderOf(clip.filePath), ""), ", ", bdi(nameOf(vault)))),
      el("p", { class: "muted center" }, "Open the clip you have, or keep it and save a second file in ", el("b", {}, bdi(leaf(dest))), "."),
      notice !== undefined && el("p", { class: "x-why warn", role: "alert" }, icon("warn", 13), el("span", {}, notice)),
      el("div", { class: "row center wrapping" },
        button("open", "btn pri", () => void openInApp({ view: "clip", itemId: clip.itemId, vault }), [icon("open", 14), "Open in app"]),
        button("another", "btn", () => void save(true), [busy ? "Saving" : "Save a second copy"], { disabled: busy || !capture })),
    ],
  };
}

function offlineScreen(): View {
  const { title: heading, text, retry, missing } = offlineReason!;
  const here = waiting.some((entry) => entry.url === tab.url);
  const full = waiting.length >= 5;
  const canKeep = !outstandingSave && capture !== undefined && vault !== undefined;
  return {
    body: [
      okHead("offline", "warn", [heading], el("div", { class: "muted narrow" }, text)),
      retry !== undefined && el("p", { class: "x-why warn", role: "alert" }, icon("warn", 13), el("span", {}, retry)),
      el("div", { class: "row center" },
        missing ? webLink("get-app", "btn pri", DOWNLOAD, "Download ClipCatcher")
          : button("start", "btn pri", () => void startApp(), ["Open ClipCatcher"], { disabled: busy }),
        button("retry", "btn", () => { offlineReason!.retry = undefined; void connect(Promise.resolve(), { folder: dest || undefined, vault }); }, [icon("refresh", 14), "Try again"])),
      notice !== undefined && el("p", { class: "x-why warn", role: "alert" }, icon("warn", 13), el("span", {}, notice)),
      waiting.length > 0 && note("clock", "warn",
        el("b", {}, waiting.length === 1 ? "1 page is waiting" : `${waiting.length} pages are waiting`),
        el("div", { class: "small" }, "They are saved when this window next finds the app running. They wait in the browser's memory: closing the browser loses them."),
        el("ul", { class: "x-wait" }, ...waiting.map((entry, i) => el("li", { class: "row" }, icon("clip", 13),
          el("span", { class: "cut grow" }, bdi(entry.title)),
          button(`drop-${i}`, "link", () => void dropWaiting(entry.opId), ["Remove"], { "aria-label": `Remove ${entry.title} from the waiting pages` }))))),
      missing && el("ol", { class: "x-install" }, ...["Download the app for Windows, macOS or Linux, and install it.",
        "Open ClipCatcher and choose where your clips are kept.", "Come back to this window. It connects by itself."].map((step) => el("li", {}, el("span", {}, step)))),
      missing ? el("div", { class: "row center" }, webLink("website", "link", WEBSITE, "What is ClipCatcher?", 12))
        : el("p", { class: "muted small center" }, "Not installed yet? ", webLink("get-app", "link", DOWNLOAD, "Get ClipCatcher", 12)),
    ],
    foot: canKeep ? el("div", { class: "x-f save" },
      button("keep", "btn lg grow", () => void keep(), [icon("clip", 14),
        here ? "This page is waiting" : full ? "No room for more pages" : busy ? "Keeping this page" : "Keep this page until the app opens"],
      { disabled: busy || here || full })) : undefined,
  };
}

function restrictedScreen(): View {
  return { body: [okHead("file", "warn", ["This page cannot be clipped"],
    el("div", { class: "muted narrow" }, "The browser keeps extensions away from its own pages, PDF files and the extension store. Open an article and try again."))] };
}

const screens: Record<Screen, () => View> = {
  recover: () => ({ body: [
    el("p", { role: "status" }, notice ?? ""),
    button("check-save", "btn pri", () => { show("loading"); void connect(Promise.resolve(), undefined); }, ["Check again"]),
    el("p", { class: "muted" }, "The previous save may have succeeded. Dismissing stops recovery."),
    button("dismiss-save", "btn", async () => {
      show("loading");
      await forgetOperation(recoveryKey);
      notice = undefined;
      await connect(Promise.resolve(), undefined);
    }, ["Dismiss and return to clip"]),
  ] }),
  loading: () => ({ body: [el("p", { class: "muted" }, "Reading the page")] }),
  clip: clipScreen, folders: folderScreen, feeds: feedScreen,
  saved: savedScreen, repeat: repeatScreen, offline: offlineScreen, restricted: restrictedScreen,
};

function feedLine(): HTMLElement | undefined {
  if (screen !== "clip" || !feeds?.length) return undefined;
  const first = feeds[0]!, all = feeds.every(({ url }) => following.has(url));
  return button("feedline-open", "x-feedline", () => { notice = undefined; show("feeds"); }, [
    icon("rss", 14),
    el("span", { class: "grow cut" }, ...(feeds.length === 1
      ? ["This site has a feed: ", el("b", {}, bdi(first.title ?? new URL(first.url).host))] : [`This site has ${feeds.length} feeds`])),
    all ? el("span", { class: "ok" }, icon("check", 12), "Following") : el("span", { class: "go" }, "Follow"),
    icon("next", 12),
  ]);
}

function render(): void {
  const active = document.activeElement as HTMLInputElement | null;
  const focus = active?.id;
  const range = active instanceof HTMLInputElement && active.type === "text" || active instanceof HTMLTextAreaElement
    ? [active.selectionStart, active.selectionEnd] : undefined;
  const scrolled = new Map([...main.querySelectorAll<HTMLElement>(".scroll[id]")].map((list) => [list.id, list.scrollTop]));
  const sameScreen = main.dataset.screen === screen;
  const offline = offlineReason !== undefined;

  connection.replaceChildren(...(screen === "loading" && !offline || screen === "restricted" ? []
    : offline ? [icon("offline", 12), offlineReason!.missing ? "App not installed" : "App not running"] : [icon("check", 12), "Connected"]));
  connection.className = `chip ${offline ? "warn" : "on"}`;
  connection.hidden = connection.childNodes.length === 0;

  const line = feedLine();
  feedSlot.replaceChildren(...(line ? [line] : []));
  const withTabs = screen === "clip" || screen === "feeds" || screen === "loading" || screen === "restricted";
  tabs.hidden = !withTabs;
  const onFeeds = screen === "feeds";
  tabs.replaceChildren(
    button("tab-clip", "", () => { if (onFeeds) backToClip(); }, [icon("clip", 14), "Clip"],
      { role: "tab", "aria-selected": String(!onFeeds), tabindex: onFeeds ? -1 : 0 }),
    button("tab-feeds", "", () => { notice = undefined; show("feeds"); },
      [icon("rss", 14), "Feeds", feeds !== undefined && feeds.length > 0 && el("span", { class: "num" }, String(feeds.length))],
      { role: "tab", "aria-selected": String(onFeeds), tabindex: onFeeds ? 0 : -1 }));

  const made = screens[screen]();
  main.dataset.screen = screen;
  main.replaceChildren(...[made.sub, el("div", { class: `x-b ${screen}` }, ...made.body.filter((child): child is Node | string => Boolean(child))), made.foot]
    .filter((child): child is HTMLElement => child !== undefined));
  main.setAttribute("aria-busy", String(busy || screen === "loading"));

  if (sameScreen) {
    for (const list of main.querySelectorAll<HTMLElement>(".scroll[id]")) list.scrollTop = scrolled.get(list.id) ?? 0;
  }
  const next = focus ? document.getElementById(focus) as HTMLInputElement | null : null;
  if (next) {
    next.focus();
    if (range) next.setSelectionRange(range[0]!, range[1]!);
  } else if (!sameScreen && screen === "clip") {
    document.querySelector<HTMLElement>("#save")?.focus();
  } else if (!sameScreen && screen !== "loading") {
    main.querySelector<HTMLElement>(".btn.pri, .btn, .link")?.focus();
  }
}

function openSettings(): void {
  void chrome.runtime.openOptionsPage();
}

document.querySelector("#settings")!.addEventListener("click", openSettings);
document.querySelector("#open-app")!.addEventListener("click", () => void openInApp({}));
tabs.addEventListener("keydown", (event) => {
  if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
  event.preventDefault();
  if (screen === "feeds") backToClip();
  else { notice = undefined; show("feeds"); }
  document.querySelector<HTMLElement>(screen === "feeds" ? "#tab-feeds" : "#tab-clip")?.focus();
});
document.addEventListener("keydown", (event) => {
  if (event.altKey && !event.ctrlKey && !event.metaKey && event.code === "KeyS") {
    event.preventDefault();
    if (screen === "clip") void save();
    else if (screen === "offline") void keep();
  } else if (event.key === "Escape" && !event.defaultPrevented) {
    if (menuOpen) closeMenu();
    else if (screen === "folders" || screen === "repeat") show("clip");
    else if (screen === "feeds") backToClip();
    else return;
    event.preventDefault();
  }
});
document.addEventListener("click", (event) => {
  if (menuOpen && !(event.target as HTMLElement).closest("#vault-menu, #vault")) {
    menuOpen = false;
    render();
  }
});

void start();

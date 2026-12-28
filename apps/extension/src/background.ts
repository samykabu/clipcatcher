import {
  BridgeErrorClass,
  isNotRunning,
  isTransient,
  feedCount,
  isValidDestinationPath,
  listDestinations,
  listFolders,
  listVaults,
  lookupPage,
  openApp,
  operationStatus,
  requestStatus,
  sendClipSave,
  sendFeedSubscribe,
  undoClip,
  utf8ByteLength,
  type FeedCount,
  type HubVaultStatus,
  type VaultInfo,
} from "./bridge.js";
import { captureClip, type CaptureMode, type CaptureResult } from "./capture.js";
import { MAX_LOOKUP_FEEDS, MAX_MARKDOWN_BYTES } from "./contracts-runtime.js";
import { addWaiting, dropDraft, dropPathKeys, dropWaiting, readWaiting, rememberSave, restoreDefault } from "./memory.js";
import { isFeedCount, onCount, recount, sync as syncFeedBadge } from "./feed-badge.js";
import { showApp, showFeeds, showSaved } from "./icon.js";
import { mergeVaults, readSettings, writeSettings } from "./settings.js";
import { detectFeeds, isRestrictedTabUrl, RESTRICTED_PAGE_MESSAGE } from "./detection.js";
import { displayName, language, publication } from "./metadata.js";
import type { ClipSavePayload, RequestId } from "@clipperfeed/contracts";

export interface WorkerReply {
  ok: boolean;
  result?: unknown;
  error?: { kind: string; message: string; bridgeCode?: string };
  opId?: RequestId;
  state?: "done" | "pending" | "unknown";
}

interface TabInput {
  tabId: number;
  url: string;
}

interface CaptureInput extends TabInput {
  mode?: CaptureMode;
}

/** `vault` is the vault's id. `once` stays in the browser: it decides the next default folder. */
export type ClipInput = TabInput & Omit<ClipSavePayload, "requestId" | "feedSource"> & { vault: string; once: boolean };
export type SubscribeInput = TabInput & { feedUrl: string; title?: string; category?: string; vault?: string };

/** What the app said about itself and its vaults. */
export type VaultList =
  | { connected: false }
  | { connected: true; version: string; vaults: VaultInfo[]; /** An app from before vaults had ids. */ legacy: boolean };
export type { FeedCount };

export interface WaitingClip { opId: string; title: string; vaultName: string; url: string }

export type PopupOperation =
  | { kind: "clip"; opId: RequestId; payload: ClipInput }
  | { kind: "subscribe"; opId: RequestId; payload: SubscribeInput };

type Action = PopupOperation;

const inFlight = new Map<RequestId, Promise<WorkerReply>>();
const completed = new Map<RequestId, WorkerReply>();
const opInputs = new Map<RequestId, string>();
let bridgeIdle: Promise<unknown> = Promise.resolve();

// The hub accepts one pipe connection at a time.
function useBridge<T>(request: () => Promise<T>): Promise<T> {
  const pending = bridgeIdle.then(request);
  bridgeIdle = pending.catch(() => undefined);
  return pending;
}

function toWorkerReply(e: unknown): WorkerReply {
  if (e instanceof BridgeErrorClass) {
    return { ok: false, error: { kind: e.kind, message: e.message, bridgeCode: e.bridgeCode } };
  }
  return { ok: false, error: { kind: "invalid_response", message: String(e) } };
}

function failure(kind: string, message: string): WorkerReply {
  return { ok: false, error: { kind, message } };
}

// Only this extension's own popup may ask. A page, a content script, another
// extension or this popup opened as a tab is refused.
function isOwnSender(sender: chrome.runtime.MessageSender): boolean {
  if (sender.id !== chrome.runtime.id || sender.tab !== undefined || sender.frameId !== undefined) return false;
  const origin = `chrome-extension://${chrome.runtime.id}`;
  return sender.url?.split(/[?#]/)[0] === `${origin}/popup.html` &&
    (sender.origin === undefined || sender.origin === origin);
}

// The settings page lives in a tab. It may only ask about the connection.
const SETTINGS_KINDS = new Set(["vaults", "open"]);
function isOwnSettings(sender: chrome.runtime.MessageSender, message: unknown): boolean {
  const origin = `chrome-extension://${chrome.runtime.id}`;
  return sender.id === chrome.runtime.id && (sender.frameId === undefined || sender.frameId === 0) &&
    sender.url?.split(/[?#]/)[0] === `${origin}/options.html` &&
    (sender.origin === undefined || sender.origin === origin) &&
    SETTINGS_KINDS.has((message as { kind?: string } | undefined)?.kind ?? "") &&
    (message as { payload?: unknown }).payload === undefined;
}

// --- Vaults -----------------------------------------------------------------

/**
 * What the app said it can do, in its last hub.status. Unknown until one was
 * read. An app from before vaults had ids says nothing, and is then never
 * sent a vault id or one of the newer messages.
 */
let features: Set<string> | undefined;
/** The vaults as last listed, for what the icon shows after a save. */
let lastVaults: VaultInfo[] = [];
const can = (feature: "vaults" | "waiting" | "feedCount" | "pageMetadata" | "protectedFolders"): boolean => features?.has(feature) === true;

async function hubStatus() {
  const reply = await useBridge(requestStatus);
  if (reply.payload.connected) features = new Set((reply.payload as HubVaultStatus).features ?? []);
  return reply;
}

const vaultCode = (error: unknown): string | undefined =>
  error instanceof BridgeErrorClass && /^vault_(changed|locked|unknown)$/.test(error.bridgeCode ?? "") ? error.bridgeCode : undefined;

/** An older app names its one vault by path. The path stays out of storage: this id stands for it. */
export async function legacyVault(path: string): Promise<VaultInfo> {
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(path.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase()));
  const id = "p-" + Array.from(new Uint8Array(bytes).slice(0, 12), (byte) => byte.toString(16).padStart(2, "0")).join("");
  const name = path.split(/[\\/]/).filter(Boolean).at(-1) ?? "Vault";
  return { id, name: Array.from(name).slice(0, 120).join(""), encrypted: false, locked: false, open: true, available: true, waiting: 0 };
}

async function vaultList(): Promise<VaultList> {
  const { payload: hub } = await hubStatus();
  if (!hub.connected) return { connected: false };
  const vaults = can("vaults") ? await useBridge(listVaults) : [await legacyVault(hub.vaultPath)];
  lastVaults = vaults;
  // The settings page and the icon follow what the app just said.
  const settings = await writeSettings(current => mergeVaults(current, vaults));
  const main = vaults.find(({ id }) => id === settings.defaultVault);
  await showApp(main?.locked ? "locked" : "ok", main?.name);
  return { connected: true, version: hub.version, vaults, legacy: !can("vaults") };
}

/** The id to send with a request, or nothing for an app that has one vault and no ids. */
async function vaultField(vault: string | undefined): Promise<{ vaultId?: string }> {
  if (vault === undefined) return {};
  if (features === undefined) await hubStatus();
  return can("vaults") ? { vaultId: vault } : {};
}

const vaultName = async (id: string): Promise<string> =>
  (await readSettings()).vaults.find((vault) => vault.id === id)?.name ?? "your vault";

const VAULT_CHANGED = "ClipCatcher no longer offers this vault. Check the vault and the folder, then save again.";

function validId(value: unknown): value is RequestId {
  return typeof value === "string" && value.length > 0 && Array.from(value).length <= 128;
}

function validText(value: unknown, max: number): value is string {
  return typeof value === "string" && value.trim().length > 0 && Array.from(value).length <= max;
}

function hasTab(p: Record<string, unknown>): p is Record<string, unknown> & TabInput {
  return Number.isSafeInteger(p.tabId) && Number(p.tabId) >= 0 && typeof p.url === "string";
}

function hasMode(p: Record<string, unknown>): p is Record<string, unknown> & CaptureInput {
  return hasTab(p) && (p.mode === undefined || p.mode === "page" || p.mode === "article" || p.mode === "selection");
}

async function matchingTab({ tabId, url }: TabInput): Promise<chrome.tabs.Tab | undefined> {
  if (isRestrictedTabUrl(url)) return undefined;
  try {
    const tab = await chrome.tabs.get(tabId);
    if (tab.url === url) return tab;
  } catch {
    return undefined;
  }
}

const captureErrors = {
  extraction_failed: "No article was found here. Choose Page instead.",
  no_content: "There is no content to save.",
  capture_unavailable: "The page could not be captured. Reopen ClipCatcher on the page and try again.",
  content_too_large: "This capture is too large. Try saving the article or a selection.",
};

async function captureFromTab(input: CaptureInput): Promise<CaptureResult> {
  if (!await matchingTab(input)) return { ok: false, reason: "capture_unavailable" };
  const capture = await captureClip(input.mode, { tabId: input.tabId });
  return capture.ok && capture.url !== input.url ? { ok: false, reason: "capture_unavailable" } : capture;
}

const MAX_OPERATIONS = 16;
const RECOVERY_MS = 24 * 60 * 60 * 1000;

// Keep timestamps separate so a restart can replay the exact validated request.
async function recordOperation(action: Action): Promise<void> {
  await navigator.locks.request("operations", async () => {
    const session = chrome.storage.session;
    const all = await session.get(null);
    const key = "operation:" + action.opId;
    const now = Date.now();
    const old: string[] = [];
    const retained: string[] = [];
    let bytes = utf8ByteLength(JSON.stringify(action));
    const keys = Object.keys(all).filter(k => k !== key && (k.startsWith("operation:") || k === "lastOperation"))
      .sort((a, b) => (all["at:" + b] ?? 0) - (all["at:" + a] ?? 0));
    for (const k of keys) {
      const size = utf8ByteLength(JSON.stringify(all[k]));
      if (!inFlight.has(all[k]?.opId) && (now - (all["at:" + k] ?? 0) > RECOVERY_MS ||
          retained.length >= MAX_OPERATIONS - 1 || bytes + size > 3 * 1024 * 1024)) {
        old.push(k, "at:" + k);
      } else {
        bytes += size;
        retained.push(k);
      }
    }
    if (old.length) await session.remove(old);
    const record = { [key]: action, ["at:" + key]: now };
    try {
      await session.set(record);
    } catch (error) {
      // Browser accounting includes overhead and other session data. Never evict the offline queue.
      const stale = retained.filter(k => !inFlight.has(all[k]?.opId));
      if (!stale.length) throw error;
      await session.remove(stale.flatMap(k => [k, "at:" + k]));
      await session.set(record);
    }
  });
}

async function compact(action: Action, reply: WorkerReply): Promise<void> {
  const { opId, kind, payload } = action;
  const key = "operation:" + opId;
  const { tabId, url, vault, title } = payload;
  const targetFolder = kind === "clip" ? payload.targetFolder : undefined;
  if ((await chrome.storage.session.get(key))[key]) {
    await chrome.storage.session.set({ [key]: { kind, opId, payload: { tabId, url, vault, title, targetFolder }, reply } });
  }
}

async function runAction(action: Action, replay: boolean): Promise<WorkerReply> {
  const { kind, opId, payload } = action;
  if (kind === "subscribe" && !replay) {
    const tab = await matchingTab(payload);
    const detection = tab && await detectFeeds(tab);
    if (!detection?.ok) return { ...failure("restricted_tab", RESTRICTED_PAGE_MESSAGE), state: "done", opId };
    if (!detection.feeds.some(({ url }) => url === payload.feedUrl)) {
      return { ...failure("feed_unavailable", "This page no longer offers that feed. Reload the page, then try again."), state: "done", opId };
    }
  }
  if (!replay) {
    // Record the validated request before the native write so it can be replayed.
    await recordOperation(action);
  }
  if (kind === "subscribe") {
    const field = await vaultField(payload.vault);
    const response = await useBridge(() => sendFeedSubscribe({
      requestId: opId, feedUrl: payload.feedUrl, title: payload.title, category: payload.category, ...field,
    }));
    return { ok: true, state: "done", opId, result: { ...response.payload, type: response.type } };
  }

  // The folder and the default belong to the vault the popup showed. An app
  // with vault ids checks the id itself; an older one is asked which vault it has.
  const field = await vaultField(payload.vault);
  if (!("vaultId" in field)) {
    const list = await vaultList();
    if (list.connected && !list.vaults.some(({ id }) => id === payload.vault)) {
      return { ...failure("vault_changed", VAULT_CHANGED), state: "done", opId };
    }
  }
  const response = await useBridge(() => sendClipSave({
    ...field,
    requestId: opId,
    mode: payload.mode,
    url: payload.url,
    capturedAt: payload.capturedAt,
    ...(can("protectedFolders") && { protectedFolders: true as const }),
    ...(can("pageMetadata") && {
      author: payload.author, published: payload.published, site: payload.site, lang: payload.lang, dir: payload.dir,
    }),
    markdown: payload.markdown,
    title: payload.title,
    tags: payload.tags,
    category: payload.category,
    targetFolder: payload.targetFolder,
  }));
  if (response.payload.ok) {
    await settleSave(opId, payload);
    const name = await vaultName(payload.vault);
    // A waiting page cannot be read yet, so it gets no tick. A lock is shown only for a vault known to be locked.
    if (!(response.payload as { waiting?: boolean }).waiting) await showSaved(payload.tabId, name);
    else if (lastVaults.find(({ id }) => id === payload.vault)?.locked) await showApp("locked", name);
  }
  return { ok: true, state: "done", opId, result: { ...response.payload, type: response.type } };
}

/** A confirmed save sets the next default folder and ends the draft. Safe to repeat. */
async function settleSave(opId: RequestId, { vault, once, targetFolder, url }: ClipInput): Promise<void> {
  await rememberSave(vault, opId, targetFolder ?? "", once);
  await dropDraft(url);
}

function dispatch(action: Action, replay = false): Promise<WorkerReply> {
  const { opId } = action;
  const signature = JSON.stringify([action.kind, action.payload]);
  const seen = opInputs.get(opId);
  if (seen !== undefined && seen !== signature) {
    return Promise.resolve({ ...failure("invalid_request", "opId reuse with different input is rejected"), opId });
  }
  const stored = completed.get(opId);
  if (stored) return Promise.resolve(stored);
  const existing = inFlight.get(opId);
  if (existing) return existing;

  opInputs.set(opId, signature);
  const pending = runAction(action, replay)
    .then(async (reply) => {
      if (reply.state === "done") {
        completed.set(opId, reply);
        // A failure to shrink the record must not change a confirmed result.
        await compact(action, reply).catch(() => {});
      }
      return reply;
    })
    .catch((error) => ({ ...toWorkerReply(error), opId }))
    .finally(() => {
      inFlight.delete(opId);
      for (const id of opInputs.keys()) {
        if (opInputs.size <= MAX_OPERATIONS) break;
        if (!inFlight.has(id)) {
          opInputs.delete(id);
          completed.delete(id);
        }
      }
    });
  inFlight.set(opId, pending);
  return pending;
}

async function storedOperation(opId: RequestId): Promise<(Action & { reply?: WorkerReply }) | undefined> {
  const key = "operation:" + opId;
  const stored = await chrome.storage.session.get([key, "lastOperation"]);
  return stored[key] ?? stored.lastOperation;
}

async function recover(opId: RequestId): Promise<WorkerReply> {
  const stored = completed.get(opId);
  if (stored) return stored;
  if (inFlight.has(opId)) return { ok: true, opId, state: "pending" };
  try {
    // The bridge independently matches the requestId of this status query.
    const asked = await storedOperation(opId);
    if (asked?.opId === opId && asked.reply) return asked.reply;
    const field = await vaultField(asked?.opId === opId ? asked.payload?.vault : undefined);
    const { payload } = await useBridge(() => operationStatus(opId, { ...field, protectedFolders: can("protectedFolders") }));
    if (payload.opId !== opId) {
      return { ...failure("invalid_response", "operationStatus reply opId does not match queried opId"), opId };
    }
    if (payload.state !== "done") {
      if (asked?.opId !== opId) return { ok: true, opId, state: payload.state };
      // Older hubs also report unknown when the original receipt is inaccessible.
      if (field.vaultId) {
        const list = await vaultList();
        const target = list.connected && list.vaults.find(v => v.id === field.vaultId);
        if (!target || !target.open || target.locked) {
          return failure("vault_changed", "Open and unlock the original vault to check this save.");
        }
      }
      return await handleMessage(asked, true);
    }
    if (payload.result.requestId !== opId) {
      return { ...failure("invalid_response", "nested result requestId does not match opId"), opId };
    }
    if (payload.result.ok && asked?.opId === opId && asked.kind === "clip") {
      await settleSave(opId, asked.payload);
    }
    const reply: WorkerReply = { ok: true, opId, state: "done", result: payload.result };
    if (asked?.opId === opId) await compact(asked, reply).catch(() => {});
    return reply;
  } catch (error) {
    return { ...toWorkerReply(error), opId };
  }
}

/** Why the app did not open, in words for the popup. */
function openFailure(error: unknown): WorkerReply {
  const { kind, message } = toWorkerReply(error).error!;
  if (isOldHub(error)) return failure("unsupported", "Update the ClipCatcher app to open it from here.");
  if (isNotRunning(error)) return failure("not_running", "Open ClipCatcher from the Start menu.");
  if (kind === "host_missing") return failure(kind, "Install the ClipCatcher app on this PC, then try again.");
  if (kind === "version_mismatch") return failure(kind, "The app and this extension are different versions. Update both, then try again.");
  if (kind === "timeout") return failure(kind, "ClipCatcher did not answer in time. Try again.");
  return failure(kind, `ClipCatcher could not be reached (${message.replace(/\.$/, "")}). Try again.`);
}

function isOldHub(error: unknown): boolean {
  return error instanceof BridgeErrorClass && error.bridgeCode === "invalid_request";
}

export interface FolderList {
  folders: { path: string; clips?: number; protected?: true }[];
  clips?: number;
  truncated: boolean;
}

async function folders(vault: string | undefined): Promise<FolderList> {
  const field = await vaultField(vault);
  try {
    const { payload } = await useBridge(() => listFolders({ ...field, protectedFolders: can("protectedFolders") }));
    return { folders: payload.folders, clips: payload.clips, truncated: payload.truncated };
  } catch (error) {
    if (!isOldHub(error)) throw error;
    const { payload } = await useBridge(() => listDestinations({ protectedFolders: can("protectedFolders") }));
    // An older hub lists only some folders, so a missing one may still exist.
    return { folders: payload.destinations.map((path) => typeof path === "string" ? { path } : path), truncated: true };
  }
}

/** A clip as the popup sent it, checked. Saving and waiting take the same input. */
function clipInput(
  msg: { opId?: unknown }, input: Record<string, unknown>,
): { opId: RequestId; payload: ClipInput } | { error: WorkerReply } {
  if (!validId(msg.opId) || !hasMode(input) || input.mode === undefined || isRestrictedTabUrl(input.url)) {
    return { error: failure("invalid_request", "Clip needs an operation ID, page URL and valid clip mode.") };
  }
  const opId = msg.opId;
  const no = (kind: string, message: string) => ({ error: { ...failure(kind, message), opId } });
  const { tabId, url, mode, title, tags, category, targetFolder, markdown, capturedAt, vault, once } = input;
  const author = displayName(input.author);
  const site = displayName(input.site);
  const published = publication(input.published);
  const lang = language(input.lang);
  const dir = input.dir === "ltr" || input.dir === "rtl" ? input.dir : undefined;
  if (typeof markdown !== "string" || markdown.trim().length === 0 || typeof capturedAt !== "string" ||
      !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$/i.test(capturedAt) ||
      !Number.isFinite(Date.parse(capturedAt))) {
    return no("invalid_request", "A clip needs a captured preview. Preview the page and try again.");
  }
  if (utf8ByteLength(markdown) > MAX_MARKDOWN_BYTES) return no("content_too_large", captureErrors.content_too_large);
  if (!validText(title, 512) || (category !== undefined && !validText(category, 256))) {
    return no("invalid_request", "Use up to 512 characters for the title and 256 for the category.");
  }
  if (tags !== undefined && (!Array.isArray(tags) || tags.length > 32 ||
      tags.some((tag) => !validText(tag, 64)) || new Set(tags).size !== tags.length)) {
    return no("invalid_request", "Use up to 32 distinct tags with up to 64 characters each.");
  }
  if (!validId(vault) || typeof once !== "boolean") return no("invalid_request", "A clip needs a vault.");
  if (targetFolder !== undefined && (typeof targetFolder !== "string" || !isValidDestinationPath(targetFolder))) {
    return no("invalid_request", "Choose a valid vault destination.");
  }
  return { opId, payload: { author, published, site, lang, dir, tabId, url, mode, title, tags, category, targetFolder, markdown, capturedAt, vault, once } as ClipInput };
}

async function waitingClips(): Promise<WaitingClip[]> {
  return (await readWaiting<ClipInput>()).map(({ opId, title, vaultName, payload }) => ({ opId, title, vaultName, url: payload.url }));
}

let flushing: Promise<{ saved: number; waiting: WaitingClip[] }> | undefined;

/** Sends the pages that waited for the app. The request id is the one they waited under, so nothing is saved twice. */
function flush(): Promise<{ saved: number; waiting: WaitingClip[] }> {
  return flushing ??= (async () => {
    let saved = 0;
    for (const { opId } of await readWaiting<ClipInput>()) {
      // Hold only this item's claim across native I/O. Worker shutdown releases it.
      const offline = await navigator.locks.request("sending:" + opId, async () => {
        const entry = await navigator.locks.request("waiting", async () =>
          (await readWaiting<ClipInput>()).find(item => item.opId === opId));
        if (!entry) return false;
        const reply = await dispatch({ kind: "clip", opId, payload: entry.payload }, true);
        if (reply.ok && (reply.result as { ok?: boolean })?.ok) {
          await dropWaiting(opId);
          saved++;
        }
        return !reply.ok && unreachable.has(reply.error?.kind ?? "");
      });
      if (offline) break;
    }
    return { saved, waiting: await waitingClips() };
  })().finally(() => { flushing = undefined; });
}

const unreachable = new Set(["host_missing", "host_disconnected", "host_transport", "hub_unavailable", "timeout"]);
/** Messages whose failure says something about the app, not about the page. */
const TALKS_TO_APP = new Set(["status", "vaults", "feeds", "folders", "lookup", "undo", "open", "operation.status", "clip", "subscribe", "flush"]);

async function handleMessage(message: unknown, replay = false): Promise<WorkerReply> {
  const msg = message as { kind?: string; payload?: unknown; opId?: unknown } | undefined;
  const input = msg?.payload && typeof msg.payload === "object" && !Array.isArray(msg.payload)
    ? msg.payload as Record<string, unknown> : {};
  switch (msg?.kind) {
    case "status":
      return { ok: true, result: await hubStatus() };
    case "feeds": {
      // The Feeds tab's list. An app that cannot count feeds, and a vault that may not tell, give nothing.
      if (input.vault !== undefined && !validId(input.vault)) return failure("invalid_request", "Feeds need a vault.");
      const field = await vaultField(input.vault);
      if (!can("feedCount")) return { ok: true };
      try {
        return { ok: true, result: await useBridge(() => feedCount(field.vaultId)) };
      } catch (error) {
        if (isOldHub(error) || vaultCode(error)) return { ok: true };
        throw error;
      }
    }
    case "vaults":
      return { ok: true, result: await vaultList() };
    case "folders":
      if (input.vault !== undefined && !validId(input.vault)) return failure("invalid_request", "Folders need a vault.");
      return { ok: true, result: await folders(input.vault) };
    case "lookup": {
      const { url, title, feedUrls, vault, tabId } = input;
      if (typeof url !== "string" || isRestrictedTabUrl(url) || (title !== undefined && !validText(title, 512)) ||
          !Array.isArray(feedUrls) || feedUrls.some((feed) => typeof feed !== "string") ||
          (vault !== undefined && !validId(vault))) {
        return failure("invalid_request", "Lookup needs a page address and feed addresses.");
      }
      try {
        const field = await vaultField(vault);
        const { payload } = await useBridge(() => lookupPage({ url, title, feedUrls: feedUrls.slice(0, MAX_LOOKUP_FEEDS), ...field }));
        // A locked vault says only that it is locked.
        if ((payload as { locked?: boolean }).locked) return { ok: true };
        if (payload.clip && Number.isSafeInteger(tabId) && vault !== undefined) await showSaved(Number(tabId), await vaultName(vault));
        return { ok: true, result: payload };
      } catch (error) {
        // An older app cannot look pages up, and a vault that is locked or not open may not: all mean "nothing known".
        if (isOldHub(error) || vaultCode(error)) return { ok: true };
        throw error;
      }
    }
    case "queue": {
      const clip = clipInput(msg, input);
      if ("error" in clip) return clip.error;
      const kept = await addWaiting({
        opId: clip.opId, title: clip.payload.title, vaultName: await vaultName(clip.payload.vault), at: Date.now(), payload: clip.payload,
      });
      return kept ? { ok: true, opId: clip.opId, result: await waitingClips() }
        : { ...failure("waiting_full", "No more pages can wait here. Open ClipCatcher, then save again."), opId: clip.opId };
    }
    case "waiting":
      return { ok: true, result: await waitingClips() };
    case "waiting.drop": {
      const id = input.opId;
      if (!validId(id)) return failure("invalid_request", "Which waiting page?");
      const removed = await navigator.locks.request("sending:" + id, { ifAvailable: true },
        lock => lock ? dropWaiting(id) : Promise.resolve(false));
      return removed ? { ok: true, result: await waitingClips() }
        : failure("sending", "Sending has started or the page is no longer waiting.");
    }
    case "flush":
      return { ok: true, result: await flush() };
    case "undo": {
      const { opId, vault } = input;
      if (!validId(opId) || !validId(vault)) return failure("invalid_request", "Undo needs an operation ID.");
      try {
        const field = await vaultField(vault);
        const { payload } = await useBridge(() => undoClip(opId, field));
        if (payload.opId !== opId) return failure("invalid_response", "The undo reply is for another clip.");
        if (payload.state === "removed" || payload.state === "missing") await restoreDefault(vault, opId);
        return { ok: true, result: payload.state };
      } catch (error) {
        if (isOldHub(error)) return failure("unsupported", "Update the ClipCatcher app to use Undo.");
        throw error;
      }
    }
    case "open": {
      const { view, itemId, vault } = input;
      if ((view === "clip" ? !validText(itemId, 512) : (view !== undefined && view !== "feeds") || itemId !== undefined) ||
          (vault !== undefined && !validId(vault))) {
        return failure("invalid_request", "Open needs a known view.");
      }
      const target = view === "clip" ? { view: "clip" as const, itemId: String(itemId) }
        : view === "feeds" ? { view: "feeds" as const } : {};
      try {
        // Showing the app twice does no harm, so a lost answer is asked for once more.
        // The vault is named only for a clip or the feeds: just showing the app works with any vault open.
        const field = view === undefined ? {} : await vaultField(vault as string | undefined).catch(() => ({}));
        const { payload } = await useBridge(() => openApp(target, field)).catch((error) => {
          if (!isTransient(error)) throw error;
          return useBridge(() => openApp(target, field));
        });
        return { ok: true, result: payload.state };
      } catch (error) {
        const code = vaultCode(error);
        if (code === "vault_locked") return failure(code, "Unlock the vault in ClipCatcher to see this.");
        if (code) return failure(code, "ClipCatcher has another vault open. Open this vault in the app to see this.");
        return openFailure(error);
      }
    }
    case "operation.status":
      return validId(input.opId) ? recover(input.opId) : failure("invalid_request", "operation.status requires a valid opId");
    case "detect": {
      const tab = hasTab(input) && await matchingTab(input);
      const detection = tab && await detectFeeds(tab);
      // The clip window was opened on this page, so the icon may say what it found.
      if (detection && detection.ok) await showFeeds(tab.id!, detection.feeds.length);
      return detection && detection.ok
        ? { ok: true, result: detection.feeds } : failure("restricted_tab", RESTRICTED_PAGE_MESSAGE);
    }
    case "preview": {
      if (!hasMode(input)) return failure("invalid_request", "Preview needs a tab and a valid clip mode.");
      const capture = await captureFromTab(input);
      return capture.ok ? { ok: true, result: capture } : failure(capture.reason, captureErrors[capture.reason]);
    }
    case "clip": {
      const clip = clipInput(msg, input);
      return "error" in clip ? clip.error : dispatch({ kind: "clip", ...clip }, replay);
    }
    case "subscribe":
      if (!validId(msg.opId) || !hasTab(input) || typeof input.feedUrl !== "string" ||
          (input.vault !== undefined && !validId(input.vault))) {
        return failure("invalid_request", "Subscribe needs an operation ID, tab and feed URL.");
      }
      if ((input.title !== undefined && !validText(input.title, 256)) ||
          (input.category !== undefined && !validText(input.category, 256))) {
        return failure("invalid_request", "Use up to 256 characters for the feed title and category.");
      }
      return dispatch({ kind: "subscribe", opId: msg.opId,
        payload: { tabId: input.tabId, url: input.url, feedUrl: input.feedUrl,
          title: input.title as string | undefined, category: input.category as string | undefined,
          ...(input.vault === undefined ? {} : { vault: input.vault as string }) } }, replay);
    default:
      return failure("invalid_response", "unknown message kind");
  }
}

chrome.runtime.onMessage.addListener((message: unknown, sender, sendResponse: (reply: WorkerReply) => void) => {
  // A page's feed count is its own path: one number in, nothing out.
  if (isFeedCount(message, sender)) {
    void onCount(message, sender);
    return false;
  }
  if (!isOwnSender(sender) && !isOwnSettings(sender, message)) {
    sendResponse(failure("invalid_response", "rejected message from untrusted sender"));
    return false;
  }
  const kind = (message as { kind?: string } | undefined)?.kind ?? "";
  handleMessage(message).catch(toWorkerReply).then(async (reply) => {
    // "Not running" is shown only now, after something tried to reach the app.
    if (TALKS_TO_APP.has(kind) && !reply.ok && unreachable.has(reply.error?.kind ?? "")) await showApp("off");
    sendResponse(reply);
  });
  return true;
});

// The feed number: follow the browser when the owner takes the permission away there.
chrome.permissions?.onRemoved?.addListener(() => void syncFeedBadge());
chrome.runtime.onInstalled?.addListener(() => void Promise.allSettled([syncFeedBadge(), dropPathKeys()]));
chrome.runtime.onStartup?.addListener(() => void syncFeedBadge());
// A page that changes its address without loading is counted again: the
// browser reports that like a load, but the page's own script does not run a
// second time. Counting once more after a real load does no harm. The address
// is only reported for pages the owner allowed, so this is silent otherwise.
chrome.tabs?.onUpdated?.addListener((tabId, change) => {
  if (change.url === undefined && change.status !== "complete") return;
  void readSettings().then(({ detect }) => detect ? recount(tabId) : undefined);
});

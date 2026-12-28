/**
 * What the extension remembers.
 * local: the default and recent folders of each vault, by vault id. No page
 * data and no vault path.
 * session (in memory, gone when the browser closes): unsaved drafts and clips
 * that wait for the app.
 */
import type { CaptureMode } from "./capture.js";

export interface VaultMemory {
  /** Clips-relative default folder. Empty means the Clips folder itself. */
  folder: string;
  recents: string[];
  /** The last confirmed save, so Undo can put the default back. */
  save?: { opId: string; previous: string; changed: boolean };
}

export interface Draft {
  title?: string;
  author?: string;
  published?: string;
  tags: string;
  category: string;
  /** The vault chosen for this page, when it is not the one the settings give. */
  vault?: string;
  /** The Markdown as the owner changed it, for the capture made at `capturedAt`. */
  markdown?: string;
  folder?: string;
  /** The folder does not exist yet. Saving creates it. */
  newFolder?: boolean;
  once: boolean;
  mode?: CaptureMode;
  at: number;
}

const MAX_VAULTS = 20;
const MAX_RECENTS = 6;
const MAX_DRAFTS = 20;
const DRAFT = "draft:";

type Vaults = Record<string, VaultMemory>;

async function vaults(): Promise<Vaults> {
  const { vaults } = await chrome.storage.local.get("vaults");
  return vaults && typeof vaults === "object" ? vaults as Vaults : {};
}

export async function readVault(vault: string): Promise<VaultMemory> {
  const all = await vaults();
  const found = Object.hasOwn(all, vault) ? all[vault] : undefined;
  return {
    folder: typeof found?.folder === "string" ? found.folder : "",
    recents: Array.isArray(found?.recents) ? found.recents.filter((path) => typeof path === "string") : [],
    ...(found?.save ? { save: found.save } : {}),
  };
}

async function writeVault(vault: string, memory: VaultMemory): Promise<void> {
  const others = Object.entries(await vaults()).filter(([key]) => key !== vault);
  await chrome.storage.local.set({
    vaults: Object.fromEntries([...others.slice(1 - MAX_VAULTS), [vault, memory]]),
  });
}

export async function rememberSave(vault: string, opId: string, folder: string, once: boolean): Promise<void> {
  return navigator.locks.request("vaults", async () => {
    const memory = await readVault(vault);
    if (memory.save?.opId === opId) return;
    await writeVault(vault, {
      folder: once ? memory.folder : folder,
      recents: [folder, ...memory.recents.filter((path) => path !== folder)].slice(0, MAX_RECENTS),
      save: { opId, previous: memory.folder, changed: !once && folder !== memory.folder },
    });
  });
}

export async function restoreDefault(vault: string, opId: string): Promise<void> {
  return navigator.locks.request("vaults", async () => {
    const memory = await readVault(vault);
    if (memory.save?.opId !== opId || !memory.save.changed) return;
    await writeVault(vault, { ...memory, folder: memory.save.previous, save: { ...memory.save, changed: false } });
  });
}

export async function readDraft(url: string): Promise<Draft | undefined> {
  return (await chrome.storage.session.get(DRAFT + url))[DRAFT + url] as Draft | undefined;
}

export async function writeDraft(url: string, draft: Omit<Draft, "at">): Promise<void> {
  return navigator.locks.request("drafts", async () => {
    await chrome.storage.session.set({ [DRAFT + url]: { ...draft, at: Date.now() } });
    const all = Object.entries(await chrome.storage.session.get(null)).filter(([key]) => key.startsWith(DRAFT));
    const old = all.sort(([, a], [, b]) => (b as Draft).at - (a as Draft).at).slice(MAX_DRAFTS).map(([key]) => key);
    if (old.length > 0) await chrome.storage.session.remove(old);
  });
}

export async function dropDraft(url: string): Promise<void> {
  return navigator.locks.request("drafts", async () => {
    await chrome.storage.session.remove(DRAFT + url);
  });
}

/** Earlier versions kept folders under the vault's path. Those entries cannot be matched to an id and go. */
export async function dropPathKeys(): Promise<void> {
  return navigator.locks.request("vaults", async () => {
    const all = await vaults();
    const kept = Object.entries(all).filter(([key]) => !/[\\/:]/.test(key));
    if (kept.length !== Object.keys(all).length) await chrome.storage.local.set({ vaults: Object.fromEntries(kept) });
  });
}

/**
 * Clips that wait for the app. They stay in the browser's memory only, so
 * closing the browser loses them; the clip window says so.
 */
export interface Waiting<T> {
  opId: string;
  title: string;
  vaultName: string;
  at: number;
  payload: T;
}

export const MAX_WAITING = 5;
const MAX_WAITING_CHARS = 3_000_000;

export async function readWaiting<T>(): Promise<Waiting<T>[]> {
  const { waiting } = await chrome.storage.session.get("waiting");
  return Array.isArray(waiting) ? waiting as Waiting<T>[] : [];
}

/** False when there is no room: the clip is not kept. */
export async function addWaiting<T extends { markdown: string }>(entry: Waiting<T>): Promise<boolean> {
  return navigator.locks.request("waiting", async () => {
    const all = await readWaiting<T>();
    if (all.some(({ opId }) => opId === entry.opId)) return true;
    const size = [...all, entry].reduce((sum, { payload }) => sum + payload.markdown.length, 0);
    if (all.length >= MAX_WAITING || size > MAX_WAITING_CHARS) return false;
    await chrome.storage.session.set({ waiting: [...all, entry] });
    return true;
  });
}

export async function dropWaiting(opId: string): Promise<boolean> {
  return navigator.locks.request("waiting", async () => {
    const all = await readWaiting();
    if (!all.some(entry => entry.opId === opId)) return false;
    await chrome.storage.session.set({ waiting: all.filter((entry) => entry.opId !== opId) });
    return true;
  });
}

import type { Session } from "./contract/vaults";

let current: Session | null = null;
let epoch = 0;
/**
 * What a reset is told. null: the session ended (locked, another vault, closed), everything of it goes.
 * Otherwise only protected folders locked while the vault stayed open: the answer says what went with them,
 * and the rest of the window is to come back as it was.
 */
export interface Gone {
  /** This folder is one that locked, or lies in one. */ folder(path: string): boolean;
  /** This folder is itself a protected folder that locked, not one below it. */ root(path: string): boolean;
  /** This clip lies in a folder that locked. */ clip(id: string): boolean;
  /** This text (a key under which something is kept) names a folder that locked. */ names(text: string): boolean;
}
type Reset = (gone: Gone | null) => void;
const resets = new Set<Reset>();
type Listener = (session: Session, changed: boolean) => void;
const listeners = new Set<Listener>();

export const getSession = () => current;
export const sessionEpoch = () => epoch;
export const openVaultId = () => current?.state === "open" ? current.vault?.id ?? null : null;

export function subscribeSession(fn: Listener) {
  listeners.add(fn);
  return () => { listeners.delete(fn); };
}

export function onReset(fn: Reset) {
  resets.add(fn);
  return () => { resets.delete(fn); };
}

/**
 * Module-level caches belong to one window session. With `carry`, the entries it says yes to stay when only
 * a protected folder locked: places in lists, lengths, sizes. Nothing that holds clip text may be carried.
 */
export function sessionMap<K, V>(carry?: (key: K, value: V, gone: Gone) => boolean) {
  const map = new Map<K, V>();
  onReset((gone) => {
    if (!gone || !carry) { map.clear(); return; }
    for (const [key, value] of [...map]) if (!carry(key, value, gone)) map.delete(key);
  });
  return map;
}

/* ---------- protected folders that are open ---------- */
// Which folders are protected and open, and which clips the window has seen in them. Paths and ids only,
// in memory only: it is how the window knows what to take off the screen when such a folder locks, and
// what must never be written where it outlives the folder's key (the kept tabs).
const openFolders = new Set<string>();
const sealedClips = new Map<string, string>();
// A previously ordinary clip can be in a background tab when its folder is protected.
const locations = sessionMap<string, string>((_, path, gone) => !gone.folder(path));
let leaving: string[] | undefined;
const within = (path: string, root: string) => path === root || path.startsWith(root + "/");
/** The protected folders of the tree that are open now, by path. */
export function noteOpenFolders(paths: string[]) {
  const added = paths.some(path => !openFolders.has(path));
  openFolders.clear();
  for (const path of paths) openFolders.add(path);
  if (added) for (const [id, path] of locations) if (sealedRoot(path)) sealedClips.set(id, path);
}
export function noteLocation(id: string, folder: string, sealed = !!sealedRoot(folder)) {
  locations.set(id, folder);
  if (sealed) sealedClips.set(id, folder);
  else sealedClips.delete(id);
}
export const locationOf = (id: string) => locations.get(id);
export function repath(from: string, to: string) {
  for (const [id, path] of locations) {
    if (within(path, from)) noteLocation(id, to + path.slice(from.length), sealedClips.has(id));
  }
}
/** The open protected folder this path is or lies in, or null. */
export function sealedRoot(path: string | null | undefined): string | null {
  if (!path) return null;
  for (const root of openFolders) if (within(path, root)) return root;
  return null;
}
/** The window itself asked to lock these folders: the reset that follows takes only them. undefined takes it back. */
export function announceLock(paths: string[] | undefined) { leaving = paths; }
const startsAt = (text: string, at: number) => at === 0 || ':"\n\u0000,['.includes(text[at - 1]!);
const endsAt = (text: string, at: number) => at === text.length || ':"\n\u0000,]/'.includes(text[at]!);
function mentions(text: string, root: string): boolean {
  for (let at = text.indexOf(root); at >= 0; at = text.indexOf(root, at + 1)) if (startsAt(text, at) && endsAt(text, at + root.length)) return true;
  return false;
}
function goneFor(roots: string[] | null): Gone {
  // Without names (the app locked them by itself): every protected folder is taken as locked.
  const paths = roots ?? [...new Set([...openFolders, ...sealedClips.values()])];
  const folder = (path: string) => paths.some(root => within(path, root));
  return {
    folder,
    root: (path) => roots ? roots.includes(path) : openFolders.has(path),
    clip: (id) => { const held = sealedClips.get(id); return held !== undefined && (!roots || folder(held)); },
    names: (text) => paths.some((root) => mentions(text, root)),
  };
}
/** Everything in an open protected folder, as if all of them had locked: for what is written to stay. */
export const sealedNow = (): Gone => goneFor(null);

/** Invalidate outstanding work and empty stores before publishing the new session. */
export function acceptSession(next: Session) {
  const old = current;
  if (old && next.generation < old.generation) return;
  current = next;
  const changed = !old || next.generation !== old.generation || next.state !== old.state || next.vault?.id !== old.vault?.id;
  if (changed) {
    epoch++;
    // The same vault, still open, with a higher generation: protected folders locked and nothing else ended.
    const soft = !!(leaving || openFolders.size || sealedClips.size) && !!old && old.state === "open" && next.state === "open" && !!old.vault && old.vault.id === next.vault?.id;
    const gone = soft ? goneFor(leaving ?? null) : null;
    leaving = undefined;
    for (const reset of [...resets]) reset(gone);
    if (!gone) { openFolders.clear(); sealedClips.clear(); }
    else {
      for (const id of sealedClips.keys()) if (gone.clip(id)) sealedClips.delete(id);
      for (const root of [...openFolders]) if (gone.folder(root)) openFolders.delete(root);
    }
  }
  for (const listener of [...listeners]) listener(next, changed);
}

/**
 * What the app answers when it is asked for the session (`session_get`), as opposed to what it says by
 * itself. While a closing runs the answer is "switching", whatever the closing is (a lock, a switch, a
 * quit) and however it ends: held up, it leaves the session as it was. So that answer is no news for a
 * window that shows a session: it keeps what it shows, and hears the outcome from the app or asks again.
 * Only a window that knows nothing yet, or is itself between two vaults, takes it. True when taken.
 */
export function acceptAnswer(answer: Session) {
  if (answer.state === "switching" && current && current.state !== "switching") return false;
  acceptSession(answer);
  return true;
}

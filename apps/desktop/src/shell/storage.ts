// The one place where the frame keeps what it must remember: open tabs and sizes per vault, and a few
// things for the whole app. Tab captions can include feed names and search terms.
export interface ShellStore {
  /** `scope` is a vault's id, or APP for what belongs to no vault. Resolves to null when nothing was kept. */
  read(scope: string, key: string): Promise<unknown>;
  write(scope: string, key: string, value: unknown): Promise<void>;
  remove(scope: string): Promise<void>;
}
export const APP = "app";
const name = (scope: string, key: string) => `cf.shell/${encodeURIComponent(scope)}/${key}`;

/** Kept in the web view's own storage, on this computer, in the app's profile folder. */
export const localStore: ShellStore = {
  async read(scope, key) {
    try { const text = localStorage.getItem(name(scope, key)); return text === null ? null : JSON.parse(text) as unknown; } catch { return null; }
  },
  async write(scope, key, value) {
    const omit = key === "layout" ? (field: string, item: unknown) =>
      ["title", "tag", "search"].includes(field) ? undefined : field === "q" ? "" : item : undefined;
    try { localStorage.setItem(name(scope, key), JSON.stringify(value, omit)); } catch { /* a full or closed storage only costs the memory of the layout */ }
  },
  async remove(scope) {
    try { for (const key of Object.keys(localStorage)) if (key.startsWith(name(scope, ""))) localStorage.removeItem(key); } catch { /* nothing to forget */ }
  },
};
export function memoryStore(seed: Record<string, unknown> = {}): ShellStore & { data: Map<string, unknown> } {
  const data = new Map<string, unknown>(Object.entries(seed));
  return { data,
    async read(scope, key) { const value = data.get(name(scope, key)); return value === undefined ? null : JSON.parse(JSON.stringify(value)) as unknown; },
    async write(scope, key, value) { data.set(name(scope, key), JSON.parse(JSON.stringify(value))); },
    async remove(scope) { for (const key of [...data.keys()]) if (key.startsWith(name(scope, ""))) data.delete(key); } };
}
let store: ShellStore = localStore;
/** The vaults part puts its own store here: views/vaults/layoutStore.ts keeps a vault's layout in the vault's database. */
export function setShellStore(next: ShellStore) { store = next; }
export const shellStore = () => store;

/**
 * Collects quick changes and writes the last one. One write at a time: a newer value waits for the write
 * that is on its way, so the store never ends with the older of two layouts. `flush` writes at once and
 * answers when the store has everything that was given, also what a running write still carries; a
 * closing window is told "done" only then.
 */
export function saver(write: (value: unknown) => Promise<void> | void, wait = 400) {
  let timer: ReturnType<typeof setTimeout> | undefined, pending: { value: unknown } | null = null, running: Promise<void> | null = null;
  /** Writes what waits, and what comes to wait meanwhile. A failed write is the store's business. */
  const pump = (): Promise<void> => {
    if (running) return running;
    if (!pending) return Promise.resolve();
    const { value } = pending;
    pending = null;
    // The write starts at once (a closing window gives no second turn); only its end is waited for.
    let started: Promise<void> | void;
    try { started = write(value); } catch { started = undefined; }
    running = Promise.resolve(started).then(() => {}, () => {}).then(() => { running = null; return pump(); });
    return running;
  };
  const flush = (): Promise<void> => { clearTimeout(timer); timer = undefined; return pump(); };
  return { save(value: unknown) { pending = { value }; clearTimeout(timer); timer = setTimeout(() => void flush(), wait); }, flush, cancel() { clearTimeout(timer); pending = null; } };
}

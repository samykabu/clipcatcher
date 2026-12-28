// What the reader's pages share: the session, the feeds of the open vault, and the news that something
// changed. Everything here is dropped when the vault locks or another one opens, so no title or feed name
// of a vault outlives its session in this window.
import { expired, startSession } from "../../api/client.ts";
import { getSession, onReset, openVaultId, sessionEpoch, subscribeSession } from "../../api/session.ts";
export { getSession, onReset, openVaultId };
import { useEffect, useState, useSyncExternalStore } from "react";
import { app, categories as categoriesApi, feeds as feedsApi, folders as foldersApi, listen, settings as settingsApi, toCommandError, views as viewsApi } from "../../api/index.ts";
import type { AppSettings, ArticleGroupBy, ArticleLayout, Category, ChangeKind, CommandError, Feed, FeedCounts, FolderTree, SavedView, Session, VaultSettings } from "../../api/index.ts";

type Listener = () => void;
function store<T>(first: T) {
  let value = first;
  const listeners = new Set<Listener>();
  return {
    get: () => value,
    set(next: T) { if (next !== value) { value = next; listeners.forEach((fn) => fn()); } },
    subscribe(fn: Listener) { listeners.add(fn); return () => { listeners.delete(fn); }; },
  };
}

/* ---------- the session ---------- */
const changes = new Set<(kinds: ReadonlySet<ChangeKind>) => void>();
let started = false;

/** Runs when lists inside the open vault changed. */
export function onChange(fn: (kinds: ReadonlySet<ChangeKind>) => void): () => void { changes.add(fn); return () => { changes.delete(fn); }; }

/** Starts listening to the hub. Safe to call more than once. */
export function startData() {
  if (started) return;
  started = true;
  startSession();
  const reload = () => { lib.set(emptyLib); if (openVaultId()) void loadLib(); };
  onReset(reload);
  reload();
  void listen("vault-data-changed", (event) => {
    const now = getSession();
    if (!now || now.state !== "open" || now.vault?.id !== event.vaultId || event.generation < now.generation) return;
    const kinds = new Set(event.kinds);
    if (["feeds", "categories", "folders", "settings", "views"].some((kind) => kinds.has(kind as ChangeKind))) void loadLib(kinds);
    changes.forEach((fn) => fn(kinds));
  });
  void listen("feeds-counts", (event) => { if (openVaultId() === event.vaultId) lib.set({ ...lib.get(), counts: event.counts }); });
  void listen("app-settings-changed", () => void app.appSettingsGet().then((next) => lib.set({ ...lib.get(), app: next }), () => {}));
}
export function useSession(): Session | null {
  useEffect(startData, []);
  return useSyncExternalStore(subscribeSession, getSession, getSession);
}
export function useVaultId(): string | null {
  const session = useSession();
  return session?.state === "open" ? session.vault?.id ?? null : null;
}

/* ---------- feeds, categories, counts and settings of the open vault ---------- */
export interface Lib {
  vaultId: string | null;
  feeds: Feed[] | null; categories: Category[] | null; counts: FeedCounts | null; folders: FolderTree | null;
  settings: VaultSettings | null; app: AppSettings | null; view: SavedView | null; error: CommandError | null;
}
const emptyLib: Lib = { vaultId: null, feeds: null, categories: null, counts: null, folders: null, settings: null, app: null, view: null, error: null };
const lib = store<Lib>(emptyLib);

async function loadLib(kinds?: ReadonlySet<ChangeKind>) {
  const vaultId = openVaultId();
  if (!vaultId) return;
  const epoch = sessionEpoch();
  const want = (...names: ChangeKind[]) => !kinds || names.some((name) => kinds.has(name));
  const input = { vaultId };
  const keep = <K extends keyof Lib>(key: K, load: Promise<Lib[K]>) => load.then((value) => { if (sessionEpoch() === epoch) lib.set({ ...lib.get(), vaultId, [key]: value, error: null }); },
    (reason: unknown) => { if (reason !== expired && sessionEpoch() === epoch && lib.get()[key] === null) lib.set({ ...lib.get(), vaultId, error: toCommandError(reason) }); });
  await Promise.all([
    want("feeds", "articles") && keep("feeds", feedsApi.feedsList(input)),
    want("feeds", "articles") && keep("counts", feedsApi.feedsCounts(input)),
    want("categories", "feeds") && keep("categories", categoriesApi.categoriesList(input)),
    want("folders") && keep("folders", foldersApi.foldersTree(input)),
    want("settings") && keep("settings", settingsApi.vaultSettingsGet(input)),
    want("views") && keep("view", viewsApi.viewsList({ vaultId, kind: "articles" }).then((all) => all[0] ?? null)),
    !kinds && keep("app", app.appSettingsGet()),
  ]);
}
export const reloadLib = () => loadLib();
export const getLib = () => lib.get();
export function patchLib(patch: Partial<Lib>) { lib.set({ ...lib.get(), ...patch }); }
export function useLib(): Lib {
  useEffect(startData, []);
  return useSyncExternalStore(lib.subscribe, lib.get, lib.get);
}

/* ---------- how articles are shown: kept in the vault's first view of articles ---------- */
export interface Look { layout: ArticleLayout; sort: "new" | "old"; group: ArticleGroupBy }
export const LAYOUTS: readonly { id: ArticleLayout; label: string; icon: "list" | "expanded" | "column" | "cards" | "magazine" }[] = [
  { id: "list", label: "List", icon: "list" }, { id: "expanded", label: "Expanded", icon: "expanded" }, { id: "column", label: "Column", icon: "column" },
  { id: "card", label: "Card", icon: "cards" }, { id: "magazine", label: "Magazine", icon: "magazine" }];
const isLayout = (value: unknown): value is ArticleLayout => LAYOUTS.some((layout) => layout.id === value);
export function lookOf(state: Lib): Look {
  const view = state.view;
  const layout = view && isLayout(view.layout) ? view.layout : state.settings?.articleLayout ?? "card";
  return { layout, sort: view?.sort === "old" ? "old" : "new", group: view?.group === "source" ? "feed" : view?.group === "date" ? "date" : "none" };
}
/** Changes the look at once and writes it to the vault; a failed write is put back by the next reload. */
export async function setLook(change: Partial<Look>): Promise<void> {
  const state = lib.get(), vaultId = openVaultId();
  if (!vaultId) return;
  const next = { ...lookOf(state), ...change };
  const group = next.group === "feed" ? "source" : next.group;
  const base: Omit<SavedView, "id" | "order"> = state.view ?? { kind: "articles", name: "All articles", layout: next.layout, status: "unread", sort: next.sort, group, flag: null, tag: null, hide: [], pictures: true } as never;
  const draft = { ...base, layout: next.layout, sort: next.sort, group } as SavedView;
  if (state.view) lib.set({ ...state, view: draft });
  const saved = await viewsApi.viewSave({ vaultId, view: draft });
  if (openVaultId() === vaultId) lib.set({ ...lib.get(), view: saved });
}

/** Draws again when one of the kinds changed in the open vault. */
export function useChanged(kinds: readonly ChangeKind[]): number {
  const [version, setVersion] = useState(0);
  const key = kinds.join();
  useEffect(() => onChange((got) => { if (key.split(",").some((kind) => got.has(kind as ChangeKind))) setVersion((n) => n + 1); }), [key]);
  return version;
}

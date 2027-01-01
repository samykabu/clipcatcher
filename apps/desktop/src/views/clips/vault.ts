// What Home, the clip library and the canvas share: the open vault, "this changed, ask again",
// loading with its three states, and the few settings and lists every screen needs.
// Nothing here holds clip text. On lock or a vault switch everything loaded is dropped.
import { startSession } from "../../api/client.ts";
import { acceptAnswer, acceptSession, getSession, onReset, openVaultId, subscribeSession } from "../../api/session.ts";
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { app, canvas, categories, clips, folders, isCommandError, listen, settings, toCommandError, vaults } from "../../api/index";
import type { AppSettings, CanvasSummary, Category, ChangeKind, CommandError, FolderTree, Session, TagCount, VaultSettings } from "../../api/index";

/* ---------- a tiny store ---------- */
function store<T>(first: T) {
  let value = first;
  const listeners = new Set<() => void>();
  return {
    get: () => value,
    set(next: T) { if (next !== value) { value = next; listeners.forEach((fn) => fn()); } },
    subscribe(fn: () => void) { listeners.add(fn); return () => { listeners.delete(fn); }; },
  };
}
function useStore<T>(s: { get: () => T; subscribe: (fn: () => void) => () => void }): T {
  return useSyncExternalStore(s.subscribe, s.get, s.get);
}

/* ---------- the session ---------- */
const KINDS: ChangeKind[] = ["clips", "folders", "tags", "views", "canvases", "categories", "feeds", "articles", "settings", "home"];
const sessionProblem = store<CommandError | null>(null);
const versions = store<Record<ChangeKind, number>>(Object.fromEntries(KINDS.map((kind) => [kind, 0])) as Record<ChangeKind, number>);
const appSettings = store<AppSettings | null>(null);
const vaultSettings = store<{ vaultId: string; value: VaultSettings } | null>(null);
const categoryList = store<{ vaultId: string; list: Category[] } | null>(null);

let started = false;
let waiting = new Set<ChangeKind>();
let timer: ReturnType<typeof setTimeout> | undefined;

/** Say that lists of these kinds are out of date. Many calls close together count once. */
export function touch(...kinds: ChangeKind[]) {
  kinds.forEach((kind) => waiting.add(kind));
  timer ??= setTimeout(() => {
    timer = undefined;
    const next = { ...versions.get() };
    waiting.forEach((kind) => { next[kind] += 1; });
    waiting = new Set();
    versions.set(next);
  }, 40);
}

onReset(() => {
  vaultSettings.set(null);
  categoryList.set(null);
  clearTimeout(timer);
  timer = undefined;
  waiting.clear();
  touch(...KINDS);
});
export function refreshSession() {
  return vaults.sessionGet().then(acceptAnswer, (error: unknown) => sessionProblem.set(toCommandError(error)));
}
function start() {
  if (started) return;
  started = true;
  startSession();
  subscribeSession(() => sessionProblem.set(null));
  void app.appSettingsGet().then((value) => appSettings.set(value), () => {});
  const quiet = () => {};
  listen("vault-data-changed", (change) => {
    const now = getSession();
    if (!now?.vault || change.vaultId !== now.vault.id || change.generation < now.generation) return;
    if (change.kinds.includes("settings")) vaultSettings.set(null);
    if (change.kinds.includes("categories")) categoryList.set(null);
    touch(...change.kinds);
  }).catch(quiet);
  window.addEventListener("focus", lookForFolders);
  listen("app-settings-changed", () => { void app.appSettingsGet().then((value) => appSettings.set(value), quiet); }).catch(quiet);
}

export interface Vault {
  /** The session as the hub gave it. null until the first answer. */
  session: Session | null;
  /** The id to send with every call. null unless the vault is open: then nothing may be asked or shown. */
  vaultId: string | null;
  name: string;
  locked: boolean;
  readOnly: boolean;
  /** Why there is no open vault, when it is not simply locked. */
  problem: CommandError | null;
}
export function useVault(): Vault {
  start();
  const session = useSyncExternalStore(subscribeSession, getSession, getSession);
  const problem = useStore(sessionProblem);
  const open = session?.state === "open" && session.vault ? session.vault : null;
  return { session, vaultId: open?.id ?? null, name: session?.vault?.name ?? "", locked: session?.state === "locked", readOnly: !!open?.readOnly,
    problem: problem ?? session?.problem ?? null };
}
/** The open vault's id for code outside components (commands, menus). null unless a vault is open. */
export function currentVault(): string | null {
  start();
  return openVaultId();
}
/** A number that rises when something of these kinds changed. Put it in the dependencies of a load. */
export function useVersion(...kinds: ChangeKind[]): number {
  const all = useStore(versions);
  return kinds.reduce((sum, kind) => sum + all[kind], 0);
}

/* ---------- loading ---------- */
export interface Loaded<T> { data: T | null; error: CommandError | null; loading: boolean; reload: () => void }
/**
 * Loads something of the open vault and loads it again when `deps` change. What was shown stays while
 * the next answer is on its way, so lists do not blink; it is dropped when the vault closes.
 */
export function useLoad<T>(load: (vaultId: string) => Promise<T>, deps: readonly unknown[]): Loaded<T> {
  const { vaultId } = useVault();
  const [state, setState] = useState<{ vaultId: string | null; data: T | null; error: CommandError | null; loading: boolean }>({ vaultId, data: null, error: null, loading: !!vaultId });
  const [again, setAgain] = useState(0);
  const fn = useRef(load);
  fn.current = load;
  useEffect(() => {
    if (!vaultId) { setState({ vaultId: null, data: null, error: null, loading: false }); return; }
    let current = true;
    setState((prior) => prior.vaultId === vaultId ? { ...prior, loading: true } : { vaultId, data: null, error: null, loading: true });
    fn.current(vaultId).then((data) => { if (current) setState({ vaultId, data, error: null, loading: false }); }, (reason: unknown) => {
      if (!current) return;
      const error = toCommandError(reason);
      if (error.code === "vault_locked" || error.code === "vault_changed") void refreshSession();
      setState((prior) => ({ vaultId, data: error.code === "vault_locked" || error.code === "vault_changed" ? null : prior.data, error, loading: false }));
    });
    return () => { current = false; };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [vaultId, again, ...deps]);
  const reload = useCallback(() => setAgain((n) => n + 1), []);
  return state.vaultId === vaultId ? { data: state.data, error: state.error, loading: state.loading, reload } : { data: null, error: null, loading: !!vaultId, reload };
}

/* ---------- lists several screens ask for ---------- */
// One answer per vault and version serves every screen that asks, so a change costs one call, not five.
function shared<T>(load: (vaultId: string) => Promise<T>) {
  let key = "", answer: Promise<T> | null = null;
  onReset(() => { key = ""; answer = null; });
  return (vaultId: string, version: number) => {
    const wanted = vaultId + ":" + version;
    if (key !== wanted || !answer) { key = wanted; const mine = answer = load(vaultId); mine.catch(() => { if (answer === mine) answer = null; }); }
    return answer;
  };
}
let knownFolders: { vaultId: string; paths: string } | null = null;
onReset(() => { knownFolders = null; });
const pathsOf = (tree: FolderTree) => tree.folders.map((folder) => folder.path).join("\n");
const treeOf = shared((vaultId) => folders.foldersTree({ vaultId }).then((tree) => {
  if (openVaultId() === vaultId) knownFolders = { vaultId, paths: pathsOf(tree) };
  return tree;
}));
/** Folders made, renamed or removed in Explorer or by a sync send no event: looked for when the person comes back. */
function lookForFolders() {
  const known = knownFolders;
  if (!known || openVaultId() !== known.vaultId) return;
  folders.foldersTree({ vaultId: known.vaultId }).then((tree) => {
    if (knownFolders === known && pathsOf(tree) !== known.paths) touch("folders");
  }, () => {});
}
const tagsOf = shared((vaultId) => clips.tagsList({ vaultId }));
const canvasesOf = shared((vaultId) => canvas.canvasesList({ vaultId }));
/** Every folder with its counts, the default folder and the recent ones. */
export function useTree(): Loaded<FolderTree> {
  const version = useVersion("folders", "clips", "settings");
  return useLoad((vaultId) => treeOf(vaultId, version), [version]);
}
export function useTags(): TagCount[] {
  const version = useVersion("tags", "clips");
  return useLoad((vaultId) => tagsOf(vaultId, version), [version]).data ?? noTags;
}
export function useCanvases(): CanvasSummary[] {
  const version = useVersion("canvases");
  return useLoad((vaultId) => canvasesOf(vaultId, version), [version]).data ?? noCanvases;
}
const noTags: TagCount[] = [], noCanvases: CanvasSummary[] = [];

/* ---------- settings ---------- */
const fallback: AppSettings = { theme: "system", pictures: true, openAtStartup: false, propertiesDefault: "left", editorStartsIn: "visual", slashMenu: true, catalogDailyCheck: false, setupDone: true, contentProtection: false, updateCheck: true, arrivalNotices: true };
export const appSettingsNow = (): AppSettings => { start(); return appSettings.get() ?? fallback; };
export function useAppSettings(): [AppSettings, (change: Partial<AppSettings>) => void] {
  start();
  const value = useStore(appSettings) ?? fallback;
  return [value, (change) => {
    appSettings.set({ ...value, ...change });
    void app.appSettingsSet({ change }).then((next) => appSettings.set(next), () => appSettings.set(value));
  }];
}
export function useVaultSettings(): VaultSettings | null {
  const { vaultId } = useVault();
  const kept = useStore(vaultSettings);
  useEffect(() => {
    if (!vaultId || kept?.vaultId === vaultId) return;
    let current = true;
    void settings.vaultSettingsGet({ vaultId }).then((value) => { if (current) vaultSettings.set({ vaultId, value }); }, () => {});
    return () => { current = false; };
  }, [vaultId, kept]);
  return kept && kept.vaultId === vaultId ? kept.value : null;
}

/* ---------- categories ---------- */
const TONES = ["eng", "des", "res", "ar"] as const;
export interface Categories { list: Category[]; name: (id: string | null) => string; /** The colour class of the kit: cat-eng, cat-des, cat-res, cat-ar, cat-none. */ tone: (id: string | null) => string }
export function useCategories(): Categories {
  const { vaultId } = useVault();
  const kept = useStore(categoryList);
  useEffect(() => {
    if (!vaultId || kept?.vaultId === vaultId) return;
    let current = true;
    void categories.categoriesList({ vaultId }).then((list) => { if (current) categoryList.set({ vaultId, list }); }, () => {});
    return () => { current = false; };
  }, [vaultId, kept]);
  const list = kept && kept.vaultId === vaultId ? kept.list : none;
  // The same object until the list changes, so what depends on it need not draw again.
  return useMemo(() => ({ list, name: (id: string | null) => list.find((item) => item.id === id)?.name ?? (id ? "Category" : "No category yet"),
    tone: (id: string | null) => { const at = list.findIndex((item) => item.id === id); return at < 0 ? "none" : TONES[at % TONES.length]!; } }), [list]);
}
const none: Category[] = [];

/** The words to show for anything a command threw, and whether it only means "locked". */
export const lockedError = (error: unknown) => isCommandError(error) && (error.code === "vault_locked" || error.code === "vault_changed");

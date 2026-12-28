// What an AI key reaches: the plain logic of the key form and of the line each key gets in the list. No browser.
import type {
  AgentAct, AgentFolderMode, AgentFolders, AgentKey, AgentScopeInput, AgentFolderProtection,
} from "../../api/contract/settings";

/** What the form holds for one vault of the key. */
export interface VaultChoice {
  mode: AgentFolderMode;
  memory: boolean;
  /** Folders ticked in the open vault. A folder inside a ticked one is not listed again. */
  ticked: string[];
  /** Folders already chosen in a vault that is not open, where they cannot be shown. */
  chosen: number;
}
export type Choices = Record<string, VaultChoice>;

/** Least access first: a vault starts with nothing ticked. */
export const NOTHING: VaultChoice = { mode: "only", memory: false, ticked: [], chosen: 0 };

export interface FolderRow {
  path: string;
  /** The part of the path below the row above it in the tree. */
  name: string;
  depth: number;
  protection: AgentFolderProtection;
  /** Listed folders around this one, nearest last. */
  parents: string[];
}

const within = (path: string, parent: string) => path.startsWith(parent + "/");

/** The folders as an indented list: parents before their children, each level by name. */
export function folderRows(items: AgentFolders["items"]): FolderRow[] {
  const all = items.map(item => item.path);
  const rows = items.map((item): FolderRow => {
    const parents = all.filter(other => within(item.path, other)).sort((a, b) => a.length - b.length);
    const parent = parents.at(-1);
    return { path: item.path, name: parent ? item.path.slice(parent.length + 1) : item.path, depth: parents.length, protection: item.protection, parents };
  });
  const parts = (row: FolderRow) => [...row.parents, row.path].map((path, i, list) => i ? path.slice(list[i - 1]!.length + 1) : path);
  return rows.sort((a, b) => {
    const x = parts(a), y = parts(b);
    for (let i = 0; i < Math.min(x.length, y.length); i++) {
      const order = x[i]!.localeCompare(y[i]!);
      if (order) return order;
    }
    return x.length - y.length;
  });
}

/**
 * The ticked folder that already includes this one, if any. A protected folder is only included by a protected
 * folder around it: a normal folder never brings a protected one with it.
 */
export function coveredBy(rows: FolderRow[], ticked: string[], row: FolderRow): string | null {
  for (const parent of row.parents) {
    if (!ticked.includes(parent)) continue;
    const around = rows.find(other => other.path === parent);
    if (row.protection === "normal" || (around && around.protection !== "normal")) return parent;
  }
  return null;
}

/** Ticked folders without the ones another ticked folder includes, and without folders that are not listed. */
export function tidy(rows: FolderRow[], ticked: string[]): string[] {
  const listed = rows.filter(row => ticked.includes(row.path));
  return listed.filter(row => !coveredBy(rows, ticked, row)).map(row => row.path);
}

export function tick(rows: FolderRow[], ticked: string[], path: string, on: boolean): string[] {
  return tidy(rows, on ? [...ticked, path] : ticked.filter(other => other !== path));
}

/** What the form starts with: the stored state of each vault of the key. Folders that left the key start unticked. */
export function choicesOf(key: AgentKey | undefined, folders: AgentFolders | null): Choices {
  const rows = folders ? folderRows(folders.items) : [];
  const out: Choices = {};
  for (const scope of key?.scopes ?? []) {
    const open = !!folders && folders.vaultId === scope.vaultId && !!scope.folders;
    out[scope.vaultId] = {
      mode: scope.mode, memory: scope.memory, chosen: scope.chosen,
      ticked: open ? tidy(rows, scope.folders!.filter(folder => !folder.left).map(folder => folder.path)) : [],
    };
  }
  return out;
}

/** After the folders were read again: a tick stays only on a folder that is still there and still as it was shown. */
export function keepTicks(ticked: string[], before: AgentFolders | null, now: AgentFolders | null): string[] {
  if (!before || !now || before.vaultId !== now.vaultId) return [];
  const same = ticked.filter(path => {
    const was = before.items.find(item => item.path === path), is = now.items.find(item => item.path === path);
    return !!was && !!is && was.protection === is.protection;
  });
  return tidy(folderRows(now.items), same);
}

/** One scope per vault of the key, as `agent_key_add` and `agent_key_change` take them. Folders are named only in the open vault. */
export function scopeInputs(vaults: string[], choices: Choices, folders: AgentFolders | null): AgentScopeInput[] {
  return vaults.map((vaultId): AgentScopeInput => {
    const choice = choices[vaultId] ?? NOTHING;
    if (!folders || folders.vaultId !== vaultId) return { vaultId, mode: choice.mode, memory: choice.memory };
    const named = choice.mode === "only" ? tidy(folderRows(folders.items), choice.ticked) : [];
    return {
      vaultId, mode: choice.mode, memory: choice.memory, memoryProtection: folders.memory,
      folders: named.map(path => ({ path, protection: folders.items.find(item => item.path === path)!.protection })),
    };
  });
}

const CLIP_ACTS: AgentAct[] = ["read_clips", "search", "save_clips"];
export const worksOnClips = (acts: AgentAct[]) => acts.some(act => CLIP_ACTS.includes(act));

/** True when the key would reach no folder and no Memory in every one of its vaults. */
export function reachesNothing(vaults: string[], choices: Choices, folders: AgentFolders | null): boolean {
  return vaults.every(vaultId => {
    const choice = choices[vaultId] ?? NOTHING;
    const count = folders?.vaultId === vaultId ? choice.ticked.length : choice.chosen;
    return choice.mode === "only" && !choice.memory && !count;
  });
}

const ACT_WORDS: [AgentAct, string][] = [["read_clips", "read"], ["search", "search"], ["save_clips", "save"], ["manage_feeds", "manage feeds"]];

/** "a", "a and b", "a, b and c". */
export function listed(words: string[]): string {
  return words.length < 2 ? words.join("") : words.slice(0, -1).join(", ") + " and " + words.at(-1);
}

/** "Read and search", "Read, search and save". */
export function actsPhrase(acts: AgentAct[]): string {
  const text = listed(ACT_WORDS.filter(([act]) => acts.includes(act)).map(([, word]) => word));
  return text.charAt(0).toUpperCase() + text.slice(1);
}

/** What the line of a key says about the open vault. */
export interface Reach {
  /** "Read and search". */
  acts: string;
  /** all: all folders. only: `names`, `more` and `memory`. none: no folder and no Memory. feeds: the key only manages feeds. */
  kind: "all" | "only" | "none" | "feeds";
  /** The first folders the key reaches or would reach when unlocked. */
  names: string[];
  /** How many more there are. */
  more: number;
  memory: boolean;
  /** Chosen protected folders that are locked now. */
  locked: string[];
  /** Folders that were protected after they were chosen. */
  left: string[];
}

export function reachOf(key: AgentKey, folders: AgentFolders | null): Reach {
  const acts = actsPhrase(key.acts);
  const scope = folders ? key.scopes.find(item => item.vaultId === folders.vaultId && key.vaults.includes(item.vaultId)) : undefined;
  const chosen = scope?.folders ?? [];
  const names = scope?.mode === "only" ? chosen.filter(folder => !folder.left).map(folder => folder.path) : [];
  const memory = !!scope?.memory;
  const locked = scope?.mode === "only" ? chosen.filter(folder => !folder.left && folder.protection === "locked").map(folder => folder.path) : [];
  if (memory && folders?.memory === "locked") locked.push("Memory");
  const left = scope?.mode === "only" ? chosen.filter(folder => folder.left).map(folder => folder.path) : [];
  const kind = !worksOnClips(key.acts) ? "feeds" : scope?.mode === "all" ? "all" : names.length || memory ? "only" : "none";
  const shown = names.length > 3 ? names.slice(0, 2) : names;
  return { acts, kind, names: shown, more: names.length - shown.length, memory: memory && kind === "only", locked, left };
}

/** The line of a key as plain text, as the list shows it. */
export function reachText(reach: Reach, vault: string): string {
  if (reach.kind === "feeds") return reach.acts;
  if (reach.kind === "none") return (reach.acts.toLowerCase().includes("manage feeds") ? "Manage feeds. " : "") + "Reaches no folders in " + vault;
  if (reach.kind === "all") return reach.acts + " in all folders";
  let where = reach.names.join(", ");
  if (reach.more) where += " and " + reach.more + " more";
  if (reach.memory) where += !where ? "Memory" : reach.more ? ", and Memory" : " and Memory";
  return reach.acts + " in " + where;
}

/** "Private is locked, so not reachable now", "A and B are protected now, so they left this key." */
export function reachNotes(reach: Reach): string {
  const notes: string[] = [];
  if (reach.locked.length) notes.push(listed(reach.locked) + (reach.locked.length > 1 ? " are" : " is") + " locked, so not reachable now");
  if (reach.left.length) notes.push(listed(reach.left) + (reach.left.length > 1 ? " are protected now, so they left this key." : " is protected now, so it left this key."));
  return notes.join(". ");
}

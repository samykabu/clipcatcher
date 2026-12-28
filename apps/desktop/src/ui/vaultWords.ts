// What a vault's state looks like and how it is said, in one place: the vault list, the vault button, the
// status bar, the cards over it, the end message and the title of the file work window all read from here.
// Pure: no React and no window, so the words are tested on their own (test/vault-words.test.mjs).
import type { IconName } from "./icons";

/** As much of a vault as the state needs (a VaultSummary fits). */
export interface VaultLike {
  encryption: "none" | "partial" | "full";
  encryptedPercent?: number | null;
  locked?: boolean;
  missing?: boolean;
  readOnly?: boolean;
}
/** The four states of the design, and the folder that cannot be found. */
export type VaultKind = "open" | "locked" | "partial" | "plain" | "missing";
export interface VaultLook {
  kind: VaultKind;
  /** The shape: a shield, a padlock, a folder, a warning sign. Never the colour alone. */
  icon: IconName;
  /** "Encrypted, open now": a line under the name. */
  words: string;
  /** "encrypted": after the name in the status bar. */
  brief: string;
}

/** Whole numbers as the rest of the window writes them: 4,800. */
export const num = (n: number): string => Math.round(n).toLocaleString("en");
const pct = (n: number | null | undefined): number => Math.max(0, Math.min(100, Math.round(n ?? 0)));

/**
 * The state of a vault. A missing folder comes first: nothing else is known of it. A partly encrypted
 * vault says so even while it is locked, because some of its files can still be read by anyone.
 * Read-only is not a state of its own: it is added to the words, the symbol stays.
 */
export function vaultLook(v: VaultLike): VaultLook {
  if (v.missing) return { kind: "missing", icon: "warn", words: "Folder missing", brief: "folder missing" };
  const ro = v.readOnly ? ", read-only" : "";
  if (v.encryption === "partial") {
    const p = pct(v.encryptedPercent);
    return v.locked ? { kind: "partial", icon: "shield", words: `Partly encrypted (${p}%), locked${ro}`, brief: `partly encrypted (${p}%), locked${ro}` }
      : { kind: "partial", icon: "shield", words: `Partly encrypted, ${p}%${ro}`, brief: `partly encrypted, ${p}%${ro}` };
  }
  if (v.encryption === "full") return v.locked ? { kind: "locked", icon: "lock", words: "Encrypted, locked" + ro, brief: "locked" + ro }
    : { kind: "open", icon: "shield", words: "Encrypted, open now" + ro, brief: "encrypted" + ro };
  return { kind: "plain", icon: "folder", words: "Not encrypted" + ro, brief: "not encrypted" + ro };
}

/* ---------- file work: encrypt, decrypt, re-encrypt, export ---------- */
export type WorkKind = "encrypt" | "decrypt" | "rekey" | "export_plain";
export const WORK_KINDS: readonly string[] = ["encrypt", "decrypt", "rekey", "export_plain"];
export const isWork = (kind: string): kind is WorkKind => WORK_KINDS.includes(kind);
export interface WorkLike { kind: string; phase: string; done: number; total: number }

const DOING: Record<WorkKind, string> = { encrypt: "Encrypting", decrypt: "Removing encryption from", rekey: "Re-encrypting", export_plain: "Exporting" };
const NOW: Record<WorkKind, string> = { encrypt: "encrypting", decrypt: "removing encryption", rekey: "re-encrypting", export_plain: "exporting" };
const NOUN: Record<WorkKind, string> = { encrypt: "Encryption", decrypt: "Removing encryption", rekey: "Re-encryption", export_plain: "Export" };

export interface WorkWords {
  percent: number;
  paused: boolean;
  /** "Encrypting", "Removing encryption from": the vault's name follows. */
  doing: string;
  /** ", paused at 46%" or ", 46%": what follows the name in a title. */
  tail: string;
  /** "encrypting 46%", "paused at 46%": after the name in the status bar. */
  brief: string;
  /** "Encryption paused at 46%", "Encrypting, 46%": the line under the name in the vault list. */
  state: string;
  /** "2,208 of 4,800 files", with ", paused". */
  files: string;
  /** What closing the window or the app means for this work. */
  promise: string;
}

/**
 * How running or paused file work is said. A job that has not counted its files yet reads 0%.
 * 100% is kept for the end: work that still runs never reads as finished.
 */
export function workWords(job: WorkLike): WorkWords {
  const kind: WorkKind = isWork(job.kind) ? job.kind : "encrypt";
  const paused = job.phase === "paused";
  const whole = job.total > 0 ? Math.floor(job.done * 100 / job.total) : 0;
  const percent = Math.max(0, Math.min(job.done >= job.total && job.total > 0 && job.phase === "done" ? 100 : 99, whole));
  return {
    percent, paused, doing: DOING[kind],
    tail: paused ? `, paused at ${percent}%` : `, ${percent}%`,
    brief: paused ? `paused at ${percent}%` : `${NOW[kind]} ${percent}%`,
    state: paused ? `${NOUN[kind]} paused at ${percent}%` : `${NOW[kind][0]!.toUpperCase()}${NOW[kind].slice(1)}, ${percent}%`,
    files: `${num(job.done)} of ${num(job.total)} ${job.total === 1 ? "file" : "files"}${paused ? ", paused" : ""}`,
    // Every kind is written down file by file and goes on after a restart, once the vault is open again.
    // Paused work stays paused, also after a restart.
    promise: paused ? "Paused. Nothing more is changed until you choose Resume, also after a restart."
      : "You can close this window or the app. Work continues where it stopped.",
  };
}
/**
 * A name inside a line of plain text (a title, a label for screen readers), where <bdi> cannot be used:
 * the marks keep an Arabic name from reordering the words around it.
 */
export const isolate = (name: string): string => `\u2068${name}\u2069`;
/** One line for a title or a screen reader: "Encrypting SKA, paused at 46%". */
export const workTitle = (job: WorkLike, name: string): string => { const w = workWords(job); return `${w.doing} ${isolate(name)}${w.tail}`; };

/* ---------- the end of file work ---------- */
export interface ResultLike { kind: string; converted: number; skipped: number; attention: number; failed: number; folder?: string | null; recoveryKey?: string | null }
export interface ResultWords {
  /** What follows the vault's name: "is now encrypted". */
  done: string;
  /** "4,797 files done, 3 need you". */
  counts: string;
  /** Files the person should look at: those that failed, and those left as they are that could be theirs. */
  needYou: number;
  /** Of those, the ones that can be tried again: only files that failed. */
  retry: number;
  /** One sentence on what the files that were left mean. Empty when nothing was left. */
  left: string;
  /** Files left as they are on purpose (notes of other programs). Empty when there are none. */
  others: string;
  /** "Try the 3 files again". Empty when no file can be tried again. */
  again: string;
}
const DONE: Record<WorkKind, string> = { encrypt: "is now encrypted", decrypt: "is no longer encrypted", rekey: "is encrypted with a new key", export_plain: "was exported" };
const INCOMPLETE: Record<WorkKind, string> = { encrypt: "was only partly encrypted", decrypt: "still has encrypted files", rekey: "still has files using the old key", export_plain: "was not fully exported" };
const LEFT: Record<WorkKind, [one: string, many: string]> = {
  encrypt: ["was not encrypted and is still readable by anyone", "were not encrypted and are still readable by anyone"],
  decrypt: ["was not changed and is still encrypted", "were not changed and are still encrypted"],
  rekey: ["was not changed and still opens with the old key", "were not changed and still open with the old key"],
  export_plain: ["was not copied and is missing from the export", "were not copied and are missing from the export"],
};
const SMALL = ["Zero", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine"];
/** A count at the start of a sentence: "Three files", "12 files". */
const starts = (n: number): string => `${SMALL[n] ?? num(n)} ${n === 1 ? "file" : "files"}`;

/** What the end message says: what was done, and plainly what was left. */
export function resultWords(result: ResultLike): ResultWords {
  const kind: WorkKind = isWork(result.kind) ? result.kind : "encrypt";
  const needYou = Math.max(0, result.attention) + Math.max(0, result.failed), retry = Math.max(0, result.failed);
  const others = Math.max(0, result.skipped - result.attention);
  const done = `${num(result.converted)} ${result.converted === 1 ? "file" : "files"} done`;
  return {
    done: retry ? INCOMPLETE[kind] : DONE[kind], needYou, retry,
    counts: needYou ? `${done}, ${num(needYou)} ${needYou === 1 ? "needs" : "need"} you` : done,
    left: needYou ? `${starts(needYou)} ${LEFT[kind][needYou === 1 ? 0 : 1]}.` : "",
    others: !others ? "" : others === 1 ? "One note of another program was left as it is." : `${SMALL[others] ?? num(others)} notes of other programs were left as they are.`,
    again: !retry ? "" : retry === 1 ? "Try the file again" : `Try the ${num(retry)} files again`,
  };
}

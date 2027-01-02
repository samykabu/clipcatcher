// What the import from Obsidian says: numbers, reasons and the progress of the work.
import type { FolderTree } from "../../api/contract/clips";
import type { ImportReason, ObsidianImport, ObsidianVault, VaultSummary } from "../../api/contract/vaults";

export const num = (n: number) => n.toLocaleString("en");
export const many = (n: number, one: string, more: string) => `${num(n)} ${n === 1 ? one : more}`;

export const reasons: Record<ImportReason, string> = {
  online_only: "Only online. Download it in OneDrive, then retry.",
  not_text: "Not UTF-8 text.",
  in_use: "In use by another program.",
  too_large: "Larger than 64 MB, which is too large to encrypt.",
  too_long: "The path is too long. Shorten it, then retry.",
  link: "A link to another place. Never followed.",
  taken: "A different file with this name is already there.",
  gone: "No longer in the Obsidian vault.",
  name: "Its name cannot be read.",
  no_space: "The disk is full.",
  stopped: "Not tried again yet.",
  changed_during: "It was changed while it was copied.",
  unreadable: "It could not be read.",
};
export const problems: Record<NonNullable<ObsidianImport["problem"]>, string> = {
  source_gone: "The Obsidian vault cannot be found. Reconnect its drive, then continue.",
  no_space: "The disk is full. Free some space, then continue.",
  not_removed: "The unfinished copy could not be removed. Close programs that use the folder, then stop again.",
  not_open: "The vault was closed. Open it, then continue.",
  folder_locked: "The folder was locked. Unlock it, then continue.",
  folder_gone: "The folder of the import is not there any more. Put it back, then continue, or stop the import.",
  kept: "The Obsidian vault cannot be found, so the copied files cannot be told apart from yours and stay here. Reconnect its drive and stop again to remove them, or end the import and keep them.",
};
/** Why an import into a vault waits, when that vault was locked or left. */
export const closedWords = (v: Pick<VaultSummary, "name" | "encryption"> | undefined, open: boolean) => !v ? problems.not_open
  : open ? `The import stopped when ${v.name} was ${v.encryption === "none" ? "closed" : "locked"}. It is open again, so you can continue.`
    : `The import waits for ${v.name}. Open it, then continue.`;

// --- Into a folder of the open vault ---------------------------------------
export const leafOf = (path: string) => path.split("/").pop() ?? "";
export const parentOf = (path: string) => path.split("/").slice(0, -1).join("/");
/** "A/B" gives ["A", "A/B"]. */
export const parentsOf = (path: string) => path ? path.split("/").map((_, i, parts) => parts.slice(0, i + 1).join("/")) : [];
/** One of two folders is the other, or lies in it. Windows does not tell capitals apart. */
export function touches(a: string, b: string): boolean {
  const [x, y] = [a.toLowerCase(), b.toLowerCase()];
  return x === y || x.startsWith(y + "/") || y.startsWith(x + "/");
}
const device = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?$/i;
/** What is wrong with the name of a new folder, or null. */
export function nameProblem(name: string): string | null {
  const clean = name.trim();
  if (!clean) return "Give the folder a name.";
  if (/[<>:"/\\|?*\u0000-\u001f]/.test(clean)) return "A folder name cannot hold \\ / : * ? \" < > or |.";
  if (/^\.|\.$/.test(clean)) return "A folder name cannot start or end with a dot.";
  return device.test(clean) ? "Windows keeps this name for itself. Choose another one." : null;
}
export const joined = (parent: string, name: string) => parent ? `${parent}/${name.trim()}` : name.trim();
/** A folder of this name is there and has something in it. */
export function takenBy(tree: FolderTree, parent: string, name: string): boolean {
  const path = joined(parent, name).toLowerCase();
  return tree.folders.some((folder) => folder.path.toLowerCase().startsWith(path + "/")
    || folder.path.toLowerCase() === path && (folder.clips > 0 || !!folder.protection));
}
/** "Second brain 2", or the next number that no folder has. */
export function freeName(tree: FolderTree, parent: string, name: string): string {
  const has = new Set(tree.folders.map((folder) => folder.path.toLowerCase()));
  let n = 2;
  while (has.has(joined(parent, `${name.trim()} ${n}`).toLowerCase())) n++;
  return `${name.trim()} ${n}`;
}
/** The folder with its own passphrase that `path` lies in. */
export const sealedBy = (tree: FolderTree, path: string) => parentsOf(path).find((at) => tree.folders.some((folder) => folder.path === at && folder.protection));
/** Why the open vault cannot take an import now, or null. */
export function blockedWords(v: VaultSummary, decrypting = false): string | null {
  if (v.readOnly) return `Not possible: ${v.name} is read-only.`;
  if (v.encryption === "partial") return `Not possible now: ${v.name} is still being ${decrypting ? "decrypted" : "encrypted"}. Try again when that is finished.`;
  return null;
}

/** The line under the name of a vault that Obsidian knows. */
export function vaultLine(v: ObsidianVault, now = Date.now()): string {
  if (v.missing) return "The folder cannot be found. Reconnect its drive, or choose the folder where it is now.";
  const parts = v.notes === null ? [] : [many(v.notes, "note", "notes"), many(v.attachments ?? 0, "attachment", "attachments")];
  if (v.openNow) parts.push("Open in Obsidian now");
  else if (v.lastOpenedAt) {
    const at = new Date(v.lastOpenedAt * 1000), day = (time: number) => new Date(time).toDateString();
    parts.push("Last opened " + (day(now) === at.toDateString() ? "today" : day(now - 86_400_000) === at.toDateString() ? "yesterday"
      : at.toLocaleDateString("en", { day: "numeric", month: "long", year: "numeric" })));
  }
  return parts.join(" · ");
}

export const percent = (s: ObsidianImport) => s.total ? Math.floor(100 * s.done / s.total) : 0;
/** One line for the status bar, or null when there is nothing to come back to. */
export function brief(s: ObsidianImport): string | null {
  switch (s.phase) {
    case "copying": return `Importing ${s.name}, ${percent(s)}%`;
    case "paused": return `Import paused, ${percent(s)}%`;
    case "stopping": return "Removing the unfinished copy";
    case "interrupted": return `Import of ${s.name} is not finished`;
    case "done": return s.missedCount ? `${many(s.missedCount, "file", "files")} not imported` : null;
  }
}
/** "1,284 notes and 212 attachments imported, encrypted." */
export function summary(s: ObsidianImport): string {
  return `${many(s.notes, "note", "notes")} and ${many(s.attachments, "attachment", "attachments")} imported${s.encrypted ? ", encrypted" : ""}.`;
}
export function missedTitle(s: ObsidianImport): string {
  const notes = s.missed.length === s.missedCount && s.missed.every((file) => file.note);
  return `${many(s.missedCount, notes ? "note was" : "file was", notes ? "notes were" : "files were")} not copied`;
}

/** A name without the characters that Windows refuses. */
export const cleanName = (name: string) => name.replace(/[<>:"/\\|?*\u0000-\u001f]/g, " ").replace(/\s+/g, " ").trim().replace(/[. ]+$/, "");
/** The folder a vault of this name gets. */
export function folderFor(saveIn: string, name: string): string {
  const clean = cleanName(name);
  const sep = saveIn.includes("\\") || /^[a-z]:/i.test(saveIn) ? "\\" : "/";
  return saveIn.replace(/[\\/]+$/, "") + sep + (/^(?:con|prn|aux|nul|com\d|lpt\d)$/i.test(clean) ? clean + " vault" : clean || "Vault");
}
/** "D:" on Windows, else "this disk". */
export const drive = (path: string) => /^[a-z]:/i.exec(path)?.[0].toUpperCase() ?? "this disk";

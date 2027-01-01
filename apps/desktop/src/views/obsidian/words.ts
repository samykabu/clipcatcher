// What the import from Obsidian says: numbers, reasons and the progress of the work.
import type { ImportReason, ObsidianImport, ObsidianVault } from "../../api/contract/vaults";

export const num = (n: number) => n.toLocaleString("en");
export const many = (n: number, one: string, more: string) => `${num(n)} ${n === 1 ? one : more}`;

export const reasons: Record<ImportReason, string> = {
  online_only: "Only online. Download it in OneDrive, then retry.",
  not_text: "Not UTF-8 text.",
  in_use: "In use by another program.",
  too_large: "Larger than 64 MB, which is too large to encrypt.",
  too_long: "The path is too long. Shorten it, then retry.",
  link: "A link to another place. Never followed.",
  taken: "A different file with this name is already in the new vault.",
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
};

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

/** The folder a vault of this name gets. Characters that Windows refuses in a name are left out. */
export function folderFor(saveIn: string, name: string): string {
  const clean = name.replace(/[<>:"/\\|?*\u0000-\u001f]/g, " ").replace(/\s+/g, " ").trim().replace(/[. ]+$/, "");
  const sep = saveIn.includes("\\") || /^[a-z]:/i.test(saveIn) ? "\\" : "/";
  return saveIn.replace(/[\\/]+$/, "") + sep + (/^(?:con|prn|aux|nul|com\d|lpt\d)$/i.test(clean) ? clean + " vault" : clean || "Vault");
}
/** "D:" on Windows, else "this disk". */
export const drive = (path: string) => /^[a-z]:/i.exec(path)?.[0].toUpperCase() ?? "this disk";

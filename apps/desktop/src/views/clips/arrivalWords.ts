// How notes that are being encrypted are said. No React, no backend: tested in test/arrival-words.test.mjs.
import type { ArrivalReason, FolderArrivals } from "../../api/contract/clips";
import { count, leaf } from "./words.ts";

/** "Trips/Budget 2027.md" is the note "Budget 2027". */
export const noteName = (path: string): string => leaf(path).replace(/\.md$/i, "");

/** Follows the name of the note that waits. */
export function heldWhy(reason: ArrivalReason | null): string {
  switch (reason) {
    case "in_use": return "is open in another program. It is encrypted as soon as you close it.";
    case "online_only": return "is only online. Download it, and it is encrypted.";
    case "needs_unlock": return "is encrypted when you unlock the folder.";
    case "too_long": return "has a path that is too long. Give it a shorter name or move it.";
    default: return "could not be read. ClipCatcher tries again every minute.";
  }
}

export interface ArrivalWords { title: string; text: string; /** For the status bar. */ brief: string; percent: number }
export function arrivalWords(event: FolderArrivals): ArrivalWords {
  const folder = leaf(event.path), percent = event.total ? Math.min(99, Math.floor(event.done * 100 / event.total)) : 0;
  if (event.phase === "working") return { percent, title: event.locked ? `Encrypting ${count(event.total, "new note")}` : `Encrypting ${count(event.total, "note")} in ${folder}`,
    text: `${event.done.toLocaleString("en")} of ${event.total.toLocaleString("en")} done. You can keep working.`, brief: `Encrypting ${folder}, ${percent}%` };
  if (event.phase === "held") {
    const first = event.items.find((item) => item.state === "held");
    return { percent, title: event.done ? `${event.done.toLocaleString("en")} of ${count(event.total, "note")} encrypted` : `${count(event.held, "note")} in ${folder} ${event.held === 1 ? "is" : "are"} not encrypted yet`,
      text: first ? `${noteName(first.path)} ${heldWhy(first.reason)}` : "ClipCatcher keeps trying.", brief: `${count(event.held, "note")} waiting in ${folder}` };
  }
  return { percent: 100, title: `${count(event.done, "note")} encrypted`, text: event.locked ? `${folder} is protected and still locked.` : `${folder} is fully protected.`, brief: "" };
}

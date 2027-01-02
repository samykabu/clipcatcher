// The import that runs, for every view that has to know of it. It loads no window, so the actions on
// folders can ask it.
import { useSyncExternalStore } from "react";
import type { ObsidianImport } from "../../api/index";
import { toast } from "../../ui/index";
import { leafOf, touches } from "./words.ts";

interface Store { open: null | "new" | "work"; work: ObsidianImport | null }
let store: Store = { open: null, work: null };
const listeners = new Set<() => void>();
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
export const now = () => store;
export const set = (patch: Partial<Store>) => { store = { ...store, ...patch }; listeners.forEach((fn) => fn()); };
export const useStore = () => useSyncExternalStore(subscribe, now, now);

export const active = (work: ObsidianImport | null) => !!work && (work.phase !== "done");
/** Opens the import that runs, or a new one. */
export function showObsidian() { set({ open: active(store.work) ? "work" : "new" }); }

/** True, with a message, when files still go into this folder, one above it or one below it: it stays where it is until then. */
export function folderHeld(vaultId: string, path: string): boolean {
  const { work } = store;
  if (!work?.into || !active(work) || work.vaultId !== vaultId || !touches(work.into, path)) return false;
  toast(<>Files are being imported into <b dir="auto">{leafOf(work.into)}</b>. Move it when the import is finished.</>, { bad: true, action: ["Show the import", () => set({ open: "work" })] });
  return true;
}

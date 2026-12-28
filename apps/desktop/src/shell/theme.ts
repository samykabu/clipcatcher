// Light, dark, or what Windows uses. The choice is kept so the first paint already matches.
import { useSyncExternalStore } from "react";

export type ThemeChoice = "system" | "light" | "dark";
const listeners = new Set<() => void>();
let choice: ThemeChoice = "system";
const query = () => typeof window !== "undefined" && window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)") : null;
const effective = (): "light" | "dark" => choice === "system" ? query()?.matches ? "dark" : "light" : choice;
function paint() { if (typeof document !== "undefined") document.documentElement.dataset.theme = effective(); }

export function setTheme(next: ThemeChoice) {
  choice = next;
  paint();
  try { localStorage.setItem("theme", next); } catch { /* only a hint for the next start */ }
  listeners.forEach((fn) => fn());
}
/** Call before the first render. */
export function startTheme() {
  try { const kept = localStorage.getItem("theme"); if (kept === "light" || kept === "dark" || kept === "system") choice = kept; } catch { /* the default is fine */ }
  paint();
  query()?.addEventListener("change", () => { if (choice === "system") { paint(); listeners.forEach((fn) => fn()); } });
}
export const themeChoice = () => choice;
export const subscribeTheme = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
/** The theme on screen now: "light" or "dark". */
export const useTheme = () => useSyncExternalStore(subscribeTheme, effective, effective);
let keeper: ((next: "light" | "dark") => void) | null = null;
/** Where a choice made in the frame (the ribbon's button, the palette) is kept beyond this window: the app's settings. */
export function setThemeKeeper(keep: ((next: "light" | "dark") => void) | null) { keeper = keep; }
/** The ribbon's button: go to the other of light and dark. */
export const flipTheme = () => { const next = effective() === "dark" ? "light" : "dark"; setTheme(next); keeper?.(next); };

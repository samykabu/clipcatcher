// Commands and their keyboard shortcuts, in one list. The palette and the shortcuts page read it;
// pages add keys that only work while they are in front with useKeys (see context.tsx).
import type { IconName } from "../ui/icons";

export interface Command {
  /** "tabs.close": the part's name, a dot, the action. */ id: string; title: string;
  /** Heading in the shortcuts list. */ group?: string;
  /** "Ctrl+Shift+F", "Alt+ArrowLeft", "/" or several. Plain keys never fire while typing. */ keys?: string | string[];
  run: () => void; /** Leave the command out, and its keys free, when this is false. */ when?: () => boolean;
  /** Not listed in the palette. */ hidden?: boolean;
  /** Shown beside the title in the palette. A name of the icon set. */ icon?: IconName;
}

const commands = new Map<string, Command>();
const overrides = new Map<string, string[]>();
const listeners = new Set<() => void>();
let list: Command[] = [];
const changed = () => { list = [...commands.values()]; listeners.forEach((fn) => fn()); };

export function registerCommand(command: Command): () => void {
  commands.set(command.id, command);
  changed();
  return () => { if (commands.get(command.id) === command) { commands.delete(command.id); changed(); } };
}
export const listCommands = () => list;
export const subscribeCommands = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
export function runCommand(id: string): boolean {
  const command = commands.get(id);
  if (!command || command.when?.() === false) return false;
  command.run();
  return true;
}
/** The keys of a command, after the owner's changes. */
export function keysOf(command: Command): string[] {
  return overrides.get(command.id) ?? (command.keys === undefined ? [] : Array.isArray(command.keys) ? command.keys : [command.keys]).map(canonical);
}
/** Give a command other keys, or none with []. null returns to the built-in ones. */
export function setKeys(id: string, keys: string[] | null) {
  if (keys === null) overrides.delete(id); else overrides.set(id, keys.map(canonical));
  changed();
}
export const keyOverrides = (): Record<string, string[]> => Object.fromEntries(overrides);
export function loadKeyOverrides(raw: unknown) {
  overrides.clear();
  if (typeof raw === "object" && raw !== null) for (const [id, keys] of Object.entries(raw)) {
    if (Array.isArray(keys) && keys.every((key) => typeof key === "string")) overrides.set(id, keys.map(canonical));
  }
  changed();
}
/** Commands that share a shortcut: [keys, ids]. An empty list is what we want. */
export function conflicts(): [string, string[]][] {
  const by = new Map<string, string[]>();
  for (const command of list) for (const keys of keysOf(command)) by.set(keys, [...by.get(keys) ?? [], command.id]);
  return [...by].filter(([, ids]) => ids.length > 1);
}

const names: Record<string, string> = { " ": "Space", arrowleft: "ArrowLeft", arrowright: "ArrowRight", arrowup: "ArrowUp", arrowdown: "ArrowDown",
  escape: "Escape", esc: "Escape", enter: "Enter", tab: "Tab", delete: "Delete", backspace: "Backspace", home: "Home", end: "End", pageup: "PageUp", pagedown: "PageDown",
  "←": "ArrowLeft", "→": "ArrowRight", "↑": "ArrowUp", "↓": "ArrowDown", space: "Space" };
const keyName = (key: string) => names[key.toLowerCase()] ?? (key.length === 1 ? key.toUpperCase() : key[0]!.toUpperCase() + key.slice(1));
/** One spelling for a shortcut: modifiers in the order Ctrl, Alt, Shift, then the key. */
export function canonical(keys: string): string {
  const parts = keys === "+" ? ["+"] : keys.split("+").map((part) => part.trim()).filter(Boolean);
  if (keys.endsWith("++")) parts.push("+");
  const mods = new Set(parts.slice(0, -1).map((part) => part.toLowerCase()));
  const out = [];
  if (mods.has("ctrl") || mods.has("control") || mods.has("cmd") || mods.has("meta")) out.push("Ctrl");
  if (mods.has("alt")) out.push("Alt");
  if (mods.has("shift")) out.push("Shift");
  out.push(keyName(parts[parts.length - 1] ?? ""));
  return out.join("+");
}
interface KeyLike { key: string; ctrlKey: boolean; metaKey: boolean; altKey: boolean; shiftKey: boolean }
/** The shortcut a key press stands for, or "" for a bare modifier. */
export function fromEvent(event: KeyLike): string {
  if (["Control", "Shift", "Alt", "Meta"].includes(event.key)) return "";
  const out = [];
  if (event.ctrlKey || event.metaKey) out.push("Ctrl");
  if (event.altKey) out.push("Alt");
  // Shift is part of the shortcut for letters and named keys, not for signs it only helps to type ("?").
  const plain = event.key.length === 1 && !/[a-z0-9 ]/i.test(event.key);
  if (event.shiftKey && !(plain && !event.ctrlKey && !event.metaKey && !event.altKey)) out.push("Shift");
  out.push(keyName(event.key));
  return out.join("+");
}
/** Shown to people: "Alt+←" instead of "Alt+ArrowLeft". */
export const pretty = (keys: string) => keys.replace("ArrowLeft", "←").replace("ArrowRight", "→").replace("ArrowUp", "↑").replace("ArrowDown", "↓").replace("Escape", "Esc");
export const hasModifier = (keys: string) => /^(Ctrl|Alt)\+/.test(keys) || /^F\d+$/.test(keys.replace("Shift+", ""));
export function isTyping(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && (target.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(target.tagName));
}
/** The command a key press asks for, if any. */
export function commandFor(keys: string, typing: boolean): Command | undefined {
  if (!keys || typing && !hasModifier(keys)) return undefined;
  return list.find((command) => keysOf(command).includes(keys) && command.when?.() !== false);
}
export function resetCommands() { commands.clear(); overrides.clear(); changed(); }

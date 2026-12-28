/**
 * What the owner set on the settings page. Kept readable in this browser
 * profile: vault ids and names, rules by site, and choices for the clip window.
 * Never a vault path, and nothing from inside a vault.
 */
import type { CaptureMode } from "./capture.js";

export interface KnownVault {
  id: string;
  name: string;
  /** Whether the clip window offers it. */
  allowed: boolean;
  encrypted: boolean;
}

export interface SiteRule {
  /** "site.example" or "*.site.example", lower case. */
  site: string;
  vault: string;
}

export interface Settings {
  vaults: KnownVault[];
  defaultVault?: string;
  rules: SiteRule[];
  /** Start in the folder used last. Off: always the Clips folder. */
  lastFolder: boolean;
  props: "open" | "closed" | "left";
  /** How the properties were left, for `props: "left"`. */
  propsOpen: boolean;
  view: "rendered" | "markdown";
  what: CaptureMode;
  /** The owner turned on the number on the icon. True only with the browser permission. */
  detect: boolean;
  theme: "browser" | "light" | "dark";
}

export const MAX_RULES = 50;

export const DEFAULTS: Settings = {
  vaults: [], rules: [], lastFolder: true, props: "closed", propsOpen: false,
  view: "rendered", what: "article", detect: false, theme: "browser",
};

const oneOf = <T extends string>(value: unknown, all: readonly T[], fallback: T): T =>
  all.includes(value as T) ? value as T : fallback;
const text = (value: unknown, max: number): value is string =>
  typeof value === "string" && value.length > 0 && value.length <= max;

/** Stored data may be old or damaged: every field is checked. */
export function clean(raw: unknown): Settings {
  const from = raw && typeof raw === "object" ? raw as Record<string, unknown> : {};
  const vaults = (Array.isArray(from.vaults) ? from.vaults : [])
    .filter((vault): vault is KnownVault => text(vault?.id, 128) && text(vault?.name, 256))
    .map(({ id, name, allowed, encrypted }) => ({ id, name, allowed: allowed !== false, encrypted: encrypted === true }));
  const rules = (Array.isArray(from.rules) ? from.rules : [])
    .filter((rule): rule is SiteRule => text(rule?.site, 253) && text(rule?.vault, 128) && normalSite(rule.site) === rule.site)
    .slice(0, MAX_RULES);
  return {
    vaults,
    ...(text(from.defaultVault, 128) ? { defaultVault: from.defaultVault } : {}),
    rules,
    lastFolder: from.lastFolder !== false,
    props: oneOf(from.props, ["open", "closed", "left"], "closed"),
    propsOpen: from.propsOpen === true,
    view: oneOf(from.view, ["rendered", "markdown"], "rendered"),
    what: oneOf(from.what, ["article", "page", "selection"], "article"),
    detect: from.detect === true,
    theme: oneOf(from.theme, ["browser", "light", "dark"], "browser"),
  };
}

export async function readSettings(): Promise<Settings> {
  return clean((await chrome.storage.local.get("settings")).settings);
}

export async function writeSettings(change: Partial<Settings> | ((current: Settings) => Settings)): Promise<Settings> {
  return navigator.locks.request("settings", async () => {
    const current = await readSettings();
    const next = clean(typeof change === "function" ? change(current) : { ...current, ...change });
    await chrome.storage.local.set({ settings: next });
    return next;
  });
}

/** The site of a rule as it is stored, or undefined when it is not a site. */
export function normalSite(raw: string): string | undefined {
  let site = raw.trim().toLowerCase().replace(/^[a-z][a-z0-9+.-]*:\/\//, "").replace(/[/?#].*$/, "").replace(/:\d+$/, "");
  const wild = site.startsWith("*.");
  if (wild) site = site.slice(2);
  if (!site || /[*\s@:\\[\]]/.test(site)) return undefined;
  try {
    // The browser spells international names one way, so a rule matches what a tab reports.
    const { hostname } = new URL(`http://${site}`);
    const named = hostname.includes(".") || (hostname === "localhost" && !wild);
    if (!named || hostname.startsWith(".") || hostname.endsWith(".")) return undefined;
    return (wild ? "*." : "") + hostname;
  } catch {
    return undefined;
  }
}

/** The rule for a host. An exact site wins over a wildcard, and a longer wildcard over a shorter one. */
export function ruleFor(host: string, rules: SiteRule[]): SiteRule | undefined {
  const name = host.toLowerCase();
  let best: SiteRule | undefined, score = -1;
  for (const rule of rules) {
    const wild = rule.site.startsWith("*.");
    const site = wild ? rule.site.slice(2) : rule.site;
    const hit = name === site || (wild && name.endsWith(`.${site}`));
    const worth = hit ? site.length * 2 + (wild ? 0 : 1) : -1;
    if (worth > score) { best = rule; score = worth; }
  }
  return best;
}

export interface Choice {
  vault: KnownVault;
  /** Why this vault: a rule's site, or the default. */
  rule?: string;
}

/** The vault the clip window starts on for a page. */
export function vaultFor(url: string, settings: Settings): Choice | undefined {
  const offered = settings.vaults.filter(({ allowed }) => allowed);
  const all = offered.length > 0 ? offered : settings.vaults;
  let host = "";
  try { host = new URL(url).hostname; } catch { /* no host, no rule */ }
  const rule = ruleFor(host, settings.rules);
  const byRule = rule && all.find(({ id }) => id === rule.vault);
  if (rule && byRule) return { vault: byRule, rule: rule.site };
  const vault = all.find(({ id }) => id === settings.defaultVault) ?? all[0];
  return vault && { vault };
}

/**
 * Takes the app's list of vaults into the settings. Names follow the app;
 * choices stay; vaults the app no longer lists go, with their rules kept so a
 * vault that comes back is used again.
 */
export function mergeVaults(settings: Settings, listed: { id: string; name: string; encrypted: boolean }[]): Settings {
  const vaults = listed.map(({ id, name, encrypted }) => ({
    id, name, encrypted, allowed: settings.vaults.find((known) => known.id === id)?.allowed ?? true,
  }));
  if (vaults.length > 0 && !vaults.some(({ allowed }) => allowed)) vaults[0]!.allowed = true;
  const offered = vaults.filter(({ allowed }) => allowed);
  const defaultVault = offered.find(({ id }) => id === settings.defaultVault)?.id ?? offered[0]?.id;
  return { ...settings, vaults, ...(defaultVault ? { defaultVault } : {}) };
}

/** Light or dark for an extension page. The last answer is kept where it can be read at once. */
export function applyTheme(theme: Settings["theme"]): void {
  if (theme === "browser") document.documentElement.removeAttribute("data-theme");
  else document.documentElement.dataset.theme = theme;
  try { localStorage.setItem("theme", theme); } catch { /* a page without storage follows the browser */ }
}

export function applyStoredTheme(): void {
  try {
    const theme = localStorage.getItem("theme");
    if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
  } catch { /* follows the browser */ }
}

/**
 * What the toolbar icon tells. Nothing here asks the app: every look follows
 * something the clip window or a save has just learned.
 * For all tabs: the app is not running, or the default vault is locked.
 * For one tab: the page has feeds, or was saved. The browser forgets a tab's
 * mark by itself when the tab loads another page.
 */
export type AppLook = "ok" | "off" | "locked";

const PLAIN = { 16: "icons/icon-16.png", 32: "icons/icon-32.png" };
const LOOKS = {
  ok: PLAIN,
  off: { 16: "icons/off-16.png", 32: "icons/off-32.png" },
  locked: { 16: "icons/locked-16.png", 32: "icons/locked-32.png" },
};
const GREEN = "#0d6b52", GREY = "#5c6662", WHITE = "#ffffff";

export const PLAIN_TITLE = "ClipCatcher: clip this page";

/** A closed tab or a browser without the call must not stop a save. */
async function quiet(calls: (Promise<unknown> | void | undefined)[]): Promise<void> {
  await Promise.allSettled(calls);
}

export function appTitle(look: AppLook, vaultName?: string): string {
  return look === "off" ? "ClipCatcher: the app is not running"
    : look === "locked" ? `ClipCatcher: ${vaultName ?? "the vault"} is locked, clips wait` : PLAIN_TITLE;
}

export async function showApp(look: AppLook, vaultName?: string): Promise<void> {
  const action = chrome.action;
  if (!action) return;
  await quiet([
    action.setIcon({ path: LOOKS[look] }),
    action.setTitle({ title: appTitle(look, vaultName) }),
    action.setBadgeText({ text: look === "off" ? "!" : "" }),
    action.setBadgeBackgroundColor({ color: GREY }),
    action.setBadgeTextColor?.({ color: WHITE }),
  ]);
}

export function feedTitle(count: number): string {
  return `ClipCatcher: ${count} ${count === 1 ? "feed" : "feeds"} on this page`;
}

/** The number of feeds on one tab's page. None takes the tab's own mark away. */
export async function showFeeds(tabId: number, count: number): Promise<void> {
  const action = chrome.action;
  if (!action) return;
  if (count <= 0) return clearTab(tabId);
  await quiet([
    action.setBadgeText({ tabId, text: String(Math.min(99, count)) }),
    action.setBadgeBackgroundColor({ tabId, color: GREEN }),
    action.setBadgeTextColor?.({ tabId, color: WHITE }),
    action.setTitle({ tabId, title: feedTitle(count) }),
  ]);
}

export async function showSaved(tabId: number, vaultName: string): Promise<void> {
  const action = chrome.action;
  if (!action) return;
  await quiet([
    action.setBadgeText({ tabId, text: "✓" }),
    action.setBadgeBackgroundColor({ tabId, color: GREEN }),
    action.setBadgeTextColor?.({ tabId, color: WHITE }),
    action.setTitle({ tabId, title: `ClipCatcher: saved to ${vaultName}` }),
  ]);
}

/** Back to what all tabs show. */
export async function clearTab(tabId: number): Promise<void> {
  const action = chrome.action;
  if (!action) return;
  await quiet([
    action.setBadgeText({ tabId, text: null as unknown as string }),
    action.setTitle({ tabId, title: null as unknown as string }),
  ]);
}

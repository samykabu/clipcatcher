/**
 * The number on the icon when a page has a feed. Off until the owner turns it
 * on, because it needs the browser's permission to look at every page.
 */
import { clearTab, showFeeds } from "./icon.js";
import { readSettings, writeSettings } from "./settings.js";

export const ORIGINS = ["http://*/*", "https://*/*"];
const SCRIPT = "feed-count";
const FILE = "dist/feed-count.js";

export function allowed(): Promise<boolean> {
  return chrome.permissions.contains({ origins: ORIGINS });
}

/** Only a whole number from 0 to 99, from the top frame of a tab, from our own script. */
export function isFeedCount(message: unknown, sender: chrome.runtime.MessageSender): message is number {
  return typeof message === "number" && Number.isInteger(message) && message >= 0 && message <= 99 &&
    sender.id === chrome.runtime.id && sender.frameId === 0 && Number.isSafeInteger(sender.tab?.id) &&
    !sender.url?.startsWith(`chrome-extension://${chrome.runtime.id}/`);
}

async function registered(): Promise<boolean> {
  return (await chrome.scripting.getRegisteredContentScripts({ ids: [SCRIPT] })).length > 0;
}

async function register(): Promise<void> {
  if (await registered()) return;
  await chrome.scripting.registerContentScripts([{
    id: SCRIPT, js: [FILE], matches: ORIGINS, runAt: "document_idle", allFrames: false, persistAcrossSessions: true,
  }]);
}

async function unregister(): Promise<void> {
  if (await registered()) await chrome.scripting.unregisterContentScripts({ ids: [SCRIPT] });
}

/** Counts again in one tab, for pages that change address without loading. */
export async function recount(tabId: number): Promise<void> {
  try {
    await chrome.scripting.executeScript({ target: { tabId }, files: [FILE] });
  } catch {
    // A page the browser keeps extensions away from has no feeds to show.
    await clearTab(tabId);
  }
}

/** After the browser's question was answered with yes. Pages already open are counted too. */
export async function turnOn(): Promise<boolean> {
  if (!await allowed()) return false;
  await register();
  await writeSettings({ detect: true });
  const tabs = await chrome.tabs.query({});
  await Promise.allSettled(tabs.filter(({ id, url }) => id !== undefined && /^https?:/.test(url ?? ""))
    .map(({ id }) => chrome.scripting.executeScript({ target: { tabId: id! }, files: [FILE] })));
  return true;
}

/** Takes away the script, the permission and every number. */
export async function turnOff(): Promise<void> {
  await unregister();
  await writeSettings({ detect: false });
  const tabs = await chrome.tabs.query({});
  await Promise.allSettled(tabs.map(({ id }) => id === undefined ? undefined : clearTab(id)));
  try { await chrome.permissions.remove({ origins: ORIGINS }); } catch { /* already gone */ }
}

/** Makes the switch follow the browser: a permission removed there turns it off here. */
export async function sync(): Promise<void> {
  const [{ detect }, has] = await Promise.all([readSettings(), allowed()]);
  if (detect && has) await register();
  else if (detect || await registered()) await turnOff();
}

/** The worker's side: one number from a page becomes that tab's mark. */
export async function onCount(count: number, sender: chrome.runtime.MessageSender): Promise<void> {
  if (!(await readSettings()).detect) return;
  await showFeeds(sender.tab!.id!, count);
}

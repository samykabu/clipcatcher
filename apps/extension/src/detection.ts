export interface DetectedFeed {
  url: string;
  title?: string;
  format: "rss" | "atom";
}

type DetectionResult = { ok: true; feeds: DetectedFeed[] } | { ok: false };

export const RESTRICTED_PAGE_MESSAGE = "Can't run on this page.";

export function isRestrictedTabUrl(value: string | undefined): boolean {
  try {
    const url = new URL(value ?? "");
    return (url.protocol !== "http:" && url.protocol !== "https:") ||
      /\.pdf$/i.test(url.pathname) || url.hostname === "chromewebstore.google.com" ||
      (url.hostname === "chrome.google.com" && /^\/webstore(?:\/|$)/i.test(url.pathname));
  } catch {
    return true;
  }
}

export async function detectFeeds(tab: Pick<chrome.tabs.Tab, "id" | "url">): Promise<DetectionResult> {
  if (tab.id === undefined || !tab.url || isRestrictedTabUrl(tab.url)) return { ok: false };
  try {
    const [injection] = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      func: scanFeedDocument,
      args: [tab.url],
    });
    return injection?.result ?? { ok: false };
  } catch {
    return { ok: false };
  }
}

// executeScript serializes this function into the tab's isolated world.
export function scanFeedDocument(expectedUrl: string, page: Document = document): DetectionResult {
  if (page.URL !== expectedUrl || /^application\/(?:pdf|x-google-chrome-pdf)$/i.test(page.contentType) ||
      page.querySelector('embed[type="application/x-google-chrome-pdf" i]')) {
    return { ok: false };
  }

  function resolveHttp(href: string | null, base: string): URL | undefined {
    if (!href?.trim()) return undefined;
    try {
      const url = new URL(href, base);
      if (url.protocol === "http:" || url.protocol === "https:") return url;
    } catch {
      return undefined;
    }
  }

  let base = page.URL;
  for (const element of Array.from(page.querySelectorAll("base[href]"))) {
    const resolved = resolveHttp(element.getAttribute("href"), page.URL);
    if (resolved) {
      base = resolved.href;
      break;
    }
  }

  const alternates = new Map<string, DetectedFeed>();
  for (const link of Array.from(page.querySelectorAll("link[rel][type][href]"))) {
    const rel = link.getAttribute("rel")?.toLowerCase().split(/\s+/) ?? [];
    if (!rel.includes("alternate")) continue;
    const mime = link.getAttribute("type")?.toLowerCase();
    const format = mime === "application/rss+xml" ? "rss" : mime === "application/atom+xml" ? "atom" : undefined;
    if (!format) continue;

    // DOM attributes are already entity-decoded. Match normalize_feed_url's
    // host/path/query identity, without credentials, fragments, or blank queries.
    const resolved = resolveHttp(link.getAttribute("href"), base);
    if (!resolved) continue;
    const url = resolved.origin + resolved.pathname + resolved.search;
    if (alternates.has(url)) continue;
    const title = link.getAttribute("title")?.trim();
    alternates.set(url, { url, format, ...(title ? { title } : {}) });
  }
  const feeds = Array.from(alternates.values());
  // Some blogs advertise only article comments in the head and put the
  // publication RSS link in a follow button. Never guess a parent URL.
  const publications = feeds.filter(feed => !/\bcomments? feed$/i.test(feed.title ?? ""));
  if (publications.length || !feeds.length) return { ok: true, feeds: publications };

  const origin = new URL(page.URL).origin;
  for (const a of Array.from(page.querySelectorAll("a[href][title], a[href][aria-label]"))) {
    const labels = [a.getAttribute("title"), a.getAttribute("aria-label")];
    if (!labels.some(label => /^(?:subscribe to (?:our )?)?rss(?: feed)?$/i.test(label?.trim() ?? ""))) continue;
    const link = resolveHttp(a.getAttribute("href"), base);
    if (!link || link.origin !== origin || link.username || link.password) continue;
    const url = link.origin + link.pathname + link.search;
    if (!alternates.has(url)) return { ok: true, feeds: [{ url, format: "rss" }] };
  }
  return { ok: true, feeds };
}

import type { PageMetadata } from "@clipperfeed/contracts";

export function displayName(raw: unknown): string | undefined {
  if (typeof raw !== "string") return;
  const value = raw.replace(/\s+/g, " ").trim().replace(/^(?:(?:written |words )?by|بقلم)\s*:?\s+/i, "");
  if (value.length <= 400 && [...value].length <= 200 && /\p{L}/u.test(value) &&
      !/[@/\\<>]|^(?:admin(?:istrator)?|anonymous|unknown|null|undefined|staff writer)$|(?:^|\s)www\.|^\S*\.[a-z]{2,}$|\p{Cc}/iu.test(value)) return value;
}

export function publication(raw: unknown): string | undefined {
  if (typeof raw !== "string" || raw.length > 200) return;
  const value = raw.trim().replaceAll("/", "-");
  const iso = /^\d{4}-\d\d-\d\d(?:[T ]\d\d:\d\d(?::\d\d(?:\.\d+)?)?(?:Z|[+-]\d\d:?\d\d)?)?$/i.test(value);
  if (!iso && !/^(?:\d{1,2} [a-z]+|[a-z]+ \d{1,2},?) \d{4}$/i.test(value)) return;
  const time = Date.parse(value);
  if (!Number.isFinite(time) || time > Date.now()) return;
  const day = iso ? value.slice(0, 10) : new Date(time).toLocaleDateString("sv-SE");
  const parsed = new Date(day);
  if (Number.isFinite(+parsed) && parsed.toISOString().startsWith(day) && +parsed <= Date.now()) return day;
}

export function language(raw: unknown): string | undefined {
  if (typeof raw !== "string" || raw.length > 200) return;
  const tag = raw.trim().replaceAll("_", "-");
  if (/^[a-z]{2,3}(-[a-z0-9]{1,8})*$/i.test(tag)) return tag;
}

const list = (value: unknown): unknown[] => Array.isArray(value) ? value : [value];
const object = (value: unknown): Record<string, unknown> =>
  value && typeof value === "object" ? value as Record<string, unknown> : {};

// Keep in sync with clip_tree::strip_tracking and the shared article identity fixtures.
function articleUrl(url: URL): string {
  if (!/^#[/!]/.test(url.hash)) url.hash = "";
  url.search = url.search.slice(1).split("&").filter(pair => {
    const key = pair.split("=")[0]!;
    return key && !/^utm_|^(fbclid|gclid|dclid|msclkid|mc_cid|mc_eid|igshid)$/i.test(key);
  }).join("&");
  return url.href;
}

function matchesPage(address: unknown, url: string, base: string): boolean {
  if (typeof address !== "string" || !address.trim()) return false;
  try {
    const target = new URL(address, base);
    const current = new URL(url);
    return articleUrl(target) === articleUrl(current);
  } catch { return false; }
}

export function currentHead(doc: Document, url: string, base: string): boolean {
  return Array.from(doc.querySelectorAll('meta[property="og:url" i], meta[name="og:url" i]'))
    .every(el => matchesPage(el.getAttribute("content"), url, base)) &&
    Array.from(doc.querySelectorAll('link[rel~="canonical" i][href]'))
      .every(el => matchesPage(el.getAttribute("href"), url, base));
}

export function pageMetadata(doc: Document, url: string, base: string): PageMetadata {
  const current = currentHead(doc, url, base);
  const result: PageMetadata = {};
  const nodes: Record<string, unknown>[] = [];
  for (const script of doc.querySelectorAll('script[type="application/ld+json" i]')) {
    try {
      const pending = list(JSON.parse(script.textContent ?? ""));
      for (const value of pending) {
        const node = object(value);
        nodes.push(node);
        if (node["@graph"]) for (const item of list(node["@graph"])) pending.push(item);
      }
    } catch { /* A malformed block must not hide later sources. */ }
  }
  const refs = new Map(nodes.filter(n => n["@id"]).map(n => [n["@id"], n]));
  function label(value: unknown) {
    const item = object(value);
    return displayName(item.name ?? refs.get(item["@id"])?.name ?? value);
  }
  const names = (values: unknown[]) => displayName([...new Set(values.map(label).filter(Boolean))].join(", "));
  const articles = nodes.filter(node => list(node["@type"]).some(t => typeof t === "string" &&
    /^(?:https?:\/\/schema.org\/)?(?:Article|NewsArticle|BlogPosting)$/i.test(t)));
  const node = articles.find(article => {
    const addresses = [article.url, article.mainEntityOfPage, article["@id"]]
      .map(v => object(v)["@id"] ?? object(v).url ?? v)
      .filter(v => v != null && !(typeof v === "string" && /^#(?![/!])/.test(v.trimStart())));
    return addresses.length ? addresses.every(v => matchesPage(v, url, base))
      : current && articles.length === 1;
  });
  if (node) {
    result.author ??= names(list(node.author));
    result.published ??= publication(node.datePublished);
    result.site ??= label(node.publisher) ?? label(node.isPartOf);
    result.lang ??= language(object(node.inLanguage).alternateName ?? node.inLanguage);
    const dir = node.direction ?? node["@direction"];
    if (dir === "ltr" || dir === "rtl") result.dir ??= dir;
  }
  const story = Array.from(doc.querySelectorAll("article")).find(el => !el.closest("aside, footer, nav, [hidden]"));
  const relevant = (el: Element) => el.closest("article") === (story ?? null) &&
    !el.closest("aside, footer, nav, [hidden]") || current && doc.head.contains(el);
  const meta = current ? Array.from(doc.querySelectorAll("meta[content]")).filter(relevant) : [];
  function tags(key: string) {
    return meta.filter(el => ["name", "property", "http-equiv"].some(k => el.getAttribute(k)?.toLowerCase() === key))
      .map(el => el.getAttribute("content"));
  }
  for (const key of ["author", "citation_author", "dc.creator", "dcterms.creator", "article:author"]) result.author ??= names(tags(key));
  for (const key of ["article:published_time", "citation_publication_date", "citation_date", "dc.date.issued", "dc.date", "dcterms.issued", "date"])
    result.published ??= tags(key).map(publication).find(Boolean);
  for (const key of ["og:site_name", "citation_journal_title", "dc.publisher"]) result.site ??= tags(key).map(displayName).find(Boolean);
  for (const key of ["dc.language", "citation_language", "content-language", "og:locale"]) result.lang ??= tags(key).map(language).find(Boolean);

  const values = (selector: string) => Array.from((current ? doc : doc.body).querySelectorAll(selector)).filter(relevant).map(el =>
    el.getAttribute("content") ?? el.getAttribute("datetime") ?? el.textContent);
  result.author ??= names(values('[itemprop~="author"] [itemprop~="name"]')) ?? names(values('[itemprop~="author"]'));
  result.published ??= values('[itemprop~="datePublished"]').map(publication).find(Boolean);
  result.site ??= values('[itemprop~="publisher"] [itemprop~="name"], meta[itemprop~="publisher"]').map(displayName).find(Boolean);
  result.lang ??= values('[itemprop~="inLanguage"]').map(language).find(Boolean);
  const body = story ?? doc.body;
  function visible(el: Element) {
    if (!relevant(el) || el.closest('[hidden], [aria-hidden="true"], footer, nav, aside, .comments')) return false;
    for (let at: Element | null = el; at; at = at.parentElement) {
      const style = doc.defaultView?.getComputedStyle(at);
      if (style?.display === "none" || style?.visibility === "hidden" || style?.opacity === "0") return false;
    }
    return true;
  }
  result.author ??= names(Array.from(body.querySelectorAll('[rel~="author"]')).filter(visible).map(el => el.textContent));
  if (!result.author) {
    for (const el of body.querySelectorAll('.byline, .author, .author-name, [data-testid="authorName"], [class*="byline" i], header p, p.by')) {
      if (!visible(el)) continue;
      const copy = el.cloneNode(true) as Element;
      copy.querySelectorAll("time, .date, .reading-time, script, style").forEach(child => child.remove());
      const text = copy.textContent?.trim() ?? "";
      if (el.matches("header p") && !el.matches(".author, .byline") && !/^(by |written by |بقلم )/i.test(text)) continue;
      result.author = displayName(text.split(/\s+[·|—]\s*/)[0]);
      if (result.author) break;
    }
  }
  for (const el of body.querySelectorAll("time")) {
    if (result.published) break;
    if (visible(el) && !el.matches('[itemprop="dateModified"], .updated, .modified') && !/updated|modified/i.test(el.textContent ?? ""))
      result.published ??= publication(el.getAttribute("datetime") ?? el.textContent);
  }
  result.lang ??= language(doc.documentElement.lang);
  const direction = values('[itemprop="direction"]')[0] ?? tags("direction")[0];
  if (direction === "ltr" || direction === "rtl") result.dir ??= direction;
  const dir = doc.documentElement.dir;
  if (dir === "ltr" || dir === "rtl") result.dir ??= dir;
  return Object.fromEntries(Object.entries(result).filter(([, v]) => v !== undefined));
}

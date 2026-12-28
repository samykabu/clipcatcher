import { currentHead, pageMetadata } from "./metadata.js";
import type { PageMetadata } from "@clipperfeed/contracts";
import { Readability } from "@mozilla/readability";
import Turndown from "turndown";
import { MAX_MARKDOWN_BYTES, type ClipMode } from "@clipperfeed/contracts";

export type CaptureMode = ClipMode;
export type CaptureOptions = { tabId: number };

export type CaptureResult =
  | (PageMetadata & {
      ok: true;
      mode: CaptureMode;
      title: string;
      url: string;
      markdown: string;
      capturedAt: string;
      fallback?: "empty_selection" | "no_article";
    })
  | {
      ok: false;
      reason: "extraction_failed" | "no_content" | "capture_unavailable" | "content_too_large";
    };

declare const clipperFeedCapture: { convertCapture: typeof convertCapture };

export async function captureClip(
  mode: CaptureMode | undefined,
  { tabId }: CaptureOptions,
): Promise<CaptureResult> {
  try {
    // The worker has no DOM. Load the converter in the tab's isolated world.
    const [injected] = await chrome.scripting.executeScript({
      target: { tabId },
      files: ["dist/content.js", "dist/capture-page.js"],
    });
    if (!injected?.documentId) return { ok: false, reason: "capture_unavailable" };

    const [capture] = await chrome.scripting.executeScript({
      target: { tabId, documentIds: [injected.documentId] },
      func: (requestedMode: CaptureMode | null) =>
        clipperFeedCapture.convertCapture(clipperFeedReadPage(requestedMode), requestedMode),
      args: [mode ?? null],
    });
    return capture?.result ?? { ok: false, reason: "capture_unavailable" };
  } catch {
    return { ok: false, reason: "capture_unavailable" };
  }
}

/** No requested mode means: the selection if there is one, else the article, else the page. */
export function convertCapture(page: ClipPageSnapshot, requestedMode: CaptureMode | null): CaptureResult {
  if (requestedMode === null && !page.selection.text.trim()) {
    const article = convertCapture(page, "article");
    if (article.ok || article.reason !== "extraction_failed") return article;
    const whole = convertCapture(page, "page");
    return whole.ok ? { ...whole, fallback: "no_article" } : whole;
  }
  const url = httpUrl(page.url);
  if (!url) return { ok: false, reason: "capture_unavailable" };

  const hasSelection = Boolean(page.selection.text.trim());
  const fallback = requestedMode === "selection" && !hasSelection;
  const mode = fallback ? "page" : requestedMode ?? (hasSelection ? "selection" : "page");
  const doc = new DOMParser().parseFromString(
    mode === "selection" ? page.selection.html : page.pageHtml,
    "text/html",
  );
  // The live page still has the head for selections and computed byline visibility.
  const metadata = pageMetadata(typeof document !== "undefined" && document.URL === page.url ? document : doc, page.url, page.baseUrl);
  if (page.direction === "rtl" || page.direction === "ltr") metadata.dir ??= page.direction;
  if (mode === "article") {
    // Both look at forms and buttons, which the cleaning below takes away.
    dropSignUps(doc);
    keepPullQuotes(doc);
  }
  cleanHtml(doc, page.baseUrl);
  dropZoomHints(doc);
  cleanImages(doc, page.baseUrl);
  keepMarks(doc);
  creditQuotes(doc);
  let content: HTMLElement = doc.body;
  let name = page.title;
  if (mode === "article") {
    name = articleTitle(doc, page);
    // The extractor takes the first author link out, also from the middle of a sentence.
    for (const author of Array.from(doc.querySelectorAll(authorMarks))) {
      if (author.parentElement && !isByline(author.parentElement)) ["rel", "itemprop"].forEach((mark) => author.removeAttribute(mark));
    }
    freeGalleries(doc);
    const article = new Readability<Node>(doc, {
      charThreshold: 40,
      serializer: (element) => element,
    }).parse();
    if (!(article?.content instanceof HTMLElement)) return { ok: false, reason: "extraction_failed" };
    content = article.content;
    cleanHtml(content, page.baseUrl);
    if ((content.textContent ?? "").replace(/\s+/g, " ").trim().length < 40) {
      return { ok: false, reason: "extraction_failed" };
    }
    dropByline(content);
    const heading = Array.from(content.querySelectorAll("h1, h2")).find((node) => plain(node) === plain(name));
    if (heading && textBefore(content, heading).length < LEAD_CHARS) heading.remove();
  }
  settleLinks(content);

  const original = converter.turndown(content);
  let markdown = original;
  if (/\.svg\b/i.test(original) && embedDiagrams(content)) {
    markdown = converter.turndown(content);
    if (new TextEncoder().encode(markdown).byteLength > MAX_MARKDOWN_BYTES) markdown = original;
  }
  if (!markdown) return { ok: false, reason: "no_content" };
  if (new TextEncoder().encode(markdown).byteLength > MAX_MARKDOWN_BYTES) {
    return { ok: false, reason: "content_too_large" };
  }
  const title = Array.from(name.trim() || url).slice(0, 512).join("").trimEnd();

  return {
    ok: true,
    mode,
    title,
    url,
    markdown,
    ...metadata,
    capturedAt: localTimestamp(new Date()),
    ...(fallback ? { fallback: "empty_selection" } : {}),
  };
}

function httpUrl(value: string, base?: string): string | undefined {
  try {
    const url = new URL(value, base);
    return url.protocol === "http:" || url.protocol === "https:" ? url.href : undefined;
  } catch {
    return undefined;
  }
}

/** The text of a node, or a text, on one line. */
function plain(value: Node | string | null | undefined): string {
  return (typeof value === "string" ? value : value?.textContent ?? "").replace(/\s+/g, " ").trim();
}

/** The one clear heading of the article, else what the page tells other sites, else the tab title. */
function articleTitle(doc: Document, page: ClipPageSnapshot): string {
  const meta = (name: string) =>
    plain(doc.querySelector(`meta[property="${name}"], meta[name="${name}"]`)?.getAttribute("content"));
  // A site that changes pages without loading may still describe the page before.
  const current = currentHead(doc, page.url, page.baseUrl);
  const shared = (current && meta("og:title")) || plain(page.title);
  const headings = new Set(Array.from(doc.querySelectorAll("h1")).filter((node) => {
    const text = plain(node);
    if (!text || text === meta("og:site_name") || node.closest("nav, aside, footer")) return false;
    // A site name links to the home page or says that it is a logo.
    const link = node.closest("a") ?? node.querySelector("a");
    if (link && plain(link) === text && /^https?:\/\/[^/]+\/?(?:[a-z]{2}\/?)?$/i.test(link.getAttribute("href") ?? "")) return false;
    if (/\b(?:logo|site-?title|brand)\b/i.test(node.className + " " + node.id)) return false;
    // Outside the article it must be the known title, not the name of the site or section.
    return node.closest("article") !== null || shared.startsWith(text) ||
      (shared.includes(text) && text.length * 2 >= shared.length);
  }).map(plain));
  return headings.size === 1 ? [...headings][0]! : shared;
}

/** A byline comes before this much text. */
const LEAD_CHARS = 400;

function textBefore(root: Node, node: Node): string {
  const range = root.ownerDocument!.createRange();
  range.setStart(root, 0);
  range.setEndBefore(node);
  return plain(range.toString());
}

const storyMarks = ["authorPhoto", "authorName", "storyReadTime", "storyPublishDate"]
  .map((id) => `[data-testid="${id}"]`).join(", ");
const authorMarks = "a[rel~='author'], [itemprop='author']";
const looseMark = /^(?:\d+ min(?:ute)?s? read|\d+ (?:minute|hour|day|week|month|year)s? ago)$/i;
const bylineWords = /\b(?:by|written|posted|published|updated|on|in|at|and|follow(?:ing)?|share|listen|\d+ min(?:ute)?s? read|\d+ \w+ ago|jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|june?|july?|aug(?:ust)?|sept?(?:ember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?|[ap]m)\b/gi;
const bylineBlocks = "address, div, header, li, ol, p, section, ul";

/** Nothing is left without the author, the dates and words such as "by" and "5 days ago". */
function isByline(element: Element): boolean {
  const parts = `${storyMarks}, ${authorMarks}, time`;
  if (element.querySelector("article, blockquote, figure, h1, h2, h3, h4, h5, h6, img, main, pre, table, video")) return false;
  const copy = element.cloneNode(true) as Element;
  copy.querySelectorAll(parts).forEach((node) => node.replaceWith(" "));
  return element.matches(parts) || !/\p{L}|\d{5}/u.test(plain(copy).replace(bylineWords, " "));
}

/** Drops author, date and reading time above the article, only where nothing else is lost. */
function dropByline(content: HTMLElement): void {
  const marks = Array.from(content.querySelectorAll(`${storyMarks}, ${authorMarks}, ${bylineBlocks}, span`))
    .filter((node) => node.matches(`${storyMarks}, ${authorMarks}`) || (!node.childElementCount && looseMark.test(plain(node))));
  for (const mark of marks) {
    if (!content.contains(mark) || plain(mark).length > 100) continue;
    if (textBefore(content, mark).length >= LEAD_CHARS) break;
    let top = mark;
    while (top.parentElement && top.parentElement !== content && isByline(top.parentElement)) top = top.parentElement;
    // An author linked inside a sentence belongs to the text.
    if (isByline(top) && (top.matches(`${bylineBlocks}, ${storyMarks}`) || top.querySelector(bylineBlocks))) top.remove();
  }
}

/** The extractor removes classes, `align` and styles. What they said is kept under these names. */
const LANGUAGE_MARK = "data-clip-language";
const ALIGN_MARK = "data-clip-align";

/** The language a code block names: on itself, on its `code`, or on a wrapper made for it alone. */
function codeLanguage(pre: Element): string {
  const code = pre.firstElementChild?.tagName === "CODE" ? pre.firstElementChild : pre;
  const around = [pre.parentElement, pre.parentElement?.parentElement].filter((holder): holder is HTMLElement =>
    holder != null && !/^(?:ARTICLE|BODY|HTML|MAIN)$/.test(holder.tagName) && holder.querySelectorAll("pre").length === 1);
  return [code, pre, ...around].flatMap((element, index) => [
    element.getAttribute("class")?.match(/(?:^|\s)(?:language|lang|highlight-source)-([\w.+#-]+)(?=\s|$)/)?.[1],
    element.getAttribute("data-lang"),
    element.getAttribute("data-language"),
    // On a wrapper, `lang` is the language of the words around the code.
    index < 2 ? element.getAttribute("lang") : undefined,
  ]).find((value) => value && /^[\w.+#-]+$/.test(value)) ?? "";
}

function keepMarks(root: ParentNode): void {
  for (const pre of Array.from(root.querySelectorAll("pre"))) {
    const language = codeLanguage(pre);
    if (language) pre.setAttribute(LANGUAGE_MARK, language);
    else pre.removeAttribute(LANGUAGE_MARK);
  }
  for (const cell of Array.from(root.querySelectorAll<HTMLElement>("th, td"))) {
    const side = (cell.getAttribute("align") || cell.style?.textAlign || "").trim().toLowerCase();
    if (side === "left" || side === "right" || side === "center") cell.setAttribute(ALIGN_MARK, side);
    else cell.removeAttribute(ALIGN_MARK);
  }
}

/** Who said it stays in the quote, as its last line: "— Name". The extractor removes a `footer` anywhere. */
function creditQuotes(root: ParentNode): void {
  for (const credit of Array.from(root.querySelectorAll("blockquote > footer, blockquote > cite:last-child"))) {
    if (!plain(credit)) continue;
    const doc = credit.ownerDocument;
    const line = doc.createElement("p");
    line.append(...Array.from(credit.childNodes));
    const texts = doc.createTreeWalker(line, 4 /* NodeFilter.SHOW_TEXT */);
    while (texts.nextNode()) {
      const text = texts.currentNode;
      if (!text.nodeValue?.trim()) continue;
      text.nodeValue = text.nodeValue.replace(/^\s*[-\u2012-\u2015]+\s*/, "");
      break;
    }
    line.prepend("— ");
    credit.replaceWith(line);
  }
}

/** A pull quote: a few words of the article set apart, with nothing to press or follow. */
const PULL_QUOTE_CHARS = 400;

/** The extractor removes every `aside`. A pull quote inside the article becomes a quote; a sidebar stays an `aside`. */
function keepPullQuotes(doc: Document): void {
  for (const aside of Array.from(doc.querySelectorAll("article aside, [itemprop~='articleBody'] aside"))) {
    const length = plain(aside).length;
    if (length < 20 || length > PULL_QUOTE_CHARS) continue;
    if (aside.querySelector("a, aside, button, form, h1, h2, h3, h4, h5, h6, iframe, img, input, ol, picture, script, select, style, table, textarea, ul, video")) continue;
    if (aside.querySelector("blockquote")) {
      aside.replaceWith(...Array.from(aside.childNodes));
      continue;
    }
    const quote = doc.createElement("blockquote");
    quote.append(...Array.from(aside.childNodes));
    aside.replaceWith(quote);
  }
}

/** A sign-up box says this little beside its form. */
const SIGN_UP_CHARS = 200;

/** Drops a form that asks for an address or stands in a small box of its own, with the heading and words of that box. */
function dropSignUps(doc: Document): void {
  const all = plain(doc.body).length;
  for (const field of Array.from(doc.querySelectorAll("form, input[type='email' i], input[name*='email' i]"))) {
    if (!doc.contains(field)) continue;
    const form = field.closest("form") ?? field;
    let box: Element = form;
    for (let parent = box.parentElement; parent && !/^(?:ARTICLE|BODY|HTML|MAIN)$/.test(parent.tagName); parent = box.parentElement) {
      if (plain(parent).length - plain(form).length > SIGN_UP_CHARS || plain(parent).length * 2 > all) break;
      if (parent.querySelector("article, blockquote, figure, img, picture, pre, table, video")) break;
      box = parent;
    }
    // A form among the text of the article goes later, alone, with the other controls.
    if (box !== form || field.matches("input")) box.remove();
  }
}

/**
 * The extractor drops a block with several pictures and no paragraphs, so a gallery was lost whole.
 * Its figures stand on their own instead, where each is kept with its caption.
 */
function freeGalleries(doc: Document): void {
  for (const holder of Array.from(doc.querySelectorAll("div, ol, section, ul")).reverse()) {
    if (holder.closest("aside, footer, header, nav")) continue;
    if (Array.from(holder.childNodes).some((node) => node.nodeType === 3 /* Node.TEXT_NODE */ && node.nodeValue?.trim())) continue;
    const figures = Array.from(holder.children, (child) =>
      child.tagName === "LI" && child.childElementCount === 1 && plain(child) === plain(child.firstElementChild) ? child.firstElementChild! : child);
    if (figures.length < 2 || !figures.every((figure) => figure.tagName === "FIGURE" && figure.querySelector("img[src]"))) continue;
    holder.replaceWith(...figures);
  }
}

const linkBlocks = "address, article, blockquote, div, dl, figcaption, figure, h1, h2, h3, h4, h5, h6, header, footer, hr, li, ol, p, pre, section, table, ul";

/** A Markdown link holds one line. A link around headings or paragraphs keeps them and moves to one of them. */
function settleLinks(content: HTMLElement): void {
  for (const link of Array.from(content.querySelectorAll<HTMLAnchorElement>("a[href]"))) {
    const paragraphs = Array.from(link.querySelectorAll("p")).filter((node) => plain(node) || node.querySelector("img"));
    if (paragraphs.length < 2 && !link.querySelector("blockquote, dl, h1, h2, h3, h4, h5, h6, hr, li, pre, table")) continue;
    const leaves = Array.from(link.querySelectorAll(linkBlocks)).filter((node) =>
      !node.closest("pre") && !node.querySelector(linkBlocks) && (plain(node) || node.querySelector("img")));
    const target = leaves.find((node) => /^H\d$/.test(node.tagName)) ?? leaves[0];
    if (!target && !link.querySelector("pre")) continue;
    const block = link.ownerDocument.createElement("div");
    if (target) {
      const inner = link.cloneNode(false) as Element;
      inner.append(...Array.from(target.childNodes));
      target.append(inner);
    }
    block.append(...Array.from(link.childNodes));
    link.replaceWith(block);
  }
}

const lazySources = ["data-src", "data-original", "data-lazy-src", "data-lazy"];
const lazySets = ["srcset", "data-srcset", "data-lazy-srcset"];
/** Wide enough to read, without the largest file a site offers. */
const GOOD_WIDTH = 1_200;

/** The address of the real picture. Lazy pages keep it beside an empty or tiny stand-in. */
function pictureUrl(image: Element, base: string): string | undefined {
  const attribute = (name: string) => {
    const value = image.getAttribute(name)?.trim();
    return value ? httpUrl(value, base) : undefined;
  };
  const src = attribute("src");
  const lazy = lazySources.map(attribute).find(Boolean);
  if (lazy) return lazy;
  if (src && !/(?:^|[/_-])(?:blank|placeholder|spacer|transparent|loading|lazy|pixel|1x1)[^/]*$/i.test(new URL(src).pathname)) return src;
  const holders = [image, ...Array.from(image.closest("picture")?.querySelectorAll("source") ?? [])];
  const offers = holders.flatMap((holder) => lazySets.flatMap((name) =>
    (holder.getAttribute(name) ?? "").split(/(?<=\s[\d.]+[wx])\s*,\s*|,\s+/).flatMap((part) => {
      const [address = "", size = "1x"] = part.trim().split(/\s+/);
      const url = address && httpUrl(address, base);
      return url ? [{ url, width: parseFloat(size) * (size.endsWith("x") ? 1_000 : 1) || 0 }] : [];
    }))).sort((a, b) => a.width - b.width);
  return (offers.find(({ width }) => width >= GOOD_WIDTH) ?? offers.at(-1))?.url ?? src;
}

/** Avatars, buttons and tracking pixels. Small formulas and emoji are text. */
function isIcon(image: HTMLElement): boolean {
  const signs = image.className + " " + (image.getAttribute("data-testid") ?? "");
  const size = (name: "width" | "height") => {
    const value = image.getAttribute(name) || image.style[name];
    return !value || value === "auto" ? NaN : /^\s*[\d.]+(?:px)?\s*$/.test(value) ? parseFloat(value) : Infinity;
  };
  const [width, height] = [size("width"), size("height")];
  const largest = Math.max(width || height, height || width);
  if (/\b(?:latex|tex|math)\b|mwe-math/i.test(signs) || /^\s*[\\$]/.test(image.getAttribute("alt") ?? "")) return false;
  // A lazy picture may start as one pixel.
  if (largest <= 2 && [...lazySources, ...lazySets].some((name) => image.hasAttribute(name))) return false;
  const cut = /\/resize:fill:(\d+):(\d+)\//.exec(image.getAttribute("src") ?? "");
  return largest <= (/avatar|authorPhoto/i.test(signs) ? 128 : 64) ||
    (cut !== null && Math.max(Number(cut[1]), Number(cut[2])) <= 96);
}

function cleanImages(root: ParentNode, base: string): void {
  for (const image of Array.from(root.querySelectorAll("img"))) {
    const alt = image.getAttribute("alt")?.trim() ?? "";
    const icon = isIcon(image);
    if (icon || /\b(?:emoji|wp-smiley)\b/.test(image.className)) {
      image.replaceWith(!icon || /^\p{Extended_Pictographic}[\p{Emoji}\u200d\ufe0f]*$/u.test(alt) ? alt : "");
      continue;
    }
    const url = pictureUrl(image, base);
    // Only the chosen address stays, so that nothing later picks another one.
    for (const { name } of Array.from(image.attributes)) {
      if (name === "src" || name === "srcset" || name.startsWith("data-")) image.removeAttribute(name);
    }
    if (url) image.setAttribute("src", url);
    image.closest("picture")?.querySelectorAll("source").forEach((source) => source.remove());
  }
}

/** What Medium says to screen readers before a picture, for when its styles do not hide it. */
const ZOOM_HINT = "Press enter or click to view image in full size";

function dropZoomHints(root: ParentNode): void {
  const doc = root.ownerDocument ?? root as Document;
  const texts = doc.createTreeWalker(root, 4 /* NodeFilter.SHOW_TEXT */);
  const hints: Node[] = [];
  while (texts.nextNode()) if (plain(texts.currentNode.nodeValue) === ZOOM_HINT) hints.push(texts.currentNode);
  for (const hint of hints) {
    const parent = hint.parentElement;
    const near = [parent?.closest("figure"), parent, parent?.nextElementSibling, parent?.parentElement?.nextElementSibling];
    if (near.some((node) => node && (node.matches("img") || node.querySelector("img")))) (hint as ChildNode).remove();
  }
}

function cleanHtml(root: ParentNode, base: string): void {
  root.querySelectorAll("script, style, iframe, object, embed, form, input, button, noscript")
    .forEach((node) => node.remove());

  for (const template of Array.from(root.querySelectorAll("template"))) {
    cleanHtml(template.content, base);
    template.replaceWith(template.content.textContent ?? "");
  }

  for (const element of Array.from(root.querySelectorAll<HTMLElement>("*"))) {
    if (element.hasAttribute("hidden") || element.style?.display.toLowerCase() === "none") {
      element.replaceWith(element.textContent ?? "");
      continue;
    }
    for (const attr of Array.from(element.attributes)) {
      if (attr.name.startsWith("on")) element.removeAttribute(attr.name);
      if (attr.name !== "href" && attr.name !== "src") continue;
      const resolved = httpUrl(attr.value, base);
      if (resolved) element.setAttribute(attr.name, resolved);
      else element.removeAttribute(attr.name);
    }
  }
}

const converter = new Turndown({
  headingStyle: "atx",
  bulletListMarker: "-",
  codeBlockStyle: "fenced",
  emDelimiter: "*",
});

const escapeMarkdown = converter.escape.bind(converter);
// Prevent literal HTML text from becoming markup when the Markdown is rendered.
converter.escape = (value) => escapeMarkdown(value.replace(/&/g, "&amp;").replace(/</g, "&lt;"));

converter.addRule("clipListItem", {
  filter: "li",
  replacement(content, node) {
    const parent = node.parentElement;
    const marker = parent instanceof HTMLOListElement
      ? parent.start + Array.from(parent.children).indexOf(node) + "."
      : "-";
    // What belongs to an item starts under its text: 2 columns in after "-", 3 after "2.", 4 after "10.".
    const indented = content.replace(/^\n+|\n+$/g, "").replace(/\n(?=[^\n])/g, "\n" + " ".repeat(marker.length + 1));
    return marker + " " + indented + (node.nextElementSibling ? "\n" : "");
  },
});

converter.addRule("clipCodeBlock", {
  filter: "pre",
  replacement(_content, node) {
    const code = node.firstElementChild?.tagName === "CODE" ? node.firstElementChild : node;
    const language = node.getAttribute(LANGUAGE_MARK) ?? "";
    const text = code.textContent ?? "";
    let size = 3;
    for (const ticks of text.matchAll(/(?:^|\n) {0,3}(`{3,})/g)) {
      size = Math.max(size, (ticks[1]?.length ?? 0) + 1);
    }
    const fence = "`".repeat(size);
    return "\n\n" + fence + language + "\n" + text.replace(/\n$/, "") + "\n" + fence + "\n\n";
  },
});

/** Brackets end a destination early and a backslash is an escape there. */
function destination(url: string): string {
  return url.replace(/[()\\]/g, (char) => "%" + char.charCodeAt(0).toString(16));
}

// The hub accepts raster pictures only. Draw already loaded diagrams without
// fetching anything or passing active SVG through to the vault.
function embedDiagrams(content: HTMLElement): boolean {
  const loaded = new Map(Array.from(document.images, image => [image.currentSrc, image]));
  let room = MAX_MARKDOWN_BYTES;
  for (const node of Array.from(content.querySelectorAll("img"))) {
    const url = node.getAttribute("src") ?? "";
    const image = loaded.get(url);
    if (!image || !/\.svg(?:[?#]|$)/i.test(url) || !image.naturalWidth || !image.naturalHeight) continue;
    const canvas = document.createElement("canvas");
    const scale = Math.min(1, 1600 / Math.max(image.naturalWidth, image.naturalHeight));
    canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
    canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
    try {
      const ctx = canvas.getContext("2d");
      if (!ctx) continue;
      ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
      const png = canvas.toDataURL();
      if (!png.startsWith("data:image/png;base64,") || png.length > room) continue;
      room -= png.length;
      node.setAttribute("data-clip-png", png);
    } catch { /* Cross-origin canvas. Keep the original URL. */ }
  }
  return room < MAX_MARKDOWN_BYTES;
}

converter.addRule("clipImage", {
  filter: "img",
  replacement(_content, node) {
    const src = node.getAttribute("src");
    const alt = plain(node.getAttribute("alt"));
    if (!src) return converter.escape(alt);
    const label = alt.replace(/&(?=#?\w+;)/g, "&amp;").replace(/</g, "&lt;").replace(/[\\[\]*_`]/g, "\\$&");
    const png = node.getAttribute("data-clip-png");
    const target = png?.startsWith("data:image/png;base64,iVBORw0KGgo") ? png + ' "' + destination(src) + '"' : destination(src);
    return "![" + label + "](" + target + ")";
  },
});

converter.addRule("clipLink", {
  filter: (node) => node.nodeName === "A" && node.hasAttribute("href"),
  replacement(content, node) {
    const element = node as HTMLElement;
    const label = content.trim().replace(/\s*\n\s*/g, " ");
    if (!label) return "";
    const title = plain(element.getAttribute("title")).replace(/"/g, "'").replace(/\\/g, "");
    const link = "[" + label + "](" + destination(element.getAttribute("href")!) + (title && ` "${title}"`) + ")";
    // Links around blocks stood on their own lines.
    const alone = element.querySelector(linkBlocks) && !element.closest("b, em, figcaption, h1, h2, h3, h4, h5, h6, i, strong, p");
    return alone ? "\n\n" + link + "\n\n" : link;
  },
});

converter.addRule("clipCaption", {
  filter: "figcaption",
  replacement(content) {
    const text = content.trim().replace(/\s*\n\s*/g, " ");
    return text && "\n\n*" + text + "*\n\n";
  },
});

// Emphasis inside an italic caption would end it.
converter.addRule("clipCaptionEmphasis", {
  filter: (node) => /^(?:B|EM|I|STRONG)$/.test(node.nodeName) && node.closest("figcaption") !== null,
  replacement: (content) => content,
});

converter.addRule("clipStrike", {
  filter: (node) => /^(?:DEL|S|STRIKE)$/.test(node.nodeName),
  replacement: (content) => (content.trim() ? "~~" + content + "~~" : content),
});

// Markdown has no definition list: the term is a bold line, the definition the paragraph after it.
converter.addRule("clipTerm", {
  filter: "dt",
  replacement(content) {
    const term = content.trim().replace(/\s*\n\s*/g, " ");
    return term && "\n\n" + (/^\*\*.*\*\*$/.test(term) ? term : "**" + term + "**") + "\n\n";
  },
});

const tableKinds = new WeakMap<Element, boolean>();
const MAX_SPAN = 50;
const span = (cell: HTMLTableCellElement): number => Math.min(Math.max(cell.colSpan || 1, 1), MAX_SPAN);
const rowWidth = (row: HTMLTableRowElement): number => Array.from(row.cells).reduce((sum, cell) => sum + span(cell), 0);

/**
 * The table a node is part of, when it is a table of data: rows of at least two columns, every cell one line.
 * A table that lays a page out, or holds lists, code or other tables, stays as the text of its cells.
 */
function dataTable(node: Node): HTMLTableElement | null {
  const table = (node as Element).closest("table");
  if (!table) return null;
  let known = tableKinds.get(table);
  if (known === undefined) {
    const rows = Array.from(table.rows);
    known = !/^(?:presentation|none)$/i.test(table.getAttribute("role") ?? "") && rows.length >= 2 &&
      rows.some((row) => rowWidth(row) >= 2) && table.closest("a") === null &&
      table.querySelector("blockquote, dl, h1, h2, h3, h4, h5, h6, hr, ol, pre, table, ul") === null;
    tableKinds.set(table, known);
  }
  return known ? table : null;
}

converter.addRule("clipTableCell", {
  filter: (node) => /^T[DH]$/.test(node.nodeName) && dataTable(node) !== null,
  replacement(content, node) {
    // A cell is one line, and a bar in it is not the end of the cell.
    const text = content.trim().replace(/\s*\n\s*/g, " ").replace(/(\\*)\|/g, (bar, slashes: string) => (slashes.length % 2 ? bar : slashes + "\\|"));
    return "| " + text + " " + "|  ".repeat(span(node as HTMLTableCellElement) - 1);
  },
});

converter.addRule("clipTableRow", {
  filter: (node) => node.nodeName === "TR" && dataTable(node) !== null,
  replacement(content, node) {
    const row = node as HTMLTableRowElement;
    const rows = Array.from(dataTable(node)!.rows).filter((each) => each.cells.length > 0);
    if (!rows.includes(row)) return "";
    const width = Math.max(...rows.map(rowWidth));
    const line = content.trim() + " " + "|  ".repeat(width - rowWidth(row)) + "|";
    // The first row is the header, with or without `th`: a Markdown table has no other way to begin.
    if (row !== rows[0]) return line + "\n";
    const sides = Array.from({ length: width }, (_, column) => {
      for (const each of rows.slice(0, 2)) {
        let at = 0;
        for (const cell of Array.from(each.cells)) {
          if (column >= at && column < at + span(cell) && cell.hasAttribute(ALIGN_MARK)) return cell.getAttribute(ALIGN_MARK);
          at += span(cell);
        }
      }
      return null;
    });
    const rule = sides.map((side) => (side === "right" ? "--:" : side === "center" ? ":-:" : side === "left" ? ":--" : "---"));
    return line + "\n| " + rule.join(" | ") + " |\n";
  },
});

converter.addRule("clipTablePart", {
  filter: (node) => /^(?:TBODY|TFOOT|THEAD)$/.test(node.nodeName) && dataTable(node) !== null,
  replacement: (content) => content.trim() + "\n",
});

converter.addRule("clipTableCaption", {
  filter: (node) => node.nodeName === "CAPTION" && dataTable(node) !== null,
  replacement: (content) => content.trim().replace(/\s*\n\s*/g, " ") + "\n\n",
});

converter.addRule("clipTable", {
  filter: (node) => node.nodeName === "TABLE" && dataTable(node) !== null,
  replacement: (content) => "\n\n" + content.trim() + "\n\n",
});

function localTimestamp(date: Date): string {
  const offset = -date.getTimezoneOffset();
  const wallTime = new Date(date.getTime() + offset * 60_000).toISOString().slice(0, -1);
  const hours = String(Math.floor(Math.abs(offset) / 60)).padStart(2, "0");
  const minutes = String(Math.abs(offset) % 60).padStart(2, "0");
  return wallTime + (offset < 0 ? "-" : "+") + hours + ":" + minutes;
}

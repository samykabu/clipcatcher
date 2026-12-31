// A second fence around article text. The hub already cleans what a feed sent; the window still lets
// through only plain reading markup, so nothing from a feed can run, load from the network or draw over
// the app, whatever the hub missed.
const ALLOWED = new Set(["a", "abbr", "b", "blockquote", "br", "caption", "cite", "code", "dd", "del", "div", "dl", "dt", "em", "figcaption", "figure", "h1", "h2", "h3", "h4", "h5", "h6",
  "hr", "i", "img", "ins", "kbd", "li", "mark", "ol", "p", "pre", "q", "s", "small", "span", "strong", "sub", "sup", "table", "tbody", "td", "tfoot", "th", "thead", "tr", "u", "ul"]);
const DROP_WHOLE = new Set(["script", "style", "iframe", "object", "embed", "form", "input", "button", "select", "textarea", "svg", "math", "link", "meta", "base", "template", "noscript", "video", "audio", "canvas"]);
const ATTRS: Record<string, string[]> = { a: ["href", "title"], img: ["src", "alt", "width", "height"], td: ["colspan", "rowspan"], th: ["colspan", "rowspan", "scope"], ol: ["start"] };

/** An address a link may lead to: the web or mail, nothing that runs. */
export const safeLink = (href: string) => /^(https?:|mailto:)/i.test(href.trim());
/** Pictures only come from the app itself or are part of the text; never from the network. */
export const safePicture = (src: string, origin: string) => /^data:image\/(png|jpeg|gif|webp|avif|svg\+xml)[;,]/i.test(src) || /^(asset|clipperfeed|tauri):/i.test(src)
  || src.startsWith("picture://localhost/") || /^https?:\/\/(asset|clipperfeed|picture)\.localhost\//i.test(src) || (origin !== "" && src.startsWith(origin + "/")) || (src.startsWith("/") && !src.startsWith("//"));

export interface Cleaned { html: string; headings: { level: number; text: string; id: string }[]; words: number }

/** Cleans article HTML and lists its headings. `title` is dropped when the text starts by repeating it. */
export function cleanArticle(html: string, title: string, doc: Document, origin = ""): Cleaned {
  const parsed = new DOMParser().parseFromString(`<!doctype html><body>${html}`, "text/html");
  const out = doc.createElement("div");
  const headings: Cleaned["headings"] = [];
  const walk = (from: Node, to: Element) => {
    for (const node of [...from.childNodes]) {
      if (node.nodeType === 3) { to.appendChild(doc.createTextNode(node.nodeValue ?? "")); continue; }
      if (node.nodeType !== 1) continue;
      const el = node as Element, tag = el.tagName.toLowerCase();
      if (DROP_WHOLE.has(tag)) continue;
      if (!ALLOWED.has(tag)) { walk(el, to); continue; }
      // Headings start at the second level: the page already has its title.
      const name = tag === "h1" ? "h2" : tag;
      const copy = doc.createElement(name);
      const dir = el.getAttribute("dir"), lang = el.getAttribute("lang");
      if (dir && /^(ltr|rtl|auto)$/.test(dir)) copy.setAttribute("dir", dir);
      if (lang && lang.length <= 64 && /^[a-z]{1,8}(-[a-z0-9]{1,8})*$/i.test(lang)) copy.setAttribute("lang", lang);
      for (const attr of ATTRS[tag] ?? []) {
        const value = el.getAttribute(attr);
        if (value === null) continue;
        if (attr === "href") { if (safeLink(value)) { copy.setAttribute("href", value.trim()); copy.setAttribute("rel", "noopener noreferrer"); } }
        else if (attr === "src") {
          const src = value.trim();
          if (safePicture(src, origin)) copy.setAttribute("src", src);
          else if (location.protocol === "tauri:" && /^https?:\/\//i.test(src))
            copy.setAttribute("src", "picture://localhost/" + encodeURIComponent(src));
          else if (/^https?:\/\/tauri\.localhost$/.test(origin) && /^https?:\/\//i.test(src))
            copy.setAttribute("src", "http://picture.localhost/" + encodeURIComponent(src));
        }
        else copy.setAttribute(attr, value.slice(0, 300));
      }
      if (tag === "img") { if (!copy.getAttribute("src")) continue; copy.setAttribute("loading", "lazy"); copy.setAttribute("draggable", "false"); if (!copy.hasAttribute("alt")) copy.setAttribute("alt", ""); }
      walk(el, copy);
      if (/^h[1-6]$/.test(tag)) {
        const text = (copy.textContent ?? "").trim();
        if (!text) continue;
        if (!headings.length && !to.childNodes.length && to === out && text.toLowerCase() === title.trim().toLowerCase()) continue;
        const id = "h-" + headings.length;
        copy.setAttribute("id", id);
        headings.push({ level: Number(name[1]), text, id });
      }
      to.appendChild(copy);
    }
  };
  walk(parsed.body, out);
  const words = (out.textContent ?? "").trim().split(/\s+/).filter(Boolean).length;
  return { html: out.innerHTML, headings, words };
}

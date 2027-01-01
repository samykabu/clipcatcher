// A clip as it reads: the Markdown drawn close to the page it came from. Headings, pictures with their
// captions, code with its language, tables, quotes, callouts, task lists and links to other clips.
// Markdown becomes React elements only; no HTML from a clip is ever put into the window.
import { useState } from "react";
import type { ReactNode } from "react";
import { Icon, toast } from "../../ui/index";
import { parseMarkdown, readable } from "../markdownSource";
import type { MarkdownNode } from "../markdownSource";
import { isWebAddress } from "./words";

export interface ReadingLinks {
  /**
   * The address the app serves a picture of this clip from, or null. For a picture on the web it is the
   * app's guarded picture service; without one a web picture stays a link and nothing is fetched.
   */
  picture?: (target: string) => string | null;
  /** A link to another clip: a `[[title]]` or a relative path. */ note?: (target: string, how: { newTab: boolean }) => void;
  /** A web address. */ url?: (address: string) => void;
}
export interface Heading { id: string; text: string; level: number }

const slug = (text: string) => text.toLowerCase().trim().replace(/[^\p{L}\p{N}\s-]/gu, "").replace(/\s+/g, "-") || "part";
const textOf = (node: MarkdownNode): string => node.kind === "image" ? "" : node.text ?? node.children?.map(textOf).join("") ?? "";
const blank = (node: MarkdownNode) => (node.kind === "text" || node.kind === "soft" || node.kind === "break") && !(node.text ?? "").trim();
const calloutKind = (kind: string) => /^(?:warning|caution|danger|important|attention)$/.test(kind) ? "warning" : /^(?:tip|hint|success)$/.test(kind) ? "tip" : "note";
function decode(value: string): string | null { try { return decodeURIComponent(value); } catch { return null; } }

/** The page shows the clip's title above the text, so a first heading that only repeats it is left out. */
function blocksOf(markdown: string, pictures: boolean, title?: string) {
  const blocks = readable(parseMarkdown(markdown), markdown, pictures), first = blocks[0];
  const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase();
  return title && first?.kind === "heading" && (first.level ?? 1) === 1 && same(textOf(first), title) ? blocks.slice(1) : blocks;
}
function headingIds(blocks: MarkdownNode[]): Map<MarkdownNode, string> {
  const seen = new Map<string, number>(), ids = new Map<MarkdownNode, string>();
  const walk = (nodes: MarkdownNode[]) => nodes.forEach((node) => {
    if (node.kind === "heading") { const base = slug(textOf(node)), n = seen.get(base) ?? 0; seen.set(base, n + 1); ids.set(node, "h-" + base + (n ? "-" + n : "")); }
    else if (node.kind === "quote" && node.children) walk(node.children);
  });
  walk(blocks);
  return ids;
}
/** The headings of a clip, for the outline in the right sidebar. */
export function outlineOf(markdown: string, title?: string): Heading[] {
  const blocks = blocksOf(markdown, true, title), ids = headingIds(blocks);
  const top = Math.min(6, ...[...ids.keys()].map((node) => node.level ?? 1));
  return [...ids].map(([node, id]) => ({ id, text: textOf(node), level: (node.level ?? 1) - top + 1 })).filter((heading) => heading.text.trim());
}

function Picture({ src, alt, caption }: { src: string; alt: string; caption?: ReactNode }) {
  const [gone, setGone] = useState(false);
  if (gone) return <p className="nopic"><Icon name="image" size={14} />{alt ? `Picture: ${alt}` : "A picture that could not be shown"}</p>;
  return <figure><img src={src} alt={alt} loading="lazy" decoding="async" onError={() => setGone(true)} />{caption && <figcaption dir="auto">{caption}</figcaption>}</figure>;
}
/**
 * A picture the app fetches from the web. It is asked for only near the part on screen. One that stands
 * alone (`figure`: in a paragraph of its own, `alone`: the only thing in its link) holds room while it
 * loads, so the text moves once at most. One that cannot be had gives way to `chip`.
 */
function WebPicture({ src, alt, caption, chip, figure, alone }: { src: string; alt: string; caption?: ReactNode; chip: ReactNode; figure: boolean; alone: boolean }) {
  const [seen, setSeen] = useState({ src, state: "wait" });
  const state = seen.src === src ? seen.state : "wait";
  if (state === "gone") return <>{chip}</>;
  const img = <img className="webpic" data-state={state} data-alone={figure || alone || undefined} src={src} alt={alt} loading="lazy" decoding="async"
    onLoad={() => setSeen({ src, state: "shown" })} onError={() => setSeen({ src, state: "gone" })} />;
  return figure ? <figure>{img}{caption && <figcaption dir="auto">{caption}</figcaption>}</figure> : img;
}
function Code({ text, language }: { text: string; language: string }) {
  return <div className="codeblock"><div className="code-h"><span>{language || "code"}</span>
    <button type="button" onClick={() => { navigator.clipboard.writeText(text).then(() => toast("Copied the code."), () => toast("The clipboard is not available here.", { bad: true })); }}><Icon name="copy" size={13} />Copy</button></div>
    <pre tabIndex={0} aria-label={language ? `Code, ${language}` : "Code"} dir="ltr"><code>{text}</code></pre></div>;
}

export function Reading({ markdown, links = {}, pictures = true, anchor = "", title }: {
  /** The clip's title as the page shows it; a first heading with the same words is not shown twice. */ title?: string;
  markdown: string; links?: ReadingLinks; pictures?: boolean; /** Put before heading ids, so two clips on screen do not share them. */ anchor?: string;
}) {
  const blocks = blocksOf(markdown, pictures, title);
  const ids = headingIds(blocks);
  // The title of the clip is the page's first heading; the biggest heading used in the text comes right under it.
  const top = Math.min(6, ...[...ids.keys()].map((node) => node.level ?? 1));
  // Inside a link nothing else can be pressed.
  let linked = false;
  // The paragraph being drawn holds one link, and that link holds one picture.
  let alone = false;

  const picture = (node: MarkdownNode, key: number, caption?: ReactNode, figure = false): ReactNode => {
    const target = node.target ?? "", alt = node.text ?? "";
    const embedded = target.startsWith("data:image/png;base64,iVBORw0KGgo"), web = isWebAddress(target);
    const src = pictures ? (embedded ? target : links.picture?.(target)) : null;
    // A picture on the web that is not shown (pictures are switched off, it could not be fetched, or this
    // place fetches none) is a link the reader may follow.
    const chip = web && links.url ? <button key={key} type="button" className="nopic wl" onClick={() => links.url!(target)}><Icon name="image" size={14} />{alt ? `Picture: ${alt}` : "Picture on the web"}</button>
      : <span key={key} className="nopic"><Icon name="image" size={14} />{alt ? `Picture: ${alt}` : "Picture"}</span>;
    if (src && (web || !figure)) return <WebPicture key={key} src={src} alt={alt} caption={caption ?? (node.title || undefined)} chip={chip} figure={figure} alone={alone} />;
    if (src) return <Picture key={key} src={src} alt={alt} caption={caption ?? (embedded ? undefined : node.title || undefined)} />;
    return chip;
  };
  const inline = (node: MarkdownNode, key: number): ReactNode => {
    const kids = () => node.children?.map(inline);
    switch (node.kind) {
      case "opaque": {
        // `![[picture.png|200]]`, as Obsidian writes a picture. Any other file it shows is named.
        const shown = /^!\[\[([^\]|#\n]+)(?:[|#]([^\]\n]*))?\]\]$/.exec(node.text ?? "");
        return shown ? picture({ ...node, kind: "image", target: shown[1]!.trim(), text: /^\d*(?:x\d+)?$/.test(shown[2] ?? "") ? shown[1]!.trim() : shown[2] }, key) : node.text;
      }
      case "text": case "soft": return node.text;
      case "break": return <br key={key} />;
      case "em": return <em key={key}>{kids()}</em>;
      case "strong": return <strong key={key}>{kids()}</strong>;
      case "strike": return <del key={key}>{kids()}</del>;
      case "mark": return <mark key={key}>{kids()}</mark>;
      case "code": return <code key={key}>{kids()}</code>;
      case "image": return picture(node, key);
      case "wiki":
        if (linked || !links.note) return <span key={key}>{node.text}</span>;
        return <button key={key} type="button" className="wl" role="link" onClick={(event) => links.note!(node.target!, { newTab: event.ctrlKey || event.metaKey })}>{node.text}</button>;
      case "link": {
        const target = node.target ?? "", inside = linked;
        linked = true;
        const words = kids();
        linked = inside;
        if (inside) return <span key={key}>{words}</span>;
        if (isWebAddress(target)) return <a key={key} href={target} title={node.title} rel="noreferrer" onClick={(event) => { event.preventDefault(); links.url?.(target); }}>{words}</a>;
        if (/^#\S+$/.test(target)) { const part = decode(target.slice(1)); return part ? <a key={key} href={"#" + anchor + "h-" + slug(part)}>{words}</a> : <span key={key}>{words}</span>; }
        const path = decode(target);
        if (links.note && path && !/^(?:[\/\\]|[a-z][a-z0-9+.-]*:)/i.test(path) && !/[\u0000-\u001f]/.test(path))
          return <button key={key} type="button" className="wl" role="link" title={node.title} onClick={(event) => links.note!(target, { newTab: event.ctrlKey || event.metaKey })}>{words}</button>;
        return <span key={key}>{words}</span>;
      }
      default: return block(node, key);
    }
  };
  const block = (node: MarkdownNode, key: number): ReactNode => {
    const kids = () => node.children?.map(inline);
    switch (node.kind) {
      case "heading": {
        const levels = ["h2", "h3", "h4", "h5", "h6"] as const;
        const Tag = levels[Math.min((node.level ?? 1) - top, 4)]!;
        return <Tag key={key} id={anchor + ids.get(node)} dir="auto">{kids()}</Tag>;
      }
      case "p": {
        // A picture alone in its paragraph is a figure; a line of emphasis right under it is its caption.
        const parts = (node.children ?? []).filter((child) => !blank(child));
        if (parts[0]?.kind === "image" && (parts.length === 1 || (parts.length === 2 && parts[1]!.kind === "em")))
          return picture(parts[0], key, parts[1] ? parts[1].children?.map(inline) : undefined, true);
        const inLink = parts.length === 1 && parts[0]!.kind === "link" ? (parts[0]!.children ?? []).filter((child) => !blank(child)) : [];
        alone = inLink.length === 1 && inLink[0]!.kind === "image";
        const words = kids();
        alone = false;
        return <p key={key} className={node.caption ? "caption" : undefined} dir="auto">{words}</p>;
      }
      case "pre": {
        const first = markdown.slice(node.start, node.end).split(/\r?\n/, 1)[0] ?? "";
        const language = /^ {0,3}(?:`{3,}|~{3,})\s*([\w+#.-]*)/.exec(first)?.[1] ?? "";
        return <Code key={key} text={(node.children ?? []).map(textOf).join("")} language={language} />;
      }
      case "hr": return <hr key={key} />;
      case "quote":
        if (node.callout) { const kind: string = node.callout;
          return <div key={key} className="callout" data-kind={calloutKind(kind)} role="note">
            <div className="callout-title" dir="auto">{node.title || kind.charAt(0).toUpperCase() + kind.slice(1)}</div>{node.children?.map(block)}</div>; }
        return <blockquote key={key} dir="auto">{node.children?.map(block)}</blockquote>;
      case "ol": return <ol dir="auto" key={key} start={node.level}>{node.children?.map(block)}</ol>;
      case "ul": return <ul dir="auto" key={key} className={node.children?.some((row) => row.checked !== undefined) ? "tasks" : undefined}>{node.children?.map(block)}</ul>;
      case "li":
        if (node.checked === undefined) return <li key={key} dir="auto">{node.children?.map(block)}</li>;
        return <li key={key} className="task" data-done={node.checked} dir="auto"><input type="checkbox" checked={node.checked} readOnly disabled aria-label={node.checked ? "Done" : "Not done"} />{node.children?.map(block)}</li>;
      case "table": {
        const rows = node.children ?? [], head = rows[0];
        return <div className="tablewrap" key={key} tabIndex={0} role="region" aria-label="Table"><table>
          {head?.children?.some((cell) => cell.end > cell.start && textOf(cell).trim()) && <thead>{block(head, 0)}</thead>}<tbody>{rows.slice(1).map(block)}</tbody></table></div>;
      }
      case "row": return <tr key={key}>{node.children?.map(block)}</tr>;
      case "th": return <th key={key} scope="col" style={{ textAlign: node.align }} dir="auto">{kids()}</th>;
      case "td": return <td key={key} style={{ textAlign: node.align }} dir="auto">{kids()}</td>;
      default: return inline(node, key);
    }
  };
  return <div className="prose">{blocks.map(block)}</div>;
}

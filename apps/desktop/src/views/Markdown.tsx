import { useState } from "react";
import type { HTMLAttributes, ReactNode, RefAttributes } from "react";
import { isHttpUrl } from "../format";
import { Icon } from "../ui/index";
import { parseMarkdown, readable } from "./markdownSource";
import type { MarkdownNode } from "./markdownSource";
import "./markdown-syntax.css";

interface LinkActions {
  openUrl: (url: string) => void;
  openAttachment: (target: string) => void;
  openNote: (target: string) => boolean;
  editing?: boolean;
  /** Address the app serves this picture from. Without it pictures show as links. */
  picture?: (target: string) => string | null;
}

const slug = (text: string) => text.toLowerCase().trim().replace(/[^\p{L}\p{N}\s-]/gu, "").replace(/\s+/g, "-");

function decodeTarget(value: string): string | null {
  try { return decodeURIComponent(value); } catch { return null; }
}

function labelOf(node: MarkdownNode): string {
  return node.text ?? node.children?.map(labelOf).join("") ?? "";
}

/** Callouts the app draws in its own colour; any other kind reads as a note. */
export const calloutKind = (kind: string) => /^(?:warning|caution|danger|important|attention)$/.test(kind) ? "warning"
  : /^(?:tip|hint|success)$/.test(kind) ? "tip" : "note";
export const calloutName = (kind: string) => kind.charAt(0).toUpperCase() + kind.slice(1);

/** A picture that cannot be loaded gives way to its description. */
function Picture({ src, alt, title, instead }: { src: string; alt: string; title?: string; instead: ReactNode }) {
  const [missing, setMissing] = useState("");
  return missing === src ? instead : <img src={src} alt={alt} title={title} loading="lazy" decoding="async" onError={() => setMissing(src)} />;
}

export function Markdown({ source, actions, editor, projection }: {
  source: string; actions: LinkActions;
  editor?: HTMLAttributes<HTMLDivElement> & RefAttributes<HTMLDivElement>;
  projection?: { nodes: MarkdownNode[]; ids: Map<MarkdownNode, number> };
}) {
  const headings = new Map<string, number>();
  // Inside a link nothing else can be pressed.
  let linked = false;

  function render(node: MarkdownNode, key: number): ReactNode {
    const id = projection?.ids.get(node);
    const range = id === undefined ? {} : { "data-md-leaf": id };
    const children = () => node.children?.map(render);
    switch (node.kind) {
      case "text": case "opaque": case "soft":
        return id === undefined ? node.text : <span key={key} {...range}
          contentEditable={node.kind === "opaque" ? false : undefined}>{node.kind === "text" && !node.text ? "\u200b" : node.text}</span>;
      case "break": return <br key={key} {...range} />;
      case "em": return <em key={key}>{children()}</em>;
      case "strike": return <del key={key}>{children()}</del>;
      case "mark": return <mark key={key}>{children()}</mark>;
      case "wiki":
        if (editor) return <span key={key} {...range} contentEditable={false} className="editor-reference">{node.text}</span>;
        return linked ? <span key={key}>{node.text}</span>
          : <button key={key} type="button" className="markdown-link" role="link" onClick={() => actions.openNote(node.target!)}>{node.text}</button>;
      case "strong": return <strong key={key}>{children()}</strong>;
      case "code": return <code key={key}>{children()}</code>;
      case "pre": return <pre key={key} tabIndex={editor ? undefined : 0} aria-label="Code block"><code>{children()}</code></pre>;
      case "hr": return <hr key={key} {...range} contentEditable={editor ? false : undefined} />;
      case "p": return <p key={key} className={node.caption ? "caption" : undefined}>{children()}</p>;
      case "quote":
        if (node.callout) return <div key={key} className="callout" data-kind={calloutKind(node.callout)} role="note">
          <div className="callout-title">{node.title || calloutName(node.callout)}</div>{children()}</div>;
        return <blockquote key={key}>{children()}</blockquote>;
      case "ol": return <ol key={key} start={node.level}>{children()}</ol>;
      case "ul": return <ul key={key} className={node.children!.some((row) => row.checked !== undefined) ? "task-list" : undefined}>{children()}</ul>;
      case "li":
        if (node.checked === undefined) return <li key={key} value={node.level}>{children()}</li>;
        return <li key={key} value={node.level} className="task" data-done={node.checked}>
          <input type="checkbox" checked={node.checked} disabled aria-label={node.checked ? "Done" : "Not done"} />{children()}</li>;
      case "table": return <div className="markdown-scroll" key={key} tabIndex={editor ? undefined : 0}
        role="region" aria-label="Markdown table">
        <table>{(editor || node.children![0]!.children!.some((cell) => cell.end > cell.start)) && <thead>{render(node.children![0]!, 0)}</thead>}
          <tbody>{node.children!.slice(1).map(render)}</tbody></table>
      </div>;
      case "row": return <tr key={key}>{children()}</tr>;
      case "th": return <th scope="col" key={key} style={{ textAlign: node.align }}>{children()}</th>;
      case "td": return <td key={key} style={{ textAlign: node.align }}>{children()}</td>;
      case "heading": {
        const base = slug(labelOf(node));
        const count = headings.get(base) ?? 0;
        headings.set(base, count + 1);
        const levels = editor ? (["h1", "h2", "h3", "h4", "h5", "h6"] as const) : (["h3", "h4", "h5", "h6"] as const);
        const Tag = levels[Math.min(node.level!, levels.length) - 1]!;
        return <Tag key={key} id={"clip-heading-" + base + (count ? "-" + count : "")}>{children()}</Tag>;
      }
      case "link": case "image": {
        const target = node.target!;
        const image = node.kind === "image";
        const inside = linked;
        linked = true;
        const description = !image ? children() : node.text ? "Image: " + node.text : isHttpUrl(target) ? "Image" : "Image: attachment";
        linked = inside;
        const icon = image && <Icon name="image" />;
        if (editor) return <a key={key} {...range} data-md-target={target}
          data-md-image-source={image ? source.slice(node.start, node.end) : undefined} contentEditable={image ? false : undefined}
          data-md-close={source.slice(node.suffixStart, node.end)} title={node.title} className="editor-reference">
          {icon}{description}
        </a>;
        const reference = () => {
          if (inside) return <span key={key}>{icon}{description}</span>;
          if (isHttpUrl(target)) return <a key={key} href={target} title={node.title} className={image ? "attachment" : undefined}
            onClick={(event) => { event.preventDefault(); actions.openUrl(target); }}>{icon}{description}</a>;
          if (!image && /^#[^\s]+$/.test(target)) {
            const fragment = decodeTarget(target.slice(1));
            return fragment
              ? <a key={key} href={"#clip-heading-" + slug(fragment)} title={node.title}>{description}</a>
              : <span key={key}>{description}</span>;
          }
          const relative = decodeTarget(target);
          if (relative && !/^(?:[\/\\]|[a-z][a-z0-9+.-]*:)/i.test(relative) && !/[\u0000-\u001f]/.test(relative)) {
            return <button key={key} type="button" className="markdown-link" role="link" title={node.title}
              onClick={() => image ? actions.openAttachment(relative) : actions.openNote(relative)}>{icon}{description}</button>;
          }
          return <span key={key}>{description}</span>;
        };
        const shown = image ? actions.picture?.(target) : null;
        return shown ? <Picture key={key} src={shown} alt={node.text ?? ""} title={node.title} instead={reference()} /> : reference();
      }
    }
  }

  // Markdown text is rendered as React children. Only the parser's fixed break token produces a break element.
  return <div className="markdown" {...editor}>{(projection?.nodes ?? readable(parseMarkdown(source), source, !!actions.picture)).map(render)}</div>;
}

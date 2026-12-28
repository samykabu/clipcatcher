// The note editor on its own, to try it and for test-browser/editor.test.mjs. Not part of the app.
// ?theme=dark  ?note=arabic|long|empty|crlf|welcome  ?mode=source  ?plain (no callbacks from the app)
import { useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { EditorView } from "@codemirror/view";
import { NoteEditor } from "../src/editor";
import type { ClipChoice, CodeBlockPreview, NoteEditorHandle, PluginCommand } from "../src/editor";

const params = new URLSearchParams(location.search);
document.documentElement.dataset.theme = params.get("theme") ?? "light";

const welcome = `---
title: Cutting mat
tags: [paper, tools]
---

# Cutting mat

A **self-healing** mat keeps the *blade* sharp. Old advice said ~~glass~~; use ==soft PVC== and \`a steel ruler\`.
See [paper sizes](https://example.com/paper) and [[Blades|the blades note]].

## Before you cut

- [x] Fresh blade
- [ ] Mat on a flat table
- Check the grain
  - long grain folds cleanly

1. Measure twice
2. Cut once

> Measure twice, cut once.

> [!warning] Mind the blade
> Cut away from your hand.

| Size | Width | Height |
| --- | ---: | :---: |
| A4 | 210 | 297 |
| A5 | 148 | 210 |

\`\`\`js
const mat = { width: 450, height: 300 };
\`\`\`

\`\`\`diagram
Blade -> Paper -> Mat
\`\`\`

---

هذا نص عربي فيه **كلمة عريضة** و*مائلة* مع word واحدة بالإنجليزية.

![A green mat](attachments/mat.svg)
`;

const arabic = `# حصيرة القطع

هذه **حصيرة** تحمي الطاولة وتحافظ على *الشفرة* حادة مع word واحدة.

- [ ] شفرة جديدة
- [x] مسطرة فولاذية

| المقاس | العرض |
| --- | --- |
| A4 | 210 |

> قس مرتين واقطع مرة واحدة.
`;

const block = "## Section title\n\nSome **bold** text with a [link](https://example.com/a) and `code`, then more words to fill the line up nicely.\n\n- one item\n- two items with *emphasis*\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n```js\nconst a = 1;\n```\n\nنص عربي **عريض** للتجربة مع كلمات أخرى كثيرة.\n\n";
const notes: Record<string, string> = {
  welcome, arabic, empty: "", long: block.repeat(Math.ceil(200_000 / block.length)),
  crlf: "\ufeff---\r\ntitle: Windows\r\n---\r\n\r\n# Title\r\n\r\nOne line\nUnix line\rOld Mac line\r\n\r\n- a\r\n- b\r\n",
};

const clips: ClipChoice[] = [
  { title: "Paper sizes", detail: "Design / Reference", target: "../Reference/Paper%20sizes.md" },
  { title: "Blades and how to change them", detail: "Design / Tools", target: "Blades.md" },
  { title: "أحجام الورق", detail: "Design / Arabic", target: "../Arabic/paper.md" },
  { title: "Bookbinding glue", detail: "Craft", target: "../../Craft/Glue.md" },
];

const wait = (time: number, signal: AbortSignal) => new Promise<void>((resolve, reject) => {
  const timer = setTimeout(resolve, time);
  signal.addEventListener("abort", () => { clearTimeout(timer); reject(new Error("stopped")); });
});
const delay = Number(params.get("delay") ?? 0);
const commands: PluginCommand[] = [
  { id: "shout.upper", plugin: { id: "shout", name: "Shout" }, label: "Upper case", icon: "heading", keywords: "capitals كبير", places: ["toolbar", "slash"], input: "selection",
    async run({ text, signal }) { await wait(delay, signal); return text ? { edit: { replace: text.toUpperCase() } } : { nothing: "Select some text to shout." }; } },
  { id: "diagrams.make", plugin: { id: "diagrams", name: "Diagrams" }, label: "Diagram", icon: "diagram", keywords: "boxes arrows رسم", places: ["toolbar", "slash"], input: "selection",
    async run({ text, signal }) { await wait(delay, signal); return { edit: { insertAfter: "```diagram\n" + (text || "Start -> End") + "\n```" } }; } },
  { id: "count.words", plugin: { id: "count", name: "Word count" }, label: "Count words", places: ["toolbar"], input: "document",
    async run({ text }) { return { nothing: text.trim().split(/\s+/).filter(Boolean).length + " words in this note." }; } },
  { id: "broken.fail", plugin: { id: "broken", name: "Broken" }, label: "Always fails", places: ["slash"], input: "block",
    async run() { return { error: "Line 3 has no arrow." }; } },
];

const escape = (text: string) => text.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]!);
const drawing = (code: string) => {
  const parts = code.split("->").map((part) => part.trim()).filter(Boolean).slice(0, 6);
  const width = 132, gap = 44, total = Math.max(1, parts.length) * (width + gap) - gap + 4;
  return `<svg viewBox="0 0 ${total} 60" style="max-width:${total}px;display:block;width:100%" role="img" aria-label="Diagram: ${escape(parts.join(", then "))}">` + parts.map((part, i) =>
    `<rect x="${2 + i * (width + gap)}" y="8" width="${width}" height="44" rx="8" fill="none" stroke="currentColor"/><text x="${2 + i * (width + gap) + width / 2}" y="35" text-anchor="middle" fill="currentColor" font-size="12">${escape(part.slice(0, 16))}</text>`
    + (i ? `<path d="M${i * (width + gap) - gap + 6} 30h${gap - 12}m-6-5 6 5-6 5" fill="none" stroke="currentColor"/>` : "")).join("") + "</svg>";
};
// A stand-in for the app's sandboxed frame.
const previews: CodeBlockPreview[] = [{ language: "diagram", plugin: { id: "diagrams", name: "Diagrams" },
  mount(element, code) {
    element.innerHTML = drawing(code);
    return { update(next) { element.innerHTML = drawing(next); }, destroy() { element.replaceChildren(); } };
  } }];

const picture = "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="320" height="120"><rect width="320" height="120" fill="#0d6b52"/><path d="M0 40h320M0 80h320M80 0v120M160 0v120M240 0v120" stroke="#fff5"/></svg>');

function Page() {
  const editor = useRef<NoteEditorHandle>(null);
  const [note, setNote] = useState(params.get("note") ?? "welcome");
  const [dirty, setDirty] = useState(false);
  const [saved, setSaved] = useState("");
  const [theme, setTheme] = useState(document.documentElement.dataset.theme!);
  const plain = params.has("plain");
  Object.assign(window, { editor, notes, cfeView: () => EditorView.findFromDOM(document.querySelector<HTMLElement>(".cm-editor")!) });
  const save = () => { setSaved(editor.current!.getValue()); editor.current!.markSaved(); };
  return <>
    <div className="dev">
      <label>Note <select value={note} onChange={(event) => setNote(event.target.value)}>{Object.keys(notes).map((name) => <option key={name}>{name}</option>)}</select></label>
      <button type="button" onClick={() => { const next = theme === "dark" ? "light" : "dark"; document.documentElement.dataset.theme = next; setTheme(next); }}>Theme: {theme}</button>
      <span id="dirty">{dirty ? "dirty" : "clean"}</span>
      <span id="saved" hidden>{saved}</span>
    </div>
    <div className="host">
      <NoteEditor ref={editor} value={notes[note] ?? ""} defaultMode={params.get("mode") === "source" ? "source" : "visual"}
        showProperties={params.has("properties")} placeholder="Write here. Type / to insert things."
        header={<div className="head"><h1 dir="auto">{note === "arabic" ? "حصيرة القطع" : "Cutting mat"}</h1><p>Properties are drawn here by the app.</p></div>}
        actions={<><button type="button" className="cfe-btn cfe-sm" onClick={() => setNote(note)}>Cancel</button>
          <button type="button" className="cfe-btn cfe-sm cfe-pri" id="save" data-tip="Save to the file" data-key="Ctrl+S" onClick={save}>Save</button></>}
        onDirtyChange={setDirty} onSave={save}
        pictures={plain ? undefined : { resolve: (target) => target.startsWith("attachments/") ? picture : /^https?:/.test(target) ? target : null,
          pick: async () => ({ target: "attachments/chosen.svg", alt: "A chosen picture" }),
          store: async (file) => ({ target: "attachments/" + file.name, alt: "" }) }}
        findClips={plain ? undefined : async (query) => clips.filter((clip) => clip.title.toLowerCase().includes(query.toLowerCase()))}
        openLink={(target) => { (window as unknown as { opened: string }).opened = target; }}
        commands={plain ? undefined : commands} codeBlockPreviews={plain ? undefined : previews}
        onManagePlugins={plain ? undefined : () => { (window as unknown as { managed: boolean }).managed = true; }} />
    </div>
  </>;
}

createRoot(document.getElementById("root")!).render(<Page />);

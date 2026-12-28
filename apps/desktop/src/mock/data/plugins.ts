// Installed plugins, the catalog and the agent keys of the sample app.
import type { Field, Permission, PermissionSet, PluginCommand, PluginUpdate, PreviewSpec, Review } from "../../api/contract/plugins";
import type { AgentKeyRec, CatalogRec, PluginRec } from "../engine/types";

const DAY = 86400;

const CAN: Record<string, string> = {
  "clips.read": "Read the clips you hand to it",
  "clips.write": "Change the text of the clip you are editing",
  "files.export": "Write a file where you choose",
  "network": "Reach the websites listed below",
  "panel": "Show a panel beside your clips",
  "index.read": "Read titles and tags of your clips",
};
const perm = (capability: string): Permission => ({ capability, text: CAN[capability] ?? capability });
const permissions = (caps: string[], hosts: string[] | null = null): PermissionSet => ({
  can: caps.map(perm),
  cannot: ["Read other vaults", "Read your passphrase or keys", ...(hosts === null ? ["Use the internet"] : [])],
  hosts,
  canSendOut: hosts !== null && caps.some((c) => c === "clips.read" || c === "index.read"),
});

type Base = Pick<PluginRec, "id" | "name" | "publisher" | "category" | "version" | "summary" | "icon"> & Partial<PluginRec>;
function plugin(now: number, p: Base): PluginRec {
  return {
    bundled: false, source: "catalog", sizeBytes: 180_000 + p.name.length * 9_100, updatedAt: now - 40 * DAY,
    review: { level: "checked", version: p.version }, enabled: true, problem: null, revoked: false,
    writeUp: `# ${p.name}\n\n${p.summary}\n\nIt works on the clip in front of you and keeps nothing for itself.\n`,
    homepage: `https://plugins.example/${p.id}`, licence: "MIT", permissions: permissions(["clips.read"]), commands: [],
    contributions: [], pinned: [], settings: [], values: {}, settingsReset: [], options: [], previews: [],
    pendingUpdate: null, nextUpdate: null, ...p,
  };
}
const command = (name: string, title: string, input: PluginCommand["input"], output: PluginCommand["output"], more: Partial<PluginCommand> = {}): PluginCommand =>
  ({ name, title, description: null, input, output, options: [], preview: null, ...more });

const PDF_OPTIONS: Field[] = [
  { key: "paper", type: "choice", label: "Paper", default: "A4", choices: [{ value: "A4", label: "A4" }, { value: "Letter", label: "Letter" }], remember: true },
  { key: "cover", type: "toggle", label: "Cover page", default: true, remember: true },
  { key: "pictures", type: "toggle", label: "Pictures", default: true, remember: true },
];
const DIAGRAM_OPTIONS: Field[] = [
  { key: "kind", type: "choice", label: "Kind", default: "flow", choices: [{ value: "flow", label: "Flow" }, { value: "sequence", label: "Sequence" }, { value: "tree", label: "Tree" }], remember: true },
  { key: "direction", type: "choice", label: "Direction", default: "down", choices: [{ value: "down", label: "Top to bottom" }, { value: "right", label: "Left to right" }], showWhen: { kind: "flow" }, remember: true },
  { key: "labels", type: "toggle", label: "Labels on arrows", default: true },
];
const DIAGRAM_SETTINGS: Field[] = [
  { key: "style", type: "choice", label: "Drawing style", default: "plain", choices: [{ value: "plain", label: "Plain" }, { value: "hand", label: "Hand drawn" }], scope: "app" },
  { key: "accent", type: "colour", label: "Accent colour", default: "#2f6f73", scope: "app" },
  { key: "maxNodes", type: "number", label: "Largest diagram", help: "Boxes in one diagram.", default: 40, min: 5, max: 200, step: 5, scope: "app" },
  { key: "caption", type: "text", label: "Caption under diagrams", default: "", maxLength: 80, scope: "vault" },
];
const preview = (id: string, format: PreviewSpec["format"], shape: PreviewSpec["shape"], emptyText: string | null, paper = false): PreviewSpec =>
  ({ id, format, shape, emptyText, paper });

const DIAGRAMS_UPDATE: PluginUpdate = {
  version: "1.0.0",
  newHosts: ["fonts.diagrams.example"],
  more: [{ capability: "network", text: "Reach a new website: fonts.diagrams.example" }],
  changes: ["Hand-drawn style", "A new setting for fonts", "Faster drawing of large diagrams"],
  canSendOut: true,
};
/** The site the Diagrams update newly asks for. */
export const DIAGRAMS_NEW_HOST = "fonts.diagrams.example";

export function samplePlugins(now: number): PluginRec[] {
  const reviewed = (version: string): Review => ({ level: "checked", version });
  return [
    plugin(now, {
      id: "clip-to-pdf", name: "Clip to PDF", publisher: "ClipCatcher", bundled: true, source: "bundled", category: "Export",
      version: "1.2.0", summary: "Save one clip or a whole folder as a PDF.", icon: "file-pdf", review: reviewed("1.2.0"),
      homepage: null, permissions: permissions(["clips.read", "files.export"]),
      commands: [command("save-pdf", "Save as PDF", "clips", "pdf", { options: ["paper", "cover", "pictures"], preview: "page" })],
      contributions: [
        { place: "export", command: "save-pdf", title: "Save as PDF", icon: "file-pdf", keywords: ["pdf", "print", "export"], input: "clips", output: "pdf", hasOptions: true, preview: "page", key: "pdf" },
        { place: "clipToolbar", command: "save-pdf", title: "Save as PDF", icon: "file-pdf", keywords: ["pdf"], input: "clip", output: "pdf", hasOptions: true, preview: "page", key: null },
        { place: "folderMenu", command: "save-pdf", title: "Save folder as PDF", icon: "file-pdf", keywords: ["pdf"], input: "clips", output: "pdf", hasOptions: true, preview: "page", key: null },
      ],
      pinned: ["clipToolbar/save-pdf"], options: PDF_OPTIONS, previews: [preview("page", "html", "page", "Nothing to show yet.", true)],
    }),
    plugin(now, {
      id: "diagrams", name: "Diagrams", publisher: "Mara Lindt", category: "Editor", version: "0.9.2",
      summary: "Turn a short list into a diagram, inside the clip.", icon: "diagram", review: reviewed("0.9.2"),
      permissions: permissions(["clips.read", "clips.write", "network"], ["diagrams.example"]),
      commands: [
        command("make-diagram", "Make a diagram", "selection", "edit", { description: "Draws the selected lines as boxes and arrows.", options: ["kind", "direction", "labels"], preview: "diagram" }),
        command("tidy-diagram", "Tidy this diagram", "block", "edit"),
      ],
      contributions: [
        { place: "editorToolbar", command: "make-diagram", title: "Make a diagram", icon: "diagram", keywords: ["diagram", "flow", "chart"], input: "selection", output: "edit", hasOptions: true, preview: "diagram", key: null },
        { place: "slashMenu", command: "make-diagram", title: "Diagram", icon: "diagram", keywords: ["diagram", "draw"], input: "selection", output: "edit", hasOptions: true, preview: "diagram", key: null },
        { place: "codeBlocks", command: "tidy-diagram", title: "Tidy this diagram", icon: "diagram", keywords: ["diagram"], input: "block", output: "edit", hasOptions: false, preview: "diagram", key: "diagram" },
        { place: "commandPalette", command: "make-diagram", title: "Diagrams: make a diagram", icon: "diagram", keywords: ["diagram"], input: "selection", output: "edit", hasOptions: true, preview: "diagram", key: null },
      ],
      pinned: ["editorToolbar/make-diagram"], settings: DIAGRAM_SETTINGS, values: { style: "plain", accent: "#2f6f73", maxNodes: 40 },
      options: DIAGRAM_OPTIONS, previews: [preview("diagram", "svg", "wide", "Select a few lines to draw.")],
      pendingUpdate: DIAGRAMS_UPDATE,
    }),
    plugin(now, {
      id: "related-clips", name: "Related clips", publisher: "Okafor Labs", category: "Panels", version: "2.1.0",
      summary: "A panel with clips that share words with the open one.", icon: "panel", review: { level: "automatic", version: "2.0.0" },
      permissions: permissions(["clips.read", "index.read", "panel"]),
      commands: [command("find-related", "Find related clips", "clip", "none")],
      contributions: [
        { place: "sidebarPanel", command: "find-related", title: "Related clips", icon: "panel", keywords: ["related", "similar"], input: "clip", output: "none", hasOptions: false, preview: null, key: "related" },
        { place: "commandPalette", command: "find-related", title: "Related clips: find", icon: "panel", keywords: ["related"], input: "clip", output: "none", hasOptions: false, preview: null, key: null },
      ],
      settings: [{ key: "count", type: "number", label: "How many to show", default: 5, min: 1, max: 20, step: 1, scope: "app" }], values: { count: 5 },
    }),
    plugin(now, {
      id: "word-goals", name: "Word goals", publisher: "Okafor Labs", category: "Editor", version: "1.4.1",
      summary: "A daily word count for your own notes.", icon: "target", enabled: false, problem: "failed_to_start",
      permissions: permissions(["clips.read", "panel"]),
      commands: [command("show-goal", "Show today's count", "document", "none")],
      contributions: [{ place: "sidebarPanel", command: "show-goal", title: "Word goals", icon: "target", keywords: ["words", "goal"], input: "document", output: "none", hasOptions: false, preview: null, key: "goals" }],
    }),
    plugin(now, {
      id: "citations", name: "Citations", publisher: "Readwell", category: "Editor", version: "1.1.0",
      summary: "Add a source line under a quote, and export a reading list.", icon: "quote",
      permissions: permissions(["clips.read", "clips.write", "files.export"]),
      commands: [command("cite", "Cite the source", "selection", "edit"), command("export-list", "Export reading list", "clips", "file")],
      contributions: [
        { place: "editorToolbar", command: "cite", title: "Cite the source", icon: "quote", keywords: ["cite", "source"], input: "selection", output: "edit", hasOptions: false, preview: null, key: null },
        { place: "export", command: "export-list", title: "Reading list (text)", icon: "quote", keywords: ["list", "bibliography"], input: "clips", output: "file", hasOptions: false, preview: null, key: "txt" },
      ],
      settings: [{ key: "format", type: "choice", label: "Format", default: "plain", choices: [{ value: "plain", label: "Plain" }, { value: "apa", label: "APA" }], scope: "app" }], values: { format: "plain" },
      nextUpdate: { version: "1.2.0", more: [], changes: ["Chicago format"], canSendOut: false },
    }),
    plugin(now, {
      id: "note-templates", name: "Note templates", publisher: "Juno Park", category: "Editor", version: "0.6.0",
      summary: "Start a note from a template you wrote once.", icon: "template", review: { level: "automatic", version: "0.6.0" },
      permissions: permissions(["clips.write"]),
      commands: [command("insert-template", "Insert a template", "none", "edit", { options: ["template"] })],
      contributions: [{ place: "slashMenu", command: "insert-template", title: "Template", icon: "template", keywords: ["template", "meeting", "journal"], input: "none", output: "edit", hasOptions: true, preview: null, key: null }],
      options: [{ key: "template", type: "choice", label: "Template", default: "journal", choices: [{ value: "journal", label: "Journal" }, { value: "meeting", label: "Meeting" }, { value: "book", label: "Book notes" }], remember: true }],
      settings: [{ key: "folder", type: "folder", label: "Where new notes go", default: "Inbox", scope: "vault" }],
    }),
  ];
}

const CATALOG: [id: string, name: string, publisher: string, category: string, version: string, summary: string, caps: string[], hosts: string[] | null, level: Review["level"] | null][] = [
  ["highlighter", "Highlighter", "Readwell", "Editor", "2.0.1", "Mark passages in colours and list them at the end.", ["clips.read", "clips.write"], null, "checked"],
  ["text-from-pictures", "Text from pictures", "Okafor Labs", "Editor", "0.8.0", "Read the text in a picture and put it under it.", ["clips.read", "clips.write"], null, "automatic"],
  ["clip-to-epub", "Clip to EPUB", "Mara Lindt", "Export", "1.3.2", "Save clips as a book for an e-reader.", ["clips.read", "files.export"], null, "checked"],
  ["daily-note", "Daily note", "Juno Park", "Editor", "1.0.4", "One note a day, opened with one key.", ["clips.write"], null, "checked"],
  ["duplicate-finder", "Duplicate finder", "Okafor Labs", "Panels", "0.4.0", "Find clips saved twice.", ["index.read", "panel"], null, "automatic"],
  ["read-aloud", "Read aloud", "Voicewell", "Panels", "1.1.0", "Listen to a clip with the voices of this computer.", ["clips.read", "panel"], null, "checked"],
  ["reading-stats", "Reading stats", "Readwell", "Panels", "0.9.0", "How much you saved and read each week.", ["index.read", "panel"], null, null],
  ["archive-link", "Archive link", "Tidewater", "Export", "1.2.0", "Ask a web archive to keep a copy of the page.", ["clips.read", "network"], ["archive.example"], "checked"],
  ["citations", "Citations", "Readwell", "Editor", "1.2.0", "Add a source line under a quote, and export a reading list.", ["clips.read", "clips.write", "files.export"], null, "checked"],
  ["note-templates", "Note templates", "Juno Park", "Editor", "0.6.0", "Start a note from a template you wrote once.", ["clips.write"], null, "automatic"],
  ["diagrams", "Diagrams", "Mara Lindt", "Editor", "1.0.0", "Turn a short list into a diagram, inside the clip.", ["clips.read", "clips.write", "network"], ["diagrams.example", "fonts.diagrams.example"], "checked"],
  ["related-clips", "Related clips", "Okafor Labs", "Panels", "2.1.0", "A panel with clips that share words with the open one.", ["clips.read", "index.read", "panel"], null, "automatic"],
  ["word-goals", "Word goals", "Okafor Labs", "Editor", "1.4.1", "A daily word count for your own notes.", ["clips.read", "panel"], null, "automatic"],
];

export function sampleCatalog(now: number): CatalogRec[] {
  return CATALOG.map(([id, name, publisher, category, version, summary, caps, hosts, level], i) => {
    const set = permissions(caps, hosts);
    return {
      id, name, publisher, summary, category, version, sizeBytes: 140_000 + i * 37_000, updatedAt: now - (i * 9 + 3) * DAY,
      review: level ? { level, version } : null, canSendOut: set.canSendOut,
      writeUp: `# ${name}\n\n${summary}\n\n## How it works\n\nIt adds one command. Nothing runs until you use it.\n`,
      licence: i % 3 === 0 ? "Apache-2.0" : "MIT", sourceUrl: `https://code.example/${id}`, permissions: set,
      changes: ["Small fixes", "Works with the new editor"],
    };
  });
}

/**
 * Four keys. The first two are from before folders could be chosen and keep all normal folders. "Claude Code" names a
 * locked protected folder. "Reading assistant" names a folder that was protected later (it left the key), one that is
 * gone, and two folders of the second vault.
 */
export function sampleAgentKeys(now: number, vaults: string[]): AgentKeyRec[] {
  const [first = "", second = ""] = vaults;
  const all = (vaultId: string) => ({ vaultId, mode: "all" as const, memory: false, folders: [] });
  return [
    { id: "key-vscode", name: "VS Code on this PC", acts: ["read_clips", "search"], hint: "9f2c", createdAt: now - 30 * DAY, lastUsedAt: now - 3 * 3600, vaults: [first], scopes: [all(first)] },
    { id: "key-helper", name: "Notes helper", acts: ["read_clips", "search", "save_clips"], hint: "b71e", createdAt: now - 12 * DAY, lastUsedAt: null, vaults: [first, second], scopes: [all(first), all(second)] },
    {
      id: "key-claude", name: "Claude Code", acts: ["read_clips", "search"], hint: "4ad0", createdAt: now - 2 * DAY, lastUsedAt: now - 1200, vaults: [first],
      scopes: [{ vaultId: first, mode: "only", memory: false, folders: [{ path: "Tech", as: "normal" }, { path: "Private", as: "locked" }] }],
    },
    {
      id: "key-reading", name: "Reading assistant", acts: ["read_clips", "search", "save_clips"], hint: "c3e8", createdAt: now - 40 * DAY, lastUsedAt: now - 5 * DAY, vaults: [first, second],
      scopes: [
        { vaultId: first, mode: "only", memory: true, folders: [{ path: "Recipes", as: "normal" }, { path: "Family", as: "normal" }, { path: "Old notes", as: "normal" }] },
        { vaultId: second, mode: "only", memory: false, folders: [{ path: "Clients", as: "normal" }, { path: "Standards", as: "normal" }] },
      ],
    },
  ];
}

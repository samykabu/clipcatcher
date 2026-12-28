// Installed plugins: list, page, permission per vault, updates, settings, places, runs and previews.
import type {
  Contribution, Field, FieldValues, Place, PluginDetail, PluginPreview, PluginState, PluginSummary, RunInput, RunResult,
} from "../../api/contract/plugins";
import type { PluginFailure } from "../../api/contract/common";
import { MOCK_MARKER } from "../marker.ts";
import type { SomeHandlers } from "../engine/ctx";
import { sleep } from "../engine/session.ts";
import type { PluginRec, VaultRec, World } from "../engine/types";
import { fail, isText, lastPart, slug } from "../engine/util.ts";
import { dataOf, findVault, keepUndo, newId, nowS, open, takeUndo } from "../engine/world.ts";

export const PLACES: Place[] = [
  "editorToolbar", "slashMenu", "clipToolbar", "folderMenu", "commandPalette", "sidebarPanel", "export", "codeBlocks",
];
/** How long a plugin command takes, in milliseconds. */
export const RUN_MS = 120;

export function pluginOf(w: World, id: unknown): PluginRec {
  return w.plugins.find((p) => p.id === id) ?? fail("not_found", "That plugin is not installed.");
}

function allowedIn(p: PluginRec, v: VaultRec | undefined): boolean {
  return !!v && !v.locked && Object.prototype.hasOwnProperty.call(v.allow, p.id);
}

function stateOf(p: PluginRec, v: VaultRec | undefined): PluginState {
  if (p.revoked) return "revoked";
  if (p.problem) return "problem";
  if (!p.enabled) return "off";
  if (v && !v.locked && !allowedIn(p, v)) return "needs_permission";
  if (p.pendingUpdate && p.pendingUpdate.more.length > 0) return "update_needs_permission";
  return "on";
}

export function summaryOfPlugin(p: PluginRec, v: VaultRec | undefined): PluginSummary {
  return {
    id: p.id, name: p.name, publisher: p.publisher, bundled: p.bundled, source: p.source, category: p.category,
    version: p.version, summary: p.summary, icon: p.icon, sizeBytes: p.sizeBytes, updatedAt: p.updatedAt, review: p.review,
    enabled: p.enabled, allowedHere: allowedIn(p, v), state: stateOf(p, v), problem: p.problem,
    update: p.pendingUpdate ? { version: p.pendingUpdate.version, wantsMore: p.pendingUpdate.more.length > 0 } : null,
  };
}

function offered(p: PluginRec, v: VaultRec | undefined): Contribution[] {
  return p.contributions.map((c) => ({
    ...c, pluginId: p.id, pluginName: p.name, pinned: p.pinned.includes(`${c.place}/${c.command}`),
    ready: p.enabled && allowedIn(p, v),
  }));
}

function byPlace(list: Contribution[]): Record<Place, Contribution[]> {
  const out = Object.fromEntries(PLACES.map((place) => [place, [] as Contribution[]])) as Record<Place, Contribution[]>;
  for (const c of list) out[c.place].push(c);
  return out;
}

function defaults(fields: Field[]): FieldValues {
  const out: FieldValues = {};
  for (const f of fields) if (f.default !== undefined && f.type !== "info") out[f.key] = f.default;
  return out;
}

function valuesOf(w: World, p: PluginRec, v: VaultRec | undefined): FieldValues | null {
  const vaultFields = p.settings.filter((f) => f.scope === "vault");
  const app: FieldValues = { ...defaults(p.settings.filter((f) => f.scope !== "vault")), ...p.values };
  if (!vaultFields.length || !v) return app;
  if (v.locked) return null;
  return { ...app, ...defaults(vaultFields), ...(dataOf(w, v).pluginValues[p.id] ?? {}) };
}

export function detailOf(w: World, p: PluginRec, v: VaultRec | undefined): PluginDetail {
  return {
    ...summaryOfPlugin(p, v), writeUp: p.writeUp, homepage: p.homepage, licence: p.licence, permissions: p.permissions,
    allowances: w.vaults.map((x) => ({
      vaultId: x.id, vaultName: x.name, allowedAt: x.locked ? null : x.allow[p.id]?.allowedAt ?? null, locked: x.locked,
    })),
    commands: p.commands, places: byPlace(offered(p, v)), settings: p.settings, settingValues: valuesOf(w, p, v),
    settingsReset: p.settingsReset, options: p.options,
    rememberedOptions: v && !v.locked ? dataOf(w, v).rememberedOptions[p.id] ?? {} : {}, previews: p.previews,
    pendingUpdate: p.pendingUpdate,
  };
}

function announce(w: World, pluginId: string | null): void {
  w.bus.emit("plugins-changed", { pluginId });
}

function sameSet(a: readonly string[] | undefined, b: readonly string[]): boolean {
  const given = Array.isArray(a) ? a : [];
  return given.length === b.length && b.every((x) => given.includes(x));
}

function wrongValue(field: Field, value: unknown): boolean {
  switch (field.type) {
    case "toggle": return typeof value !== "boolean";
    case "number": return typeof value !== "number" || !Number.isFinite(value) || (field.min !== undefined && value < field.min) || (field.max !== undefined && value > field.max);
    case "choice": return !(field.choices ?? []).some((c) => c.value === value);
    case "colour": return typeof value !== "string" || !/^#[0-9a-f]{6}$/i.test(value);
    case "info": return true;
    default: return typeof value !== "string" || (field.maxLength !== undefined && value.length > field.maxLength);
  }
}

function refuse(pluginId: string, reason: PluginFailure, message: string): never {
  return fail(reason === "needs_permission" ? "not_allowed" : "plugin_failed", message, { kind: "plugin", pluginId, reason });
}

/** The checks before a plugin may run or draw in the open vault. */
function ready(p: PluginRec, v: VaultRec): void {
  if (p.revoked) refuse(p.id, "revoked", "This plugin was withdrawn and cannot run.");
  if (!p.enabled) refuse(p.id, "off", "This plugin is turned off.");
  if (!allowedIn(p, v)) refuse(p.id, "needs_permission", "This plugin is not allowed in this vault yet.");
}

function textOf(input: RunInput | undefined): string {
  return input && (input.kind === "selection" || input.kind === "block" || input.kind === "document") ? String(input.text ?? "") : "";
}

function lines(text: string): string[] {
  return text.split(/\r?\n/).map((l) => l.replace(/^[-*\d.\s]+/, "").trim()).filter(Boolean);
}

const esc = (s: string): string => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

function diagramSvg(rows: string[], accent: string): string {
  const boxes = rows.slice(0, 8).map((row, i) =>
    `<rect x="20" y="${20 + i * 56}" width="220" height="36" rx="6" fill="none" stroke="${accent}"/>`
    + `<text x="130" y="${43 + i * 56}" text-anchor="middle" font-size="13">${esc(row.slice(0, 28))}</text>`
    + (i > 0 ? `<line x1="130" y1="${i * 56}" x2="130" y2="${20 + i * 56}" stroke="${accent}"/>` : ""));
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 260 ${rows.slice(0, 8).length * 56 + 20}" data-made-by="${MOCK_MARKER}">${boxes.join("")}</svg>`;
}

export const plugins = {
  plugins_list: (input, w) => w.plugins.map((p) => summaryOfPlugin(p, findVault(w, input.vaultId))),
  plugin_get: (input, w) => detailOf(w, pluginOf(w, input.pluginId), findVault(w, input.vaultId)),

  plugin_add_folder(input, w) {
    if (!isText(input.folder)) fail("invalid_input", "Choose the plugin's folder.", { kind: "field", field: "folder" });
    const name = lastPart(input.folder);
    const id = slug(name);
    if (w.pluginFolders.includes(input.folder) || w.plugins.some((p) => p.id === id)) fail("already_exists", "That plugin is already installed.");
    const p: PluginRec = {
      id, name: name.replace(/[-_]+/g, " ").replace(/^\w/, (c) => c.toUpperCase()), publisher: "From a folder", bundled: false,
      source: "folder", category: "Editor", version: "0.0.1", summary: "A plugin added from a folder on this computer.",
      icon: "plugin", sizeBytes: 48_000, updatedAt: nowS(w), review: null, enabled: false, problem: null, revoked: false,
      writeUp: "This plugin was added from a folder. Nobody has checked it.", homepage: null, licence: null,
      permissions: { can: [{ capability: "clips.read", text: "Read the clips you hand to it" }], cannot: ["Read other vaults", "Use the internet"], hosts: null, canSendOut: false },
      commands: [{ name: "run", title: "Run", description: null, input: "document", output: "none", options: [], preview: null }],
      contributions: [{ place: "commandPalette", command: "run", title: `${name}: run`, icon: "plugin", keywords: [name], input: "document", output: "none", hasOptions: false, preview: null, key: null }],
      pinned: [], settings: [], values: {}, settingsReset: [], options: [], previews: [], pendingUpdate: null, nextUpdate: null,
    };
    w.plugins.push(p);
    w.pluginFolders.push(input.folder);
    announce(w, p.id);
    return summaryOfPlugin(p, undefined);
  },

  plugin_set_enabled(input, w) {
    const p = pluginOf(w, input.pluginId);
    if (input.enabled) {
      if (p.revoked) refuse(p.id, "revoked", "This plugin was withdrawn and cannot be turned on.");
      if (p.problem) refuse(p.id, "crashed", "This plugin could not start.");
      // As the hub: a plugin is turned on only after the open vault has allowed it.
      const here = findVault(w, w.openVaultId);
      if (here && !here.locked && !allowedIn(p, here)) refuse(p.id, "needs_permission", "Allow this plugin in this vault first.");
    }
    p.enabled = Boolean(input.enabled);
    announce(w, p.id);
    return summaryOfPlugin(p, undefined);
  },

  plugin_delete(input, w) {
    const p = pluginOf(w, input.pluginId);
    if (p.bundled) fail("not_allowed", "This plugin is part of the app and cannot be removed.");
    const at = w.plugins.indexOf(p);
    const allowed = w.vaults.filter((v) => v.allow[p.id]).map((v) => ({ v, a: v.allow[p.id] as VaultRec["allow"][string] }));
    w.plugins.splice(at, 1);
    for (const { v } of allowed) delete v.allow[p.id];
    const undo = keepUndo(w, "plugin", null, () => {
      w.plugins.splice(Math.min(at, w.plugins.length), 0, p);
      for (const { v, a } of allowed) v.allow[p.id] = a;
      announce(w, p.id);
      return summaryOfPlugin(p, undefined);
    });
    announce(w, p.id);
    return { undo };
  },
  plugin_delete_undo: (input, w) => takeUndo<PluginSummary>(w, input.token, "plugin", null),

  plugin_allow(input, w) {
    const { v } = open(w);
    const p = pluginOf(w, input.pluginId);
    if (!sameSet(input.capabilities, p.permissions.can.map((c) => c.capability)) || !sameSet(input.hosts, p.permissions.hosts ?? [])) {
      fail("conflict", "This plugin asks for something else now. Look at it again.", { kind: "conflict", revision: null });
    }
    v.allow[p.id] = { allowedAt: nowS(w), keep: input.keep === "once" ? "once" : "always" };
    announce(w, p.id);
    return detailOf(w, p, v);
  },
  plugin_take_back(input, w) {
    const { v } = open(w);
    const p = pluginOf(w, input.pluginId);
    delete v.allow[p.id];
    announce(w, p.id);
    return detailOf(w, p, v);
  },

  plugin_update_check(input, w) {
    const list = input.pluginId === undefined ? w.plugins : [pluginOf(w, input.pluginId)];
    for (const p of list) {
      if (!p.nextUpdate) continue;
      p.pendingUpdate = p.nextUpdate;
      p.nextUpdate = null;
      announce(w, p.id);
    }
    return list.filter((p) => p.pendingUpdate).map((p) => summaryOfPlugin(p, undefined));
  },

  plugin_update(input, w) {
    const p = pluginOf(w, input.pluginId);
    const update = p.pendingUpdate ?? fail("not_found", "There is no update for this plugin.");
    const v = findVault(w, input.vaultId);
    if (update.more.length > 0) {
      const wanted = [...new Set([...p.permissions.can.map((c) => c.capability), ...update.more.map((m) => m.capability)])];
      const more = input.allowMore;
      if (!more || more.pluginId !== p.id || !sameSet(more.capabilities, wanted)) {
        refuse(p.id, "needs_permission", "This update asks for more. Allow it first.");
      }
      const hosts = Array.isArray(more?.hosts) ? more.hosts.filter((h) => typeof h === "string") : [];
      for (const m of update.more) if (!p.permissions.can.some((c) => c.capability === m.capability)) p.permissions.can.push(m);
      p.permissions.hosts = [...new Set([...(p.permissions.hosts ?? []), ...hosts])];
      p.permissions.cannot = p.permissions.cannot.filter((c) => c !== "Use the internet");
      const target = findVault(w, more?.vaultId);
      if (target && !target.locked) target.allow[p.id] = { allowedAt: nowS(w), keep: more?.keep === "once" ? "once" : "always" };
    }
    p.permissions.canSendOut = p.permissions.canSendOut || update.canSendOut;
    p.version = update.version;
    p.review = p.review ? { ...p.review, version: update.version } : null;
    p.updatedAt = nowS(w);
    p.pendingUpdate = null;
    p.settingsReset = [];
    announce(w, p.id);
    return detailOf(w, p, v);
  },

  plugin_settings_set(input, w) {
    const p = pluginOf(w, input.pluginId);
    const v = findVault(w, input.vaultId);
    const values = input.values && typeof input.values === "object" ? input.values : {};
    const app: FieldValues = {};
    const inVault: FieldValues = {};
    for (const [key, value] of Object.entries(values)) {
      const field = p.settings.find((f) => f.key === key);
      if (!field || wrongValue(field, value)) return fail("invalid_input", "That setting does not fit this plugin.", { kind: "field", field: key });
      if (field.scope === "vault") inVault[key] = value;
      else app[key] = value;
    }
    if (Object.keys(inVault).length) {
      if (!v) return fail("invalid_input", "No vault was named for this setting.", { kind: "field", field: "vaultId" });
      if (v.locked) fail("vault_locked", "This vault is locked.");
      const d = dataOf(w, v);
      d.pluginValues[p.id] = { ...(d.pluginValues[p.id] ?? {}), ...inVault };
    }
    Object.assign(p.values, app);
    p.settingsReset = p.settingsReset.filter((k) => !(k in values));
    announce(w, p.id);
    return valuesOf(w, p, v) ?? { ...p.values };
  },

  plugin_options_remember(input, w) {
    const { d } = open(w);
    const p = pluginOf(w, input.pluginId);
    if (input.values === null || input.values === undefined) delete d.rememberedOptions[p.id];
    else d.rememberedOptions[p.id] = { ...input.values };
    return null;
  },

  contributions(_input, w) {
    const { v } = open(w);
    return byPlace(w.plugins.filter((p) => p.enabled && !p.revoked && !p.problem).flatMap((p) => offered(p, v)));
  },

  contribution_pin(input, w) {
    const p = pluginOf(w, input.pluginId);
    if (!p.contributions.some((c) => c.place === input.place && c.command === input.command)) fail("not_found", "That command is not offered there.");
    const key = `${input.place}/${input.command}`;
    if (input.pinned && !p.pinned.includes(key)) {
      const inBar = w.plugins.reduce((n, x) => n + x.pinned.filter((k) => k.startsWith(`${input.place}/`)).length, 0);
      if (inBar >= 4) fail("conflict", "A bar holds four pinned commands. Unpin one first.");
      p.pinned.push(key);
    } else if (!input.pinned) {
      p.pinned = p.pinned.filter((k) => k !== key);
    }
    announce(w, p.id);
    return null;
  },

  async plugin_run(input, w) {
    const { v, d } = open(w);
    const p = pluginOf(w, input.pluginId);
    const command = p.commands.find((c) => c.name === input.command) ?? fail("not_found", "This plugin has no such command.");
    ready(p, v);
    const generation = w.generation;
    await sleep(w, RUN_MS);
    if (w.cancelledRuns.delete(input.runId) || generation !== w.generation) fail("cancelled", "Stopped.");
    const text = textOf(input.input);
    const needsText = command.input === "selection" || command.input === "block" || command.input === "document";
    if (needsText && command.output !== "none" && !text.trim()) return { kind: "nothing", text: "Select some text first." } satisfies RunResult;
    if (text.includes("!fail")) return { kind: "error", text: "The plugin could not read that." } satisfies RunResult;
    let result: RunResult;
    if (p.id === "diagrams") {
      const kind = String(input.options?.kind ?? "flow");
      const arrow = kind === "sequence" ? "->>" : "-->";
      const rows = lines(text.replace(/```\w*|```/g, ""));
      result = { kind: "edit", replace: `\`\`\`diagram\n${kind}\n${rows.map((r, i) => (i === 0 ? r : `${rows[i - 1]} ${arrow} ${r}`)).join("\n")}\n\`\`\`` };
    } else if (command.name === "cite") {
      result = { kind: "edit_after", insertAfter: "\n\nSource: the page this clip was saved from." };
    } else if (command.name === "insert-template") {
      const which = String(input.options?.template ?? "journal");
      result = { kind: "edit", replace: `## ${which === "meeting" ? "Meeting" : which === "book" ? "Book notes" : "Journal"}\n\n- \n` };
    } else if (command.output === "file") {
      const count = input.input.kind === "clips" ? input.input.ids.length : d.clips.length;
      const fileId = newId(w, "file");
      const suggestedName = "Reading list.txt";
      const sizeBytes = 120 + count * 64;
      w.files.set(fileId, { name: suggestedName, sizeBytes });
      result = { kind: "file", fileId, suggestedName, format: "txt", sizeBytes };
    } else if (command.output === "edit") {
      result = { kind: "edit", replace: text.trim() };
    } else {
      result = { kind: "done" };
    }
    return result;
  },

  plugin_run_cancel(input, w) {
    if (isText(input.runId)) w.cancelledRuns.add(input.runId);
    return null;
  },

  plugin_preview(input, w) {
    const { v } = open(w);
    const p = pluginOf(w, input.pluginId);
    const spec = p.previews.find((x) => x.id === input.previewId) ?? fail("not_found", "This plugin has no such preview.");
    ready(p, v);
    const text = textOf(input.input);
    const some = text.trim() !== "" || input.input?.kind === "clip" || (input.input?.kind === "clips" && input.input.ids.length > 0) || input.input?.kind === "folder";
    if (!some) return { kind: "nothing", text: spec.emptyText ?? "Nothing to show yet." } satisfies PluginPreview;
    if (text.includes("!fail")) return { kind: "failed", text: null } satisfies PluginPreview;
    const ink = input.theme === "dark" ? "#e8e6e1" : "#22201c";
    const body = spec.format === "svg"
      ? diagramSvg(lines(text), String(p.values.accent ?? "#2f6f73"))
      : `<article><h1>${esc(p.name)}</h1><p>${esc(text.slice(0, 400) || "The first page of your PDF.")}</p></article>`;
    return {
      kind: "drawn", format: spec.format, body, style: `body{margin:0;color:${ink};font:14px system-ui}svg text{fill:${ink}}`,
      title: `${p.name} preview`, shape: spec.shape, paper: spec.paper, pages: spec.paper ? 2 : 1,
    } satisfies PluginPreview;
  },

  plugin_file_save(input, w) {
    const file = w.files.get(input.fileId) ?? fail("not_found", "That file is no longer waiting.");
    if (!isText(input.path)) fail("invalid_input", "Choose where to save the file.", { kind: "field", field: "path" });
    void file;
    w.files.delete(input.fileId);
    return { path: input.path };
  },
} satisfies SomeHandlers;

// App, browser connection, AI agents and the settings of a vault.
import type { AgentAccess, AgentScope, AgentScopeInput, AgentFolderProtection } from "../../api/contract/settings";
import type { SomeHandlers } from "../engine/ctx";
import type { AgentKeyRec, VaultData, World } from "../engine/types";
import { fail, hex64, isText } from "../engine/util.ts";
import { changed, dataOf, findVault, keepUndo, newId, nowS, open, takeUndo } from "../engine/world.ts";
import { protectedAt } from "../engine/protect.ts";
import { ordered } from "./folders.ts";

type ScopeRec = AgentKeyRec["scopes"][number];

/** The open vault when it is unlocked: the only one whose folder names the app can read. */
function readable(w: World): { id: string; d: VaultData } | null {
  const v = findVault(w, w.openVaultId);
  return v && !v.locked ? { id: v.id, d: dataOf(w, v) } : null;
}

/** A folder is protected by itself or by a folder around it. */
function protectionOf(d: VaultData, path: string): AgentFolderProtection {
  const actual = protectedAt(d, path);
  if (actual) return actual.locked || actual.damaged ? "locked" : "open";
  for (let at = path; at; at = at.includes("/") ? at.slice(0, at.lastIndexOf("/")) : "") {
    const own = d.protectedFolders[at];
    if (own) return own;
  }
  return "normal";
}

function scopeOf(w: World, s: ScopeRec): AgentScope {
  const o = readable(w), base = { vaultId: s.vaultId, mode: s.mode, memory: s.memory, chosen: s.folders.length };
  if (!o || o.id !== s.vaultId) return { ...base, folders: null, gone: null };
  const there = s.folders.filter((f) => o.d.folders.includes(f.path));
  return {
    ...base, gone: s.folders.length - there.length,
    folders: there.map((f) => {
      const protection = protectionOf(o.d, f.path);
      return { path: f.path, protection, left: f.as === "normal" && protection !== "normal" };
    }),
  };
}

function access(w: World): AgentAccess {
  const o = readable(w);
  return {
    ...w.agents,
    keys: w.agents.keys.map((k) => ({ ...k, acts: [...k.acts], vaults: [...k.vaults], scopes: k.scopes.map((s) => scopeOf(w, s)) })),
    folders: o && { vaultId: o.id, memory: o.d.memoryProtection, items: ordered(o.d.folders).map((path) => ({ path, protection: protectionOf(o.d, path) })) },
  };
}

/**
 * One scope per vault of the key. A vault without one keeps what it had, or reaches nothing. Folders can be named
 * only in the open vault, and only as the form showed them: otherwise `stale`, before anything is kept.
 */
function scopesFor(w: World, vaults: string[], given: AgentScopeInput[] | undefined, kept: ScopeRec[]): ScopeRec[] {
  const o = readable(w);
  return vaults.map((vaultId): ScopeRec => {
    const old = kept.find((s) => s.vaultId === vaultId), input = given?.find((s) => s.vaultId === vaultId);
    if (!input) return old ?? { vaultId, mode: "only", memory: false, folders: [] };
    if (input.mode !== "all" && input.mode !== "only") fail("invalid_input", "Choose all folders or only some.", { kind: "field", field: "scopes" });
    const here = o && o.id === vaultId ? o.d : null;
    let folders = old?.folders ?? [];
    if (input.folders) {
      if (!here) return fail("invalid_input", "Folders can be chosen only in the open vault.", { kind: "field", field: "scopes" });
      for (const f of input.folders) {
        if (!here.folders.includes(f.path) || protectionOf(here, f.path) !== f.protection) fail("stale", "A folder changed while this was open. Look at your choice again.");
      }
      folders = input.folders.map((f) => ({ path: f.path, as: f.protection }));
    }
    if (here && input.memoryProtection !== undefined && input.memoryProtection !== here.memoryProtection) fail("stale", "Memory changed while this was open. Look at your choice again.");
    return { vaultId, mode: input.mode, memory: input.memory === true, folders };
  });
}

function browser(w: World, name: unknown) {
  return w.browsers.find((b) => b.browser === name) ?? fail("invalid_input", "That browser is not known.", { kind: "field", field: "browser" });
}

export const app = {
  app_info: (_i, w) => ({
    version: "0.1.0",
    dataFolder: "C:\\Users\\you\\AppData\\Roaming\\ClipperFeed",
    features: {
      vaults: true, encryption: true, migration: true, hello: true, catalog: !w.sw.current.noCatalog,
      pluginsInEncryptedVaults: true, clipFromAddress: true, agentVaultAccess: true,
    },
    setupDone: w.app.setupDone,
  }),
  app_settings_get: (_i, w) => w.app,
  app_settings_set(input, w) {
    Object.assign(w.app, input.change ?? {});
    w.bus.emit("app-settings-changed", {});
    return w.app;
  },
  app_open_address(input) {
    if (!/^https?:\/\//i.test(String(input.url))) fail("invalid_input", "Only web addresses can be opened.", { kind: "field", field: "url" });
    return null;
  },
  app_reveal_data_folder: () => null,
  app_pick_folder: (_i, w) => ({ path: w.pick.folder }),
  app_pick_file(input, w) {
    if (w.pick.file === null) return { path: null };
    return { path: input.save && input.suggestedName ? `${w.pick.folder ?? "D:\\Exports"}\\${input.suggestedName}` : w.pick.file };
  },
  browser_connections: (_i, w) => w.browsers,
  browser_connect(input, w) {
    const b = browser(w, input.browser);
    Object.assign(b, { registered: true, connected: true, lastSeenAt: nowS(w), extensionVersion: "0.1.0" });
    w.bus.emit("browser-changed", { connections: w.browsers });
    return b;
  },
  browser_disconnect(input, w) {
    const b = browser(w, input.browser);
    Object.assign(b, { registered: false, connected: false, extensionVersion: null });
    w.bus.emit("browser-changed", { connections: w.browsers });
    return b;
  },

  // --- agents ---
  agents_get: (_i, w) => access(w),
  agents_set(input, w) {
    if (input.port !== undefined) {
      if (!Number.isInteger(input.port) || input.port < 1024 || input.port > 65535) fail("invalid_input", "Choose a port between 1024 and 65535.", { kind: "field", field: "port" });
      w.agents.port = input.port;
      w.agents.address = `http://127.0.0.1:${input.port}/mcp`;
    }
    if (input.enabled !== undefined) w.agents.enabled = input.enabled;
    w.agents.running = w.agents.enabled;
    return access(w);
  },
  agent_key_add(input, w) {
    if (!isText(input.name)) fail("invalid_input", "Give the key a name.", { kind: "field", field: "name" });
    const id = newId(w, "key");
    const secret = `cfk_${hex64(`${id}/${w.clock.now()}`).slice(0, 40)}`;
    const vaults = [...(input.vaults ?? [])];
    const key: AgentKeyRec = { id, name: input.name.trim(), acts: [...(input.acts ?? [])], hint: secret.slice(-4), createdAt: nowS(w), lastUsedAt: null, vaults, scopes: scopesFor(w, vaults, input.scopes, []) };
    w.agents.keys.push(key);
    return { key: { ...key, scopes: key.scopes.map((s) => scopeOf(w, s)) }, secret };
  },
  agent_key_change(input, w) {
    const key = w.agents.keys.find((k) => k.id === input.id) ?? fail("not_found", "That key is gone.");
    const vaults = input.vaults ? [...input.vaults] : key.vaults;
    const scopes = scopesFor(w, vaults, input.scopes, key.scopes);
    if (input.acts) key.acts = [...input.acts];
    Object.assign(key, { vaults, scopes });
    return access(w);
  },
  agent_key_remove(input, w) {
    const at = w.agents.keys.findIndex((k) => k.id === input.id);
    const key = w.agents.keys[at] ?? fail("not_found", "That key is gone.");
    w.agents.keys.splice(at, 1);
    const undo = keepUndo(w, "agent-key", null, () => { w.agents.keys.splice(Math.min(at, w.agents.keys.length), 0, key); });
    return { access: access(w), undo };
  },
  agent_key_remove_undo(input, w) {
    takeUndo(w, input.token, "agent-key", null);
    return access(w);
  },
  agent_client_setup(input) {
    if (input.client !== "vscode" && input.client !== "vscode_insiders") fail("unsupported", "That editor is not supported yet.");
    return null;
  },

  // --- settings of the open vault ---
  vault_settings_get: (_i, w) => open(w).d.settings,
  vault_settings_set(input, w) {
    const { v, d } = open(w);
    const change = input.change ?? {};
    if (change.defaultFolder !== undefined && change.defaultFolder !== "" && !d.folders.includes(change.defaultFolder)) fail("invalid_input", "That folder does not exist.", { kind: "field", field: "defaultFolder" });
    if (change.exportFolder !== undefined) {
      const inside = change.exportFolder.toLowerCase().startsWith(v.path.toLowerCase());
      if (!isText(change.exportFolder) || (v.encryption !== "none" && inside)) {
        fail("invalid_input", "Choose a folder outside this vault. Exports are not encrypted.", { kind: "field", field: "exportFolder" });
      }
    }
    Object.assign(d.settings, change);
    if (change.defaultFolder !== undefined) d.defaultFolder = change.defaultFolder;
    changed(w, change.defaultFolder !== undefined ? ["settings", "folders"] : ["settings"]);
    return d.settings;
  },
  learning_clear(input, w) {
    const { d } = open(w);
    const before = d.clips.map((c) => [c, c.progress] as const);
    for (const c of d.clips) if (c.progress < 100) c.progress = 0;
    changed(w, ["home"]);
    return { undo: keepUndo(w, "learning", input.vaultId, () => { for (const [c, p] of before) c.progress = p; changed(w, ["home"]); }) };
  },
  learning_reset(input, w) {
    const { d } = open(w);
    const before = d.clips.map((c) => [c, c.suggestedCategoryId] as const);
    const skipped = d.skipped;
    for (const c of d.clips) c.suggestedCategoryId = null;
    d.skipped = [];
    changed(w, ["clips", "folders", "home"]);
    return {
      undo: keepUndo(w, "learning", input.vaultId, () => {
        for (const [c, s] of before) c.suggestedCategoryId = s;
        d.skipped = skipped;
        changed(w, ["clips", "folders", "home"]);
      }),
    };
  },
  learning_undo(input, w) {
    takeUndo(w, input.token, "learning", input.vaultId);
    return null;
  },
} satisfies SomeHandlers;

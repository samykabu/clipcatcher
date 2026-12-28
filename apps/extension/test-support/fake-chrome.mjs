/**
 * A stand-in for the chrome API and the desktop app behind it. It is one self
 * contained function, so the same code runs in Node and in a browser page.
 * The real worker is loaded on the first message, as the browser would do.
 */
export function fakeChrome(options, load) {
  const id = "clipperfeedtestclipperfeedtestid";
  const origin = "chrome-extension://" + id;
  const capturedAt = "2026-12-11T14:30:00+03:00";
  const state = {
    url: "https://journal.example/field-notes", title: "Field notes", markdown: "The first paragraph.",
    feeds: [], modes: {}, online: true, oldHub: false, startable: true, following: [], categories: [],
    vault: "D:/Notes", folders: [], clips: 0, truncated: false, existing: undefined, suggested: undefined,
    openFailures: [], undoState: "removed", missingHost: false, saveError: undefined, dropReplies: 0, stillSaving: 0, subscribeError: undefined,
    // `vaults` undefined is the present app: one vault, named by its path, and no vault messages.
    vaults: undefined, vaultFolders: {}, features: ["vaults", "waiting", "feedCount"], feedRows: [], icon: [], granted: false, grant: true, scripts: [], opened: [], permissionAsks: 0,
    commands: [{ name: "_execute_action", shortcut: "Alt+Shift+C", description: "Open the clip window" }],
    local: {}, session: {}, calls: [], native: [], saves: {}, ...options,
  };
  // The vault a request is for: the named one, else the one the app has open.
  const vaultOf = (p) => state.vaults?.find((vault) => p.vaultId === undefined ? vault.open : vault.id === p.vaultId);
  // To the extension a vault that is not open behaves like a locked one: saves wait, and nothing is told.
  const waits = (p) => { const vault = vaultOf(p); return vault !== undefined && (vault.locked || !vault.open); };
  const named = (p) => state.vaults ? { vaultId: vaultOf(p).id } : {};
  const area = (store) => ({
    async get(keys) {
      const wanted = keys === null || keys === undefined ? Object.keys(store) : [keys].flat();
      return structuredClone(Object.fromEntries(wanted.filter((key) => key in store).map((key) => [key, store[key]])));
    },
    async set(values) { Object.assign(store, JSON.parse(JSON.stringify(values))); },
    async remove(keys) { for (const key of [keys].flat()) delete store[key]; },
  });

  function answer(type, p) {
    const known = ["status", "listDestinations", "clip.save", "feed.subscribe", "operationStatus"];
    if (!state.online && type === "app.open") {
      return state.startable ? ["app.open.result", { state: "starting" }]
        : ["error", { error: { code: "hub_unavailable", message: "hub is not running" } }];
    }
    if (!state.online) return ["error", { error: { code: "hub_unavailable", message: "hub is not running" } }];
    if (state.oldHub && !known.includes(type)) return ["error", { error: { code: "invalid_request", message: "unknown message type" } }];
    if (state.vaults && p.vaultId !== undefined && !vaultOf(p)) return ["error", { error: { code: "vault_unknown", message: "That vault is not listed." } }];
    if (!state.vaults && p.vaultId !== undefined) return ["error", { error: { code: "invalid_request", message: "unexpected vaultId" } }];
    switch (type) {
      case "vault.list": {
        if (!state.vaults) return ["error", { error: { code: "invalid_request", message: "unknown message type" } }];
        const open = state.vaults.find((vault) => vault.open);
        return ["vault.list.result", { vaults: state.vaults.map(({ id, name, open, encrypted, locked, available = true, waiting = 0, encryption, encryptedPercent }) =>
          ({ vaultId: id, name, open, encrypted, locked, available, waiting,
            ...(encryption !== undefined && { encryption }), ...(encryptedPercent !== undefined && { encryptedPercent }) })), ...(open ? { openVaultId: open.id } : {}) }];
      }
      case "feed.count": {
        if (!state.vaults || !state.features.includes("feedCount")) return ["error", { error: { code: "invalid_request", message: "unknown message type" } }];
        return ["feed.count.result", waits(p) ? { ...named(p), locked: true } : { ...named(p), locked: false, feeds: state.feedRows.length,
          unread: state.feedRows.reduce((sum, row) => sum + row.unread, 0), items: state.feedRows }];
      }
      case "status": {
        const open = state.vaults?.find((vault) => vault.open);
        return ["hub.status", { connected: true, version: "0.2.2", vaultPath: state.vault,
          ...(state.vaults ? { features: state.features, ...(open ? { vaultId: open.id, vaultName: open.name, locked: open.locked } : {}) } : {}) }];
      }
      case "listDestinations": return ["listDestinations.result", { destinations: state.folders.map((folder) => folder.path) }];
      case "listFolders": {
        const folders = state.vaultFolders[p.vaultId] ?? state.folders;
        return ["listFolders.result", waits(p)
          ? { folders: folders.map(({ path }) => ({ path, clips: 0 })), clips: 0, truncated: state.truncated, ...named(p), locked: true }
          : { folders, clips: state.clips, truncated: state.truncated, ...(p.vaultId ? named(p) : {}) }];
      }
      case "page.lookup": if (vaultOf(p) && !vaultOf(p).open) return ["error", { error: { code: "vault_changed", message: "Another vault is open now." } }];
        if (waits(p)) return ["page.lookup.result", { clipCount: 0, complete: false, following: [], categories: [], ...named(p), locked: true }];
        return ["page.lookup.result", {
        ...(state.existing ? { clip: state.existing } : {}), clipCount: state.existing ? 1 : 0, complete: true,
        following: state.following.filter((feed) => p.feedUrls?.includes(feed.feedUrl)), categories: state.categories,
        ...(state.suggested ? { suggestedCategory: state.suggested } : {}),
      }];
      case "clip.save": {
        if (state.saveError) return ["clip.result", { ok: false, error: state.saveError }];
        const privateFolder = p.protectedFolders && state.folders.some(f => f.protected && f.path === p.targetFolder);
        if (waits(p) || privateFolder) {
          state.saves[p.requestId] = { waiting: true, ...(privateFolder ? { waitingIn: "folder" } : {}), filePath: ".clipperfeed/inbox/" + p.requestId + ".age", itemId: p.requestId, ...named(p) };
          return ["clip.result", { ok: true, ...state.saves[p.requestId] }];
        }
        const folder = p.targetFolder ? p.targetFolder + "/" : "";
        const saved = { itemId: "item-1", filePath: "clips/" + folder + "2026-12-11 " + p.title.replace(/[\\/:*?"<>|]/g, "") + ".md" };
        state.saves[p.requestId] = saved;
        if (p.targetFolder && !state.folders.some((entry) => entry.path === p.targetFolder)) {
          state.folders = [...state.folders, { path: p.targetFolder, clips: 1 }];
        }
        state.existing = { itemId: saved.itemId, title: p.title, filePath: saved.filePath };
        return ["clip.result", { ok: true, ...saved }];
      }
      case "operationStatus": return ["operationStatus.result", state.saves[p.opId]
        ? { opId: p.opId, state: "done", result: { type: "clip.result", requestId: p.opId, ok: true, ...state.saves[p.opId] } }
        : { opId: p.opId, state: "unknown" }];
      case "clip.undo": {
        if (state.undoState === "removed") state.existing = undefined;
        return ["clip.undo.result", { opId: p.opId, state: state.undoState }];
      }
      case "app.open": if (p.view && waits(p)) return ["error", { error: { code: vaultOf(p).open ? "vault_locked" : "vault_changed", message: "Not in this vault now." } }];
        return ["app.open.result", { state: "shown" }];
      case "feed.subscribe":
        if (state.subscribeError) return ["feed.result", { ok: false, error: state.subscribeError }];
        if (waits(p)) return ["feed.result", { ok: true, waiting: true, subscriptionId: p.requestId, ...named(p) }];
        state.following = [...state.following, { feedUrl: p.feedUrl, category: p.category }];
        return ["feed.result", { ok: true, subscriptionId: "feed-1", alreadySubscribed: false }];
      default: return ["error", { error: { code: "invalid_request", message: "unknown message type" } }];
    }
  }

  let listener;
  let worker;
  const page = state.page ?? (typeof location === "object" && location.pathname.endsWith("/options.html") ? "options" : "popup");
  const sender = page === "options" ? { id, origin, url: origin + "/options.html", tab: { id: 9 }, frameId: 0 } : { id, origin, url: origin + "/popup.html" };
  const mark = (name) => async (details) => { state.icon.push([name, details]); };
  const event = () => { const all = []; return { addListener: (callback) => all.push(callback), fire: (...args) => all.forEach((callback) => callback(...args)) }; };
  const removed = event();
  const chrome = {
    tabs: { query: async (asked) => asked?.active ? [{ id: 7, url: state.url }] : [{ id: 7, url: state.granted ? state.url : undefined }],
      get: async () => ({ id: 7, url: state.url }), onUpdated: event(),
      async create(details) { state.opened.push(details.url); } },
    action: { getUserSettings: async () => ({ isOnToolbar: state.pinned === true }), setIcon: mark("icon"), setTitle: mark("title"), setBadgeText: mark("badge"), setBadgeBackgroundColor: mark("colour"), setBadgeTextColor: mark("text") },
    permissions: {
      onRemoved: removed,
      async contains() { return state.granted; },
      async request() { state.permissionAsks++; state.granted = state.grant; return state.grant; },
      async remove() { state.granted = false; return true; },
    },
    commands: { async getAll() { return state.commands; } },
    storage: { local: area(state.local), session: area(state.session) },
    scripting: {
      async getRegisteredContentScripts() { return state.scripts; },
      async registerContentScripts(scripts) { state.scripts.push(...scripts); },
      async unregisterContentScripts() { state.scripts = []; },
      async executeScript({ target, files, args }) {
      if (files?.includes("dist/feed-count.js")) { state.counted = (state.counted ?? 0) + 1; return [{}]; }
      if (files) return [{ documentId: "page" }];
      if (!target.documentIds) return [{ result: { ok: true, feeds: state.feeds } }];
      const asked = args[0] ?? "article";
      const mode = state.modes[asked] ?? {};
      return [{ result: mode.reason ? { ok: false, reason: mode.reason }
        : { ok: true, mode: asked, url: state.url, title: state.title, markdown: state.markdown, capturedAt, ...mode } }];
    } },
    runtime: {
      id, lastError: undefined,
      onInstalled: event(), onStartup: event(),
      async openOptionsPage() { state.opened.push("options.html"); },
      getURL: (path) => origin + "/" + path,
      onMessage: { addListener(callback) { listener = callback; } },
      async sendMessage(message) {
        state.calls.push(message);
        if (message.kind === "operation.status" && state.stillSaving-- > 0) return { ok: true, opId: message.opId, state: "pending" };
        await (worker ??= load());
        return new Promise((resolve) => listener(structuredClone(message), sender, resolve));
      },
      sendNativeMessage(_host, message, callback) {
        state.native.push(message);
        setTimeout(() => {
          if (state.missingHost) {
            chrome.runtime.lastError = { message: "Specified native messaging host not found." };
            callback(undefined);
            chrome.runtime.lastError = undefined;
            return;
          }
          const problem = message.type === "app.open" && state.openFailures.shift();
          if (problem) {
            chrome.runtime.lastError = { message: problem };
            callback(undefined);
            chrome.runtime.lastError = undefined;
            return;
          }
          const [type, payload] = answer(message.type, message.payload);
          if (message.type === "clip.save" && state.dropReplies-- > 0) {
            chrome.runtime.lastError = { message: "Native host has exited." };
            callback(undefined);
            chrome.runtime.lastError = undefined;
            return;
          }
          callback(structuredClone({ protocolVersion: 1, type, payload: { requestId: message.payload.requestId, ...payload } }));
        }, 0);
      },
    },
  };
  /** A message as some sender would deliver it to the worker. Resolves with the reply, or "no reply". */
  const deliver = async (message, from = sender) => {
    await (worker ??= load());
    return new Promise((resolve) => { if (listener(structuredClone(message), from, resolve) === false) setTimeout(() => resolve("no reply"), 20); });
  };
  return { chrome, state, deliver, sender };
}

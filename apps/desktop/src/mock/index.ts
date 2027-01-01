// The in-browser backend of the Cutting mat window: a fake Tauri that answers
// every command of the contract from memory. For development and tests only.
//
// Switches (set with `?mock=locked,slow` or `window.__CF_MOCK__.set({...})`):
//   locked     Personal starts locked; three clips wait behind the lock.
//   offline    Commands that need the network answer `offline`.
//   slow       Every answer waits (1200 ms, or `slow:300`).
//   errors     Commands that change something fail (`errors:3`: every third).
//   partial    Personal is 62 % encrypted, with a paused encrypt job.
//   firstRun   No vaults and setup not done.
//   readOnly   The open vault can only be read.
//   noCatalog  No plugin catalog in this build.
//   damaged    Every locked protected folder is damaged (its key files are gone).
//   update     A newer version of the app is on offer.
//   whatsNew   This is the first start after an update: "What's new" shows.
import type { EventMap, EventName } from "../api/contract/events";
import { arrive, type ArriveOptions } from "./engine/arrive.ts";
import { createBus } from "./engine/bus.ts";
import type { Clock } from "./engine/clock.ts";
import { realClock } from "./engine/clock.ts";
import { createWorld, fillWorld } from "./engine/create.ts";
import type { Handlers } from "./engine/ctx";
import { dispatch } from "./engine/dispatch.ts";
import type { SwitchChange, Switches } from "./engine/switches.ts";
import { applyChange, DEFAULT_SWITCHES } from "./engine/switches.ts";
import type { World } from "./engine/types";
import { lockByItself, oweLock, payLock, quit, settleBusy } from "./engine/session.ts";
import { emitSession, emitVaults, findVault } from "./engine/world.ts";
import { app } from "./handlers/app.ts";
import { clips } from "./handlers/clips.ts";
import { encryption } from "./handlers/encryption.ts";
import { feeds } from "./handlers/feeds.ts";
import { folders } from "./handlers/folders.ts";
import { library } from "./handlers/library.ts";
import { plugins } from "./handlers/plugins.ts";
import { protectedFolders } from "./handlers/protected.ts";
import { search } from "./handlers/search.ts";
import { store } from "./handlers/store.ts";
import { update } from "./handlers/update.ts";
import { vaults } from "./handlers/vaults.ts";
import { obsidianImport } from "./handlers/obsidian.ts";
import { MOCK_MARKER } from "./marker.ts";

export { manualClock, realClock, MOCK_EPOCH_MS } from "./engine/clock.ts";
export { parseSwitches } from "./engine/switches.ts";
export { MOCK_MARKER };
export type { Clock, SwitchChange, Switches };

/** One handler for every command of the contract. A command without one does not compile. */
export const HANDLERS: Handlers = {
  ...app, ...vaults, ...obsidianImport, ...encryption, ...folders, ...protectedFolders, ...clips, ...library, ...feeds, ...search, ...plugins, ...store, ...update,
};

export interface MockOptions {
  clock?: Clock;
  switches?: SwitchChange;
  /** How long a vault switch shows "switching", in milliseconds. Default 250. */
  switchMs?: number;
  /** The waits for the window before a vault closes, in milliseconds. Default: the hub's own (FLUSH_MS). */
  flushMs?: { heard?: number; write?: number; anyway?: number };
}

/** What `window.__CF_MOCK__` offers. */
export interface MockControl {
  marker: string;
  /** Change some switches. `locked`, `partial` and `firstRun` rebuild the sample data. */
  set(change: SwitchChange): Switches;
  /** Back to the sample data, keeping the switches (or with new ones). */
  reset(change?: SwitchChange): Switches;
  switches(): Switches;
  clock: Clock;
  /** Send an event as the hub would. */
  emit<K extends EventName>(event: K, payload: EventMap[K]): void;
  /** What the folder and file choosers answer next. null: cancelled. */
  pick(answer: { folder?: string | null; file?: string | null }): void;
  /** What the app does at Win+L, sleep or the end of the idle time: asks the window to write, then locks the open vault. */
  lockByItself(): Promise<void>;
  /** A lock by itself that cannot finish yet: the vault goes off the screen and the window is told every second. */
  oweLock(): Promise<void>;
  /** That lock happens now. `silent`: without the event, as if it were lost. */
  payLock(silent?: boolean): void;
  /** Quit from the tray. True when the app has quit; false when unwritten changes keep it open. */
  quitFromTray(): Promise<boolean>;
  /** Another program puts notes into a protected folder. `busy`: one it still has open, until "Try now". */
  arrive(path: string, names: string[], options?: ArriveOptions): void;
  /** The mock's memory, for tests. */
  world: World;
}

type Target = Record<string, unknown>;
const REBUILD: (keyof Switches)[] = ["locked", "partial", "firstRun"];

/** Puts the fake Tauri on `target` (the window). Returns the same object as `target.__CF_MOCK__`. */
export function installMock(target: Target = (globalThis as unknown as { window?: Target }).window ?? (globalThis as unknown as Target), options: MockOptions = {}): MockControl {
  const bus = createBus();
  const clock = options.clock ?? realClock();
  const w = createWorld(bus, clock, applyChange(DEFAULT_SWITCHES, options.switches ?? {}), options.switchMs ?? 250, options.flushMs);

  // Only a window has an idle monitor. Headless command clients can attach one with an input event.
  let watching = !!target.document, last = clock.now(), generation = w.generation;
  let warning = 0, deadline = 0;
  function schedule() {
    if (!watching) return;
    clock.clearTimeout(warning);
    clock.clearTimeout(deadline);
    const v = findVault(w, w.openVaultId);
    if (generation !== w.generation) { generation = w.generation; last = clock.now(); }
    if (!v || v.locked || v.encryption === "none" || !v.lockAfterMinutes || w.switchingTo) return;
    const left = last + v.lockAfterMinutes * 60000 - clock.now();
    warning = clock.setTimeout(() => bus.emit("lock-soon", { vaultId: v.id, seconds: 10 }), left - 10000);
    deadline = clock.setTimeout(() => { settleBusy(w, v, "stop"); void lockByItself(w, v); }, left);
  }
  bus.listen("window-activity", bus.transformCallback(() => { watching = true; last = clock.now(); schedule(); }));
  bus.listen("session-changed", bus.transformCallback(schedule));
  schedule();

  const rebuild = (sw: Switches): void => {
    fillWorld(w, sw);
    emitVaults(w);
    emitSession(w);
    bus.emit("plugins-changed", { pluginId: null });
  };

  const invoke = async (cmd: string, args?: unknown): Promise<unknown> => {
    const a = (args ?? {}) as Record<string, unknown>;
    if (cmd === "plugin:event|listen") return bus.listen(String(a.event), Number(a.handler));
    if (cmd === "plugin:event|unlisten") {
      bus.unlisten(String(a.event), Number(a.eventId));
      return null;
    }
    if (cmd === "plugin:event|emit" || cmd === "plugin:event|emit_to") {
      bus.emitRaw(String(a.event), a.payload ?? null);
      return null;
    }
    const result = await dispatch(w, HANDLERS, cmd, args);
    if (cmd === "lock_settings_set") schedule();
    return result;
  };

  target.__TAURI_INTERNALS__ = {
    invoke,
    transformCallback: (callback?: (payload: unknown) => void, once = false) => bus.transformCallback(callback, once),
    unregisterCallback: (id: number) => bus.unregisterCallback(id),
    convertFileSrc: (path: string, protocol = "asset") => `${protocol}://localhost/${encodeURIComponent(path)}`,
    metadata: { currentWindow: { label: "main" }, currentWebview: { windowLabel: "main", label: "main" } },
  };
  target.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: (event: string, eventId: number) => bus.unlisten(event, eventId),
  };

  const control: MockControl = {
    marker: MOCK_MARKER,
    set(change) {
      const before = w.sw.current;
      const next = applyChange(before, change);
      if (REBUILD.some((name) => before[name] !== next[name])) rebuild(next);
      else {
        w.sw.current = next;
        emitVaults(w);
        emitSession(w);
      }
      return { ...next };
    },
    reset(change) {
      const next = change ? applyChange(DEFAULT_SWITCHES, change) : w.sw.current;
      rebuild(next);
      return { ...next };
    },
    switches: () => ({ ...w.sw.current }),
    clock,
    emit: (event, payload) => bus.emit(event, payload),
    pick(answer) {
      if (answer.folder !== undefined) w.pick.folder = answer.folder;
      if (answer.file !== undefined) w.pick.file = answer.file;
    },
    lockByItself: async () => { const v = findVault(w, w.openVaultId); if (v) await lockByItself(w, v); },
    oweLock: async () => { const v = findVault(w, w.openVaultId); if (v) await oweLock(w, v); },
    payLock: (silent) => { const v = findVault(w, w.openVaultId); if (v) payLock(w, v, silent); },
    quitFromTray: () => quit(w, undefined),
    arrive: (path, names, options) => arrive(w, path, names, options),
    world: w,
  };
  target.__CF_MOCK__ = control;
  return control;
}

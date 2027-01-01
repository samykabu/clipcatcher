// Builds the world the mock starts with, for a given set of switches.
import { ARCHIVE_ID, ARCHIVE_PASSPHRASE, ARCHIVE_RECOVERY, COMPANY_ID, buildArchive, buildCompany } from "../data/company.ts";
import { PERSONAL_ID, PERSONAL_PASSPHRASE, PERSONAL_RECOVERY, buildPersonal } from "../data/personal.ts";
import { sampleAgentKeys, sampleCatalog, samplePlugins } from "../data/plugins.ts";
import type { Bus } from "./bus";
import type { Clock } from "./clock";
import { stopAll } from "./jobs.ts";
import { freshUpdate, stopUpdate } from "../handlers/update.ts";
import { FLUSH_MS, startMigration } from "./session.ts";
import type { Switches } from "./switches";
import type { VaultData, VaultRec, World } from "./types";
import { dataOf, findVault } from "./world.ts";

function vault(p: Pick<VaultRec, "id" | "name" | "path" | "build"> & Partial<VaultRec>): VaultRec {
  return {
    encryption: "none", encryptedPercent: null, locked: false, hello: false, deviceUnlock: false, missing: false, readOnly: false,
    lastOpenedAt: null, files: 0, passphrase: null, recoveryKey: null, pendingRecoveryKey: null, lockAfterMinutes: null,
    lockWithWindows: false, pendingWaiting: 0, waitingSeed: 0, allow: {}, lastResult: null, migrationFiles: [],
    plainNotes: 0, data: null, ...p,
  };
}

function sampleVaults(now: number): VaultRec[] {
  const always = (ids: string[]): VaultRec["allow"] =>
    Object.fromEntries(ids.map((id) => [id, { allowedAt: now - 20 * 86400, keep: "always" as const }]));
  return [
    vault({
      id: PERSONAL_ID, name: "Personal", path: "D:\\Notes", build: buildPersonal, encryption: "full", hello: true,
      lastOpenedAt: now - 600, files: 469, passphrase: PERSONAL_PASSPHRASE, recoveryKey: PERSONAL_RECOVERY, waitingSeed: 3,
      allow: always(["clip-to-pdf", "diagrams", "related-clips", "citations"]), plainNotes: 4,
    }),
    vault({
      id: COMPANY_ID, name: "Company", path: "D:\\Work\\Company notes", build: buildCompany, lastOpenedAt: now - 3 * 86400,
      files: 15, allow: always(["clip-to-pdf"]), plainNotes: 1, lockAfterMinutes: null, lockWithWindows: false,
    }),
    vault({
      id: ARCHIVE_ID, name: "Archive", path: "E:\\Old notes\\Archive", build: buildArchive, encryption: "full", locked: true,
      lastOpenedAt: now - 90 * 86400, files: 412, passphrase: ARCHIVE_PASSPHRASE, recoveryKey: ARCHIVE_RECOVERY,
    }),
  ];
}

/** Fills `w` in place, so everything that holds the world keeps working after a reset. */
export function fillWorld(w: World, sw: Switches): void {
  if (w.jobs) stopAll(w);
  stopUpdate(w);
  const now = Math.floor(w.clock.now() / 1000);
  w.sw = { current: sw };
  w.generation = (w.generation ?? 0) + 1;
  w.switchingTo = null;
  w.owed = false;
  w.closing = false;
  w.vaults = sw.firstRun ? [] : sampleVaults(now);
  w.openVaultId = sw.firstRun ? null : PERSONAL_ID;
  w.app = {
    theme: "system", pictures: true, openAtStartup: false, propertiesDefault: "left", editorStartsIn: "visual",
    slashMenu: true, contentProtection: false, catalogDailyCheck: true, setupDone: !sw.firstRun, updateCheck: true, arrivalNotices: true,
  };
  // With `update` the check shortly after the start has already found the newer version.
  w.update = { state: freshUpdate(sw.update), timer: null, stepMs: 400, busy: [] };
  // With `whatsNew` this is the first start after an update: every note that ships is news.
  w.news = sw.whatsNew ? { current: "99.0.0", since: "0.0.0" } : { current: "0.1.0", since: null };
  w.plugins = samplePlugins(now);
  w.catalog = sampleCatalog(now);
  w.catalogCheckedAt = now - 5 * 3600;
  w.installing = [];
  w.agents = {
    enabled: true, running: true, port: 47600, address: "http://127.0.0.1:47600/mcp", problem: null,
    keys: sw.firstRun ? [] : sampleAgentKeys(now, [PERSONAL_ID, COMPANY_ID]),
  };
  w.browsers = [
    { browser: "chrome", registered: true, connected: true, lastSeenAt: now - 120, extensionVersion: "0.1.0" },
    { browser: "edge", registered: false, connected: false, lastSeenAt: null, extensionVersion: null },
  ];
  w.jobs = new Map();
  w.undo = new Map();
  w.files = new Map();
  w.seq = 0;
  w.commands = 0;
  w.pick = { folder: "D:\\Exports", file: "D:\\Exports\\feeds.opml" };
  w.cancelledRuns = new Set();
  w.pluginFolders = [];
  // A window that is there stays there over a reset of the sample data.
  w.flush = { listening: w.flush?.listening ?? false, next: 0, waiting: new Map(), open: new Set(), ms: w.flush?.ms ?? { ...FLUSH_MS } };
  w.busyGate = null;
  w.quitted = false;

  const personal = findVault(w, PERSONAL_ID);
  if (personal && sw.partial) {
    const d: VaultData = dataOf(w, personal);
    const total = d.clips.length;
    personal.encryption = "partial";
    personal.encryptedPercent = 62;
    startMigration(w, personal, { kind: "encrypt", total, done: Math.round(total * 0.62), paused: true });
  }
  if (personal && sw.locked) {
    personal.locked = true;
    personal.pendingWaiting = personal.waitingSeed;
    personal.waitingSeed = 0;
  }
}

export function createWorld(bus: Bus, clock: Clock, sw: Switches, switchMs: number, flushMs: Partial<World["flush"]["ms"]> = {}): World {
  const w = { bus, clock, switchMs, generation: 0, owed: false, closing: false } as World;
  w.flush = { listening: false, next: 0, waiting: new Map(), open: new Set(), ms: { ...FLUSH_MS, ...flushMs } };
  fillWorld(w, sw);
  return w;
}

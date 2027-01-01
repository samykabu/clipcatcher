// The import from Obsidian, as the hub does it: a list of vaults, a look at one, and work that goes on by itself.
import type { ImportReason, ObsidianImport, ObsidianScan, ObsidianVault } from "../../api/contract/vaults";
import type { SomeHandlers } from "../engine/ctx";
import type { World } from "../engine/types";
import { fail, hash32, isText, lastPart } from "../engine/util.ts";
import { emitVaults, findVault, nowS } from "../engine/world.ts";

const SAMPLES: [path: string, notes: number, attachments: number, folders: number, size: number, daysAgo: number][] = [
  ["D:\\Obsidian\\Second brain", 1284, 212, 38, 418_000_000, 0], ["D:\\Obsidian\\Recipes", 96, 140, 7, 88_000_000, 1],
  ["E:\\Archive\\Old notes 2021", 2310, 45, 112, 61_000_000, 1100],
];
/** `window.__CF_MOCK__.world.obsidian`: what a test may set. */
export interface ObsidianMock {
  openNow: boolean; known: boolean; stepMs: number; files: number | null;
  missed: [path: string, reason: ImportReason][]; broken: [note: string, link: string][];
  state: ObsidianImport | null; passphrase: string | null; timer: number;
}
const mock = (w: World): ObsidianMock => w.obsidian ??= {
  openNow: true, known: true, stepMs: 120, files: null, state: null, passphrase: null, timer: 0,
  missed: [["Inbox/Scan 2021.md", "online_only"], ["Archive/export.md", "not_text"], ["Work/Plan.md", "in_use"]],
  broken: [["Work/Plan.md", "Budget 2019"], ["Daily/2024-03-01.md", "Sara"], ["Index.md", "Reading list"]],
};
const tell = (w: World, m: ObsidianMock): ObsidianImport | null => { w.bus.emit("obsidian-import", m.state && { ...m.state }); return m.state && { ...m.state }; };
const sample = (path: string) => SAMPLES.find((s) => s[0] === path) ?? [path, hash32(path) % 400 + 3, hash32(path) % 50, hash32(path) % 9, 24_000_000, 0] as const;

function step(w: World, m: ObsidianMock): void {
  const s = m.state;
  if (!s || s.phase !== "copying") return;
  s.done = Math.min(s.total, s.done + Math.ceil(s.total / 12));
  if (s.done >= s.total) {
    s.phase = "done";
    const again = s.again;
    s.again = true;
    if (again) { s.notes += s.missedCount; s.missed = []; } else {
      s.missed = m.missed.map(([path, reason]) => ({ path, reason, note: /\.md$/i.test(path) }));
      s.brokenLinks = m.broken.map(([note, link]) => ({ note, link }));
      s.brokenCount = s.brokenLinks.length;
      s.notes -= s.missed.length;
      const v = findVault(w, s.vaultId);
      if (v) v.files = s.notes;
    }
    s.missedCount = s.missed.length;
    emitVaults(w);
  } else w.clock.setTimeout(() => step(w, m), m.stepMs);
  tell(w, m);
}
function start(w: World, m: ObsidianMock): ObsidianImport | null {
  m.state!.phase = "copying";
  m.state!.problem = null;
  w.clock.setTimeout(() => step(w, m), m.stepMs);
  return tell(w, m);
}
function secret(w: World, m: ObsidianMock, given: unknown): void {
  if (!m.state?.needsPassphrase) return;
  if (given !== findVault(w, m.state.vaultId)?.passphrase) fail("wrong_secret", "That does not open this vault.");
  m.state.needsPassphrase = false;
}

export const obsidianImport = {
  obsidian_vaults(_i, w) {
    const m = mock(w);
    return !m.known ? [] : SAMPLES.map(([path, notes, attachments, , , days], i): ObsidianVault => ({
      path, name: lastPart(path), missing: false, openNow: i === 0 && m.openNow, lastOpenedAt: nowS(w) - days * 86_400, notes, attachments }));
  },
  obsidian_scan(input, w): ObsidianScan {
    if (!isText(input.path) || /missing/i.test(input.path)) fail("vault_unavailable", "Choose an existing folder.");
    const [path, notes, attachments, folders, sizeBytes] = sample(input.path), m = mock(w);
    return { path, name: lastPart(path), isObsidian: true, openNow: m.openNow && path === SAMPLES[0]![0], notes, attachments, folders, canvases: Math.min(3, attachments), onlineOnly: 0,
      sizeBytes, saveIn: input.saveIn ?? "D:\\ClipCatcher", freeBytes: 212_000_000_000, fits: true };
  },
  obsidian_import_state: (_i, w) => mock(w).state,
  obsidian_import_start(input, w) {
    const m = mock(w), v = findVault(w, input.vaultId) ?? fail("not_found", "That vault is not in the list.");
    if (m.state && m.state.phase !== "done") fail("vault_busy", "Another import is not finished yet.", { kind: "busy", blockers: [] });
    if (v.passphrase !== null && input.passphrase !== v.passphrase) fail("wrong_secret", "That does not open this vault.");
    const [, notes, attachments] = sample(input.path);
    m.state = { phase: "copying", vaultId: v.id, name: v.name, encrypted: v.encryption === "full", again: false, done: 0, total: notes + attachments, notes, attachments,
      missed: [], missedCount: 0, brokenLinks: [], brokenCount: 0, problem: null, needsPassphrase: false };
    return start(w, m);
  },
  obsidian_import_pause(_i, w) {
    const m = mock(w);
    if (m.state?.phase === "copying") m.state.phase = "paused";
    return tell(w, m);
  },
  obsidian_import_resume(input, w) {
    const m = mock(w);
    if (!m.state) fail("not_found", "There is no import to go on with.");
    secret(w, m, input.passphrase);
    return start(w, m);
  },
  obsidian_import_stop(_i, w) {
    const m = mock(w), s = m.state;
    if (s && s.phase !== "done") {
      if (!s.again) { w.vaults.splice(w.vaults.findIndex((v) => v.id === s.vaultId), 1); m.state = null; emitVaults(w); } else s.phase = "done";
    }
    return tell(w, m);
  },
  obsidian_import_retry(input, w) {
    const m = mock(w);
    if (!m.state) fail("not_found", "There is no import to go on with.");
    secret(w, m, input.passphrase);
    m.state!.total = m.state!.missedCount;
    m.state!.done = 0;
    return start(w, m);
  },
  obsidian_import_dismiss(_i, w) {
    const m = mock(w);
    if (m.state?.phase === "done") m.state = null;
    return tell(w, m);
  },
  obsidian_import_report: () => null,
} satisfies SomeHandlers;

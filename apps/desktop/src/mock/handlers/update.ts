// The app updating itself, and "What's new". A newer version is on offer only with the `update` switch.
import type { UpdateState } from "../../api/contract/settings";
import type { SomeHandlers } from "../engine/ctx";
import { lastFlush } from "../engine/session.ts";
import type { World } from "../engine/types";
import { fail } from "../engine/util.ts";

/** What the mock's GitHub announces with the `update` switch. */
export const OFFER = {
  version: "9.9.9",
  notes: "- Search finds words inside pictures.\n- Feeds check faster after the PC wakes up.\n- A clip can be moved to another vault.",
  bytes: 12_400_000,
};
const STEPS = 5;

export function freshUpdate(offered: boolean): UpdateState {
  return {
    phase: offered ? "available" : "idle", current: "0.1.0", version: offered ? OFFER.version : null, notes: offered ? OFFER.notes : null,
    received: 0, total: null, problem: null, checkedAt: null, later: false, mode: "on",
  };
}

function tell(w: World): UpdateState {
  const state = { ...w.update.state };
  w.bus.emit("update-changed", state);
  return state;
}
function stop(w: World): void {
  if (w.update.timer !== null) w.clock.clearTimeout(w.update.timer);
  w.update.timer = null;
}
function step(w: World): void {
  const s = w.update.state;
  w.update.timer = null;
  if (s.phase !== "downloading") return;
  s.total = OFFER.bytes;
  s.received = Math.min(OFFER.bytes, s.received + OFFER.bytes / STEPS);
  if (s.received >= OFFER.bytes) s.phase = "ready";
  else w.update.timer = w.clock.setTimeout(() => step(w), w.update.stepMs);
  tell(w);
}

export const update = {
  update_state: (_i, w) => ({ ...w.update.state }),
  update_check(_i, w) {
    const s = w.update.state;
    if (s.phase === "downloading" || s.phase === "ready" || s.phase === "installing") return { ...s };
    if (s.mode === "unavailable") {
      s.problem = { code: "unsupported", message: "This build cannot update itself. Get new versions from the release page." };
    } else if (w.sw.current.offline) {
      // As the hub: what was known stays known, and the answer says what went wrong.
      s.problem = { code: "offline", message: "GitHub could not be reached. Check your internet connection, then try again." };
    } else {
      const offered = w.sw.current.update;
      Object.assign(s, { phase: offered ? "available" : "current", version: offered ? OFFER.version : null, notes: offered ? OFFER.notes : null,
        problem: null, checkedAt: Math.floor(w.clock.now() / 1000) });
      if (!offered) s.later = false;
    }
    return tell(w);
  },
  update_download(_i, w) {
    const s = w.update.state;
    if (s.mode === "separate") fail("unsupported", "A separate copy does not update the app. Update from the app you start normally.");
    if (s.phase !== "available") return { ...s };
    Object.assign(s, { phase: "downloading", received: 0, total: null, problem: null });
    stop(w);
    w.update.timer = w.clock.setTimeout(() => step(w), w.update.stepMs);
    return tell(w);
  },
  update_cancel(_i, w) {
    const s = w.update.state;
    if (s.phase === "downloading") {
      stop(w);
      Object.assign(s, { phase: "available", received: 0, total: null });
    }
    return tell(w);
  },
  update_later(_i, w) {
    w.update.state.later = w.update.state.version !== null;
    return tell(w);
  },
  async update_install(input, w) {
    const s = w.update.state;
    if (s.mode === "separate") fail("unsupported", "A separate copy does not update the app. Update from the app you start normally.");
    if (s.phase !== "ready") fail("conflict", "No update is ready to install. Check for updates again.");
    if (w.update.busy.length) {
      const words: Record<string, string> = { migration: "A vault's files are being converted.", pdf: "A PDF is being prepared.", saving: "Something is still being saved." };
      fail("vault_busy", w.update.busy.map((b) => words[b] ?? "Other work is still running.").join(" ") + " Update when that is done.", { kind: "busy", blockers: [...w.update.busy] });
    }
    // The window writes first, as before Quit. What it cannot write keeps the app open.
    await lastFlush(w, "restart", input.unsaved);
    s.phase = "installing";
    tell(w);
    w.quitted = true;
    return null;
  },
  whats_new: (_i, w) => ({ ...w.news }),
  whats_new_seen(_i, w) {
    w.news.since = null;
    return null;
  },
} satisfies SomeHandlers;

export function stopUpdate(w: World): void {
  if (w.update) stop(w);
}

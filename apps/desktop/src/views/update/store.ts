// What the window knows about updates. Kept outside the components: the frame is built again at every
// unlock, and the lock screen, the status bar and Settings all show the same state.
import { useSyncExternalStore } from "react";
import { app, errorText, isCommandError, listen, type UpdateState, type WhenUnsaved } from "../../api/index";
import { say } from "../../ui/index";

interface Shown { state?: UpdateState; /** The offer is open as a dialog. */ open: boolean; /** Why "Update now" or "Restart to update" was refused. */ refused?: string; busy: boolean }
let shown: Shown = { open: false, busy: false };
const listeners = new Set<() => void>();
function set(change: Partial<Shown>) {
  shown = { ...shown, ...change };
  listeners.forEach(fn => fn());
}
const subscribe = (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn); }; };
const now = () => shown;

/** What a screen reader hears when the state changes by itself. */
function spoken(next: UpdateState, before?: UpdateState): string {
  if (next.problem && next.problem.message !== before?.problem?.message) return next.problem.message;
  if (next.phase === before?.phase) return "";
  if (next.phase === "available" && before?.phase !== "downloading") return `Version ${next.version} is ready.`;
  if (next.phase === "ready") return `Version ${next.version} is downloaded. Restart to update.`;
  return "";
}

export function acceptUpdate(next: UpdateState) {
  const words = shown.state ? spoken(next, shown.state) : "";
  set({ state: next });
  if (words) say(words);
}

let started = false;
function start() {
  if (started) return;
  started = true;
  void listen("update-changed", acceptUpdate).catch(() => {});
  void app.updateState().then(state => { if (!shown.state) set({ state }); }, () => {});
}

export function useUpdate(): Shown {
  start();
  return useSyncExternalStore(subscribe, now, now);
}
export const showUpdate = (open = true) => set({ open, ...(open ? {} : { refused: undefined }) });

/** One of the update commands that answer with the state. A refusal is shown where the button is. */
export async function updateStep(step: "check" | "download" | "cancel" | "later"): Promise<void> {
  if (shown.busy) return;
  set({ busy: true, refused: undefined });
  try {
    const next = await { check: app.updateCheck, download: app.updateDownload, cancel: app.updateCancel, later: app.updateLater }[step]();
    acceptUpdate(next);
    // "Check now" always answers, also when the answer is that nothing is new.
    if (step === "check" && next.phase === "current" && !next.problem) say("You have the latest version.");
    if (step === "later") set({ open: false });
  } catch (error) {
    set({ refused: errorText(error) });
  } finally {
    set({ busy: false });
  }
}

/** The vault window asks "Stay, try again or close anyway" when the window could not write everything. */
let askUnsaved: (() => void) | undefined;
export function setUnsavedAsker(ask: (() => void) | undefined) { askUnsaved = ask; }

/** "Restart to update". The app closes unless something is in the way; then that is said. */
export async function installUpdate(unsaved: WhenUnsaved = "ask"): Promise<void> {
  if (shown.busy) return;
  set({ busy: true, refused: undefined });
  try {
    await app.updateInstall({ unsaved });
  } catch (error) {
    if (isCommandError(error) && error.code === "vault_busy" && error.detail?.kind === "busy" && error.detail.blockers.includes("unsaved") && askUnsaved) askUnsaved();
    else { set({ refused: errorText(error) }); say(errorText(error)); }
  } finally {
    set({ busy: false });
  }
}

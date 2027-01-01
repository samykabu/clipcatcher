// The window: the vault gate (first run, lock, switch, settings) around the frame, with every part's pages.
// A part registers its pages, sidebar sections and commands once, before the frame is drawn.
import { emit } from "@tauri-apps/api/event";
import { useEffect } from "react";
import { openVaultId } from "./api/session";
import { errorText, listen } from "./api/index";
import { Shell, shell, startShell } from "./shell/index";
import { toast } from "./ui/index";
import { addClipsToCanvas } from "./views/canvas/index";
import { newCanvas } from "./views/clips/actions";
import { Arrivals } from "./views/clips/arrivals";
import { registerLibrary } from "./views/clips/index";
import { touch, useCanvases, useVault } from "./views/clips/vault";
import { setCanvasPath } from "./views/feeds/actions";
import { registerReader } from "./views/feeds/index";
import { registerSearch } from "./views/search/index";
import { VaultWindow } from "./views/settings/index";
import "./views/plugins/register";

/** A vault opens on Home the first time, pinned as in the design: it stays first and is not closed by accident. */
const HOME = [{ view: "home.home" }];

export function registerParts() {
  // Sample continuous motion at the lock monitor’s resolution. Never count IPC or browser saves.
  let last = -Infinity;
  const activity = (event: Event) => {
    if (!event.isTrusted || performance.now() - last < 500) return;
    last = performance.now();
    void emit("window-activity");
  };
  for (const name of ["keydown", "keyup", "pointerdown", "pointermove", "pointerup", "wheel", "touchstart", "touchmove", "touchend"])
    window.addEventListener(name, activity, { capture: true, passive: true });
  startShell();
  registerLibrary();
  registerReader();
  registerSearch();
  // The browser extension, the tray or a second start asks for a clip or for Home. Feeds and settings answer for themselves.
  void listen("open-request", (event) => {
    if (!openVaultId() || event.vaultId && event.vaultId !== openVaultId()) return;
    if (event.view === "clip" && event.itemId) shell.open("clips.clip", { id: event.itemId });
    else if (event.view === "clip") shell.open("clips.library");
    else if (event.view === "home") shell.open("home.home");
  }).catch(() => {});
}

/** What one part needs of another while a vault is open: the article menu puts a clipped article on a canvas of the library. */
function Joins() {
  const { vaultId, readOnly } = useVault(), canvases = useCanvases();
  useEffect(() => {
    if (!vaultId || readOnly) return;
    setCanvasPath({
      list: () => canvases.filter((item) => !item.generated),
      add: (id, name, clipId) => { addClipsToCanvas(vaultId, id, [clipId]).then((added) => { touch("canvases", "home");
        toast(added ? <>Added to <b dir="auto">{name}</b>.</> : <>Already on <b dir="auto">{name}</b>.</>, { action: ["Open canvas", () => { shell.open("canvas.canvas", { id }); }] }); },
        (error) => toast(errorText(error), { bad: true })); },
      create: (clipId, name) => void newCanvas(vaultId, { clipIds: [clipId], name }),
    });
    return () => setCanvasPath(null);
  }, [vaultId, readOnly, canvases]);
  return null;
}

export default function App() {
  return <VaultWindow><Shell home={HOME} /><Joins /><Arrivals /></VaultWindow>;
}

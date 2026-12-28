// Search, the command palette and the quick switcher. Call registerSearch() once before the window is drawn.
import { useEffect, useMemo, useState } from "react";
import type { RunInput } from "../../api/index.ts";
import { curLoc, leftPanels, listCommands, registerCommand, registerPage, ribbonActions, rightPanels, shell, subscribeCommands, useLayout } from "../../shell/index";
import { toast } from "../../ui/index";
import { pdfInput, setPluginRun } from "../clips/plugins";
import { pluginPanelId } from "../clips/SidePanels";
import { PluginPalette, pluginIcon, usePluginRunner } from "../plugins/places/index";
import { CLIP, SEARCH, setPdfPath } from "../feeds/actions";
import { openVaultId, startData, useSession } from "../feeds/data.ts";
import { currentOverlay, mountAlways, registerOverlay, setOverlay } from "../feeds/overlays";
import { Palette } from "./Palette";
import { SearchPage } from "./SearchPage";
import type { SearchParams } from "./SearchPage";
import { MarksPanel, SearchPanel } from "./SidePanels";
import "./search.css";

export { SEARCH };
export function openPalette(mode: "cmd" | "go") {
  const now = currentOverlay();
  setOverlay(now?.type === "palette" && now.mode === mode ? null : { type: "palette", mode });
}
export const openSearch = (q?: string) => {
  shell.open(SEARCH, q === undefined ? undefined : { q });
  requestAnimationFrame(() => { const input = document.querySelector<HTMLInputElement>(".pane:not(.unfocused) .sr-page .search-top input"); input?.focus(); input?.select(); });
};

/*
 * Plugin commands for the palette. The plugins part registers them in the shell's registry (PluginPalette) and runs
 * them with its own questions for permission, options and saving a file; the reader keeps that mounted for the open
 * vault, whatever page is in front. A command that works on a clip gets the clip in front.
 */
function PalettePlugins() {
  const session = useSession();
  const vaultId = session?.state === "open" ? session.vault?.id ?? null : null;
  return vaultId ? <PluginCommands key={vaultId + ":" + session!.generation} vaultId={vaultId} /> : null;
}
function PluginCommands({ vaultId }: { vaultId: string }) {
  const { places, run, dialogs } = usePluginRunner(vaultId);
  const clip = useLayout((l) => { const at = curLoc(l); return at.view === CLIP ? String(at.params.id) : at.peek?.view === CLIP ? String(at.peek.params.id) : null; });
  const input = useMemo<RunInput>(() => clip ? { kind: "clip", id: clip } : { kind: "none" }, [clip]);
  // A page may register the same commands and take them along when it goes; then they are put back.
  const [again, setAgain] = useState(0);
  const offered = places?.commandPalette;
  const items = useMemo(() => offered ? [...offered] : undefined, [offered, again]);
  // Looked at after the change has settled: while this window's own commands are being taken away and put back
  // (another input, another list from the hub) they are missing for a moment, and that is not a reason to add them.
  useEffect(() => {
    let live = true, asked = false;
    const stop = subscribeCommands(() => {
      if (asked) return;
      asked = true;
      queueMicrotask(() => {
        asked = false;
        if (!live) return;
        const have = new Set(listCommands().map((command) => command.id));
        if ((offered ?? []).some((item) => item.output !== "edit" && (item.input === input.kind || item.input === "none") && !have.has(`plugins.${item.pluginId}.${item.command}`))) setAgain((n) => n + 1);
      });
    });
    return () => { live = false; stop(); };
  }, [offered, input]);
  // "Save as PDF" of an article goes the same way as for a clip: the plugin's own question, options and warning.
  useEffect(() => {
    const pdf = [...(places?.export ?? []), ...(places?.clipToolbar ?? [])].find((item) => item.output === "pdf");
    setPdfPath({ ready: () => !!pdf, run: (clipId) => { if (pdf) run(pdf, { kind: "clip", id: clipId }); } });
    return () => setPdfPath(null);
  }, [places, run]);
  // The library's screens (clip, list, folder menu, canvas) ask through the same runner, over the page they are on.
  useEffect(() => { setPluginRun(run); return () => setPluginRun(null); }, [run]);
  // "Clip to PDF" of the ribbon and the palette: what is selected, the folder or clip in front, else the next clip's folder.
  const pdfAll = useMemo(() => (places?.export ?? []).find((item) => item.output === "pdf"), [places]);
  useEffect(() => {
    if (!pdfAll) return;
    const start = () => { pdfInput(vaultId).then((what) => run(pdfAll, what), () => toast("The clips could not be read. Try again.", { bad: true })); };
    const offs = [registerCommand({ id: "clips.pdf", title: "Save clips as one PDF", group: "Clips", icon: "pdf", run: start }),
      ribbonActions.add({ id: "plugins.pdf", place: "mid", order: 20, icon: "pdf", label: pdfAll.pluginName, run: start })];
    return () => offs.forEach((off) => off());
  }, [pdfAll, run, vaultId]);
  // A plugin that shows something beside a clip gets a tab of its own in the right sidebar; the clip page fills it.
  const sidePanels = places?.sidebarPanel;
  useEffect(() => {
    const offs = (sidePanels ?? []).filter((item) => item.input === "clip" || item.input === "document" || item.input === "none").map((item, i) => rightPanels.add({ id: pluginPanelId(item), order: 30 + i,
      icon: pluginIcon(item.icon), label: `${item.title}, from a plugin`, empty: `Open a clip to see what ${item.pluginName} shows for it.` }));
    return () => offs.forEach((off) => off());
  }, [sidePanels]);
  return <>{dialogs}<PluginPalette items={items} input={input} run={run} /></>;
}

let done = false;
export function registerSearch() {
  if (done) return;
  done = true;
  startData();
  registerOverlay("palette", Palette as never);
  mountAlways(PalettePlugins);
  registerPage<SearchParams>({ id: SEARCH, title: "Search", icon: "search", component: SearchPage, params: { q: "", scope: "everything" },
    ribbon: { order: 50, label: "Search everything", keys: "Ctrl+Shift+F" }, start: { order: 40, label: "Search everything" } });
  leftPanels.add({ id: "search", order: 20, icon: "search", label: "Search", component: SearchPanel });
  leftPanels.add({ id: "marks", order: 30, icon: "bookmark", label: "Read later and starred", component: MarksPanel });
  ribbonActions.add({ id: "search.palette", place: "mid", order: 10, icon: "cmd", label: "Command palette", keys: "Ctrl+P", run: () => openPalette("cmd") });
  registerCommand({ id: "search.everything", title: "Search everything", group: "Go to", keys: ["Ctrl+Shift+F", "Ctrl+K"], run: () => openSearch() });
  registerCommand({ id: "search.palette", title: "Command palette", group: "Go to", keys: "Ctrl+P", hidden: true, run: () => openPalette("cmd") });
  registerCommand({ id: "search.switcher", title: "Go to a clip, folder or feed", group: "Go to", keys: "Ctrl+O", run: () => { if (openVaultId()) openPalette("go"); else toast("Open a vault first."); } });
}

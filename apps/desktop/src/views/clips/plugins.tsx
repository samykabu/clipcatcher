// What plugins offer on the library's screens: commands on a clip, on a folder and for saving a set of
// clips as a file. The hub says what is offered (`contributions`); this file shows it and runs it.
// The plugin part owns the questions a command may ask (permission, options, the PDF window). The window
// mounts its runner once and hands it over with setPluginRun, so a command runs where it was asked.
import { useEffect, useMemo } from "react";
import { app, errorText, folders, listen, plugins, toCommandError } from "../../api/index";
import type { Contribution, Place, RunInput, RunResult } from "../../api/index";
import { curLoc, pages, shell, themeChoice } from "../../shell/index";
import { ICONS, toast } from "../../ui/index";
import type { IconName, MenuItem } from "../../ui/index";
import { refreshSession, useLoad } from "./vault";

/** Pages of other parts that the library links to. A page that is not registered is simply not offered. */
export const OTHER = { article: "feeds.article", articles: "feeds.articles" } as const;
export const has = (page: string) => !!pages.get(page);

type WindowRun = (item: Contribution, input: RunInput) => void;
let windowRun: WindowRun | null = null;
/** The window's plugin runner: it asks for the permission, shows a command's options and the Clip to PDF window. */
export function setPluginRun(run: WindowRun | null) { windowRun = run; }

/**
 * What "Clip to PDF" works on when it is asked from the ribbon or the palette: the selected clips of the
 * list in front, its folder, the clip in front, or else the folder the next clip goes to.
 */
export async function pdfInput(vaultId: string): Promise<RunInput> {
  const at = curLoc(shell.layout());
  if (at.peek?.view === "clips.clip" && typeof at.peek.params.id === "string") return { kind: "clip", id: at.peek.params.id };
  if (at.view === "clips.clip" && typeof at.params.id === "string") return { kind: "clip", id: at.params.id };
  if (at.view === "clips.library") {
    const sel = Array.isArray(at.params.sel) ? at.params.sel.filter((id): id is string => typeof id === "string") : [];
    if (sel.length) return sel.length === 1 ? { kind: "clip", id: sel[0]! } : { kind: "clips", ids: sel };
    if (typeof at.params.folder === "string" && at.params.folder) return { kind: "folder", path: at.params.folder };
  }
  return { kind: "folder", path: (await folders.foldersTree({ vaultId })).defaultFolder };
}

const NONE: Record<Place, Contribution[]> = { editorToolbar: [], slashMenu: [], clipToolbar: [], folderMenu: [], commandPalette: [], sidebarPanel: [], export: [], codeBlocks: [] };
/** What plugins offer in the open vault, by place. Empty while locked, loading or when the hub has none. */
export function useContributions(): Record<Place, Contribution[]> {
  const { data, reload } = useLoad((vaultId) => plugins.contributions({ vaultId }), []);
  // A permission given or taken back, a plugin turned on or off: what is offered is asked again.
  useEffect(() => {
    let stop: (() => void) | undefined, gone = false;
    listen("plugins-changed", reload).then((off) => { if (gone) off(); else stop = off; }, () => {});
    return () => { gone = true; stop?.(); };
  }, [reload]);
  return data ?? NONE;
}
export const iconOf = (name: string): IconName => name in ICONS ? name as IconName : /pdf/.test(name) ? "pdf" : "puzzle";
const theme = (): "light" | "dark" => document.documentElement.dataset.theme === "dark" ? "dark" : themeChoice() === "dark" ? "dark" : "light";

/**
 * Runs one plugin command and shows what came of it. Resolves with the result for commands that change
 * text (the editor applies those itself), null when nothing more is to be done.
 */
export async function runContribution(vaultId: string, item: Contribution, input: RunInput, signal?: AbortSignal): Promise<RunResult | null> {
  // A command that must ask first (permission, choices, the PDF window) asks over the page it was called on.
  if ((!item.ready || item.hasOptions || item.output === "pdf") && windowRun) { windowRun(item, input); return null; }
  if (!item.ready) { toast(`${item.pluginName} is not allowed in this vault yet. Allow it in Settings, under Plugins.`); return null; }
  const runId = crypto.randomUUID();
  const stop = () => { void plugins.pluginRunCancel({ runId }).catch(() => {}); };
  signal?.addEventListener("abort", stop);
  try {
    const result = await plugins.pluginRun({ vaultId, pluginId: item.pluginId, command: item.command, runId, input, options: {}, theme: theme() });
    if (signal?.aborted) return null;
    if (result.kind === "file") { await saveFile(result, item.pluginName); return null; }
    if (result.kind === "nothing") { toast(result.text || `${item.pluginName} had nothing to do.`); return null; }
    if (result.kind === "error") { toast(result.text || `${item.pluginName} could not do that.`, { bad: true }); return null; }
    if (result.kind === "done") { toast(`${item.title}: done.`); return null; }
    return result;
  } catch (reason) {
    const error = toCommandError(reason);
    if (error.code === "vault_locked" || error.code === "vault_changed") void refreshSession();
    else if (error.code !== "cancelled") toast(errorText(error), { bad: true });
    return null;
  } finally { signal?.removeEventListener("abort", stop); }
}
async function saveFile(file: Extract<RunResult, { kind: "file" }>, pluginName: string) {
  const ending = file.suggestedName.includes(".") ? file.suggestedName.split(".").pop()! : file.format;
  const { path } = await app.appPickFile({ title: "Save the file", save: true, suggestedName: file.suggestedName, extensions: [ending] });
  if (!path) { toast("Not saved."); return; }
  const saved = await plugins.pluginFileSave({ fileId: file.fileId, path });
  toast(<>{pluginName} saved <span className="mono" dir="auto">{saved.path.split(/[\\/]/).pop()}</span>.</>);
}

/** Menu rows for what plugins offer in a place, under a heading. Nothing when no plugin offers anything. */
export function pluginItems(vaultId: string, list: Contribution[], input: RunInput, heading?: string): MenuItem[] {
  if (!list.length) return [];
  return [...(heading ? [{ head: heading }] : []), ...list.map((item): MenuItem => ({ label: item.title + (item.ready ? "" : " (asks first)"), icon: iconOf(item.icon),
    run: () => void runContribution(vaultId, item, input) }))];
}
/** "Save as PDF" and the like for a set of clips. */
export function useExports(): (vaultId: string, ids: string[]) => MenuItem[] {
  const offered = useContributions().export;
  return useMemo(() => (vaultId: string, ids: string[]) => pluginItems(vaultId, offered, ids.length === 1 ? { kind: "clip", id: ids[0]! } : { kind: "clips", ids }), [offered]);
}

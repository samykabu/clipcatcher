// The library part: Home, the clip library, the clip page and the canvas. Call registerLibrary() once
// before the window is drawn; it adds the pages, the sidebar section and the commands to the frame.
import { app } from "../../api/index";
import { curLoc, leftPanels, newItems, registerCommand, registerPage, rightPanels, shell, sidebarSections, statusItems } from "../../shell/index";
import { toast } from "../../ui/index";
import { registerCanvas } from "../canvas/index";
import { registerHome } from "../home/index";
import { PAGES, newClipView, newFolder, newNote, openClip, openLibrary } from "./actions";
import { ArrivalsStatus } from "./arrivals";
import { NextFolderStatus, TagsPanel } from "./FrameParts";
import { ClipPage } from "./ClipPage";
import type { ClipParams } from "./ClipPage";
import { LibraryPage, libraryDefaults } from "./LibraryPage";
import type { LibraryParams } from "./LibraryPage";
import { NotePage } from "./OtherNotes";
import { ClipsActions, ClipsSection, HomeRow } from "./Sidebar";
import { currentVault } from "./vault";
import { leaf } from "./words";
import "./clips.css";

let done = false;
export function registerLibrary() {
  if (done) return;
  done = true;
  registerHome();
  registerPage<LibraryParams>({ id: PAGES.library, title: (params) => params.other ? "Other notes" : params.folder ? leaf(params.folder) : "Clips", icon: "clip", component: LibraryPage, params: libraryDefaults,
    // One tab per folder; the whole collection is one more.
    same: (open, asked) => (open.folder ?? null) === (asked.folder ?? null) && !!open.other === !!asked.other,
    // A folder below a protected folder that locked goes. The protected folder itself stays (it shows its
    // unlock card), without the search words, filters and ticked clips it had.
    after: (params, gone) => {
      if (params.folder && gone.folder(params.folder)) return !gone.root(params.folder) ? null
        : !params.q && !params.sel?.length && !Object.keys(params.draft ?? {}).length ? params : { ...libraryDefaults, folder: params.folder, view: params.view };
      return params.sel?.some((id) => gone.clip(id)) ? { ...params, sel: params.sel.filter((id) => !gone.clip(id)) } : params;
    },
    ribbon: { order: 20, label: "Clips" }, start: { order: 20, label: "Open your clips" } });
  registerPage<ClipParams>({ id: PAGES.clip, title: "Clip", icon: "file", component: ClipPage, same: (open, asked) => open.id === asked.id,
    after: (params, gone) => gone.clip(params.id) ? null : params });
  registerPage<{ id: string }>({ id: PAGES.note, title: "Note", icon: "file", component: NotePage, same: (open, asked) => open.id === asked.id });
  registerCanvas();

  leftPanels.add({ id: "lib", order: 10, icon: "folder", label: "Library" });
  sidebarSections.add({ id: "home", panel: "lib", order: 0, title: "", component: HomeRow });
  sidebarSections.add({ id: "clips", panel: "lib", order: 10, title: "Clips", component: ClipsSection, actions: ClipsActions });
  leftPanels.add({ id: "tags", order: 40, icon: "tag", label: "Tags", component: TagsPanel });
  statusItems.add({ id: "clips.next", order: 10, side: "left", component: NextFolderStatus });
  statusItems.add({ id: "clips.arrivals", order: 12, side: "left", component: ArrivalsStatus });
  // The same two panels the reader fills for an article; whichever part registers last leaves them as they are.
  rightPanels.add({ id: "props", order: 10, icon: "props", label: "Properties", empty: "Open an article or a clip to see its properties here." });
  rightPanels.add({ id: "outline", order: 20, icon: "outline", label: "Outline and links", empty: "Open an article or a clip to see its outline and links here." });

  const here = () => { const at = curLoc(shell.layout()); return at.view === PAGES.library && typeof at.params.folder === "string" ? at.params.folder : null; };
  const inVault = (run: (vaultId: string) => void) => () => { const vault = currentVault(); if (vault) run(vault); };
  newItems.add({ id: "note", order: 10, label: "New note", icon: "edit", run: inVault((vault) => void newNote(vault, here())) });
  newItems.add({ id: "folder", order: 20, label: "New clip folder", icon: "folderPlus", run: inVault((vault) => void newFolder(vault, here() ?? "").then((path) => { if (path) openLibrary({ folder: path }); })) });
  newItems.add({ id: "view", order: 40, label: "New view of clips", icon: "cards", run: inVault(() => newClipView()) });
  const clipsGroup = "Clips";
  registerCommand({ id: "clips.open", title: "Open your clips", group: clipsGroup, icon: "clip", run: () => openLibrary() });
  registerCommand({ id: "clips.newNote", title: "New note", group: clipsGroup, icon: "edit", keys: "Ctrl+N", run: inVault((vault) => void newNote(vault, here())) });
  registerCommand({ id: "clips.newFolder", title: "New clip folder", group: clipsGroup, icon: "folderPlus", run: inVault((vault) => void newFolder(vault, here() ?? "")) });
  registerCommand({ id: "clips.newView", title: "New view of clips", group: clipsGroup, icon: "cards", run: inVault(() => newClipView()) });
  registerCommand({ id: "clips.toFile", title: "Open clips waiting to be filed", group: clipsGroup, icon: "wand", run: () => shell.open(PAGES.library, { ...libraryDefaults, draft: { flag: "to_file" } }) });
  registerCommand({ id: "clips.unread", title: "Show unread clips", group: clipsGroup, run: () => shell.open(PAGES.library, { ...libraryDefaults, draft: { status: "unread" } }) });
  // The clip in front, as a tab or in the side page.
  const clipInFront = () => { const at = curLoc(shell.layout()); return at.peek?.view === PAGES.clip ? String(at.peek.params.id) : at.view === PAGES.clip && !at.params.edit ? String(at.params.id) : null; };
  registerCommand({ id: "clips.edit", title: "Edit this clip", group: clipsGroup, icon: "edit", when: () => !!currentVault() && !!clipInFront(), run: () => { const id = clipInFront(); if (id) openClip(id, { edit: true }); } });
  registerCommand({ id: "clips.nextFolder", title: "Choose the folder for the next clip", group: clipsGroup, icon: "folder", when: () => !!currentVault(),
    run: () => { const entry = document.getElementById("status-nextclip"); if (entry) entry.click(); else toast("The folder for the next clip cannot be changed in this vault."); } });
  // Clipping a page from its address is a field on Home. It is offered only where the app can fetch pages.
  const fromAddress = () => { shell.open(PAGES.home); let tries = 0; const focus = () => { const input = document.querySelector<HTMLInputElement>('.pane:not(.unfocused) input[aria-label="Page address to clip"]');
    if (input) input.focus(); else if (++tries < 40) setTimeout(focus, 50); }; focus(); };
  void app.appInfo().then((info) => {
    if (!info.features.clipFromAddress) return;
    newItems.add({ id: "address", order: 5, label: "Clip from an address", icon: "clip", run: inVault(fromAddress) });
    registerCommand({ id: "clips.fromAddress", title: "Clip from an address", group: clipsGroup, icon: "clip", when: () => !!currentVault(), run: fromAddress });
  }, () => {});
}

// The canvas: registered by views/clips/index.ts with the rest of the library part.
import { newItems, registerCommand, registerPage, shell, sidebarSections } from "../../shell/index";
import { toast } from "../../ui/index";
import { vaults } from "../../api/index";
import { newCanvas } from "../clips/actions";
import { CanvasPage } from "./CanvasPage";
import { CanvasesActions, CanvasesSection } from "./Sidebar";
import "./canvas.css";

export { addClipsToCanvas } from "./add";
export { MiniCanvas } from "./MiniCanvas";

export function registerCanvas() {
  registerPage<{ id?: string | null }>({ id: "canvas.canvas", title: "Canvas", icon: "canvas", component: CanvasPage, same: (open, asked) => (open.id ?? "") === (asked.id ?? ""),
    ribbon: { order: 30, label: "Canvases" }, start: { order: 25, label: "Open a canvas" } });
  const create = () => {
    void vaults.sessionGet().then((session) => {
      if (session.state === "open" && session.vault && !session.vault.readOnly) void newCanvas(session.vault.id, {});
      else toast(session.state === "locked" ? "Unlock the vault first." : "A canvas cannot be made here right now.");
    }, () => toast("A canvas cannot be made right now.", { bad: true }));
  };
  sidebarSections.add({ id: "canvases", panel: "lib", order: 20, title: "Canvases", component: CanvasesSection, actions: CanvasesActions });
  newItems.add({ id: "canvas", order: 25, label: "New canvas", icon: "canvas", run: create });
  registerCommand({ id: "canvas.whole", title: "Open the whole library canvas", group: "Canvas", icon: "canvas", run: () => { shell.open("canvas.canvas", {}); } });
  registerCommand({ id: "canvas.new", title: "New canvas", group: "Canvas", icon: "plus", run: create });
}

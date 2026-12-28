// The narrow strip at the far left: the mark, one button per main page, commands, and settings at the foot.
import { IconButton, Mark } from "../ui/index";
import { shell, useLayout } from "./api";
import { curLoc } from "./layout";
import { pages, ribbonActions, useRegistry } from "./registry";
import type { PageDef, RibbonAction } from "./registry";

function PageButton({ def, on }: { def: PageDef; on: boolean }) {
  const badge = def.ribbon!.useBadge?.() ?? 0;
  return <IconButton icon={typeof def.icon === "function" ? def.icon(def.params ?? {}) : def.icon} label={def.ribbon!.label ?? (typeof def.title === "string" ? def.title : def.id)}
    keys={def.ribbon!.keys} on={on} aria-current={on ? "page" : undefined} badge={badge} onClick={() => shell.open(def.id)} />;
}
function ActionButton({ action }: { action: RibbonAction }) {
  const badge = action.useBadge?.() ?? 0;
  return <IconButton icon={typeof action.icon === "function" ? action.icon() : action.icon} label={typeof action.label === "function" ? action.label() : action.label}
    keys={action.keys} badge={badge} onClick={(event) => action.run(event.currentTarget)} />;
}

export function Ribbon({ home }: { home?: string }) {
  const view = useLayout((l) => curLoc(l).view);
  const all = useRegistry(pages).filter((def) => def.ribbon).sort((a, b) => a.ribbon!.order - b.ribbon!.order);
  const actions = useRegistry(ribbonActions);
  const part = (place: RibbonAction["place"]) => actions.filter((action) => action.place === place).map((action) => <ActionButton key={action.id} action={action} />);
  const mid = part("mid");
  return <nav id="ribbon" className="ribbon" aria-label="Main">
    <button type="button" className="mark" aria-label="ClipCatcher, Home" data-tip="ClipCatcher" disabled={!home} onClick={() => home && shell.open(home)}><Mark size={28} /></button>
    {all.filter((def) => !def.ribbon!.bottom).map((def) => <PageButton key={def.id} def={def} on={view === def.id} />)}
    {part("top")}
    {mid.length > 0 && <span className="gap" />}{mid}
    <span className="sp" />
    {all.filter((def) => def.ribbon!.bottom).map((def) => <PageButton key={def.id} def={def} on={view === def.id} />)}
    {part("bottom")}
  </nav>;
}

// The two sidebars. The left one has tabs (panels); a panel is one component or a list of sections with
// headings. The right one shows what the page in front puts into it. Both can be resized and closed.
import { Boundary, Icon, IconButton, VaultSymbol, cx, openMenu } from "../ui/index";
import { shell, useLayout, useOpen } from "./api";
import { LIMITS } from "./layout";
import { getVaultSlot, leftPanels, newItems, rightPanels, sidebarSections, useRegistry } from "./registry";
import type { SidebarSection } from "./registry";
import { useHandle } from "./Workspace";

function Section({ section }: { section: SidebarSection }) {
  const [open, setOpen] = useOpen("sec:" + section.id, true);
  const Body = section.component, Actions = section.actions;
  if (!section.title) return <Boundary title="This part could not be shown"><Body /></Boundary>;
  return <>
    <div className="sec"><button type="button" className="sec-t" aria-expanded={open} onClick={() => setOpen(!open)}>
      <span className={cx("tw", open && "open")}><Icon name="chevR" size={12} /></span>{section.title}</button>{Actions && <Actions />}</div>
    {open && <Boundary title="This part could not be shown"><Body /></Boundary>}
  </>;
}

export function VaultSwitcher() {
  const slot = getVaultSlot(), vault = slot.useVault();
  if (!vault) return null;
  const items = slot.menu(vault);
  const inner = <>{vault.look ? <VaultSymbol kind={vault.look} /> : <Icon name="vault" />}<span className="grow"><b dir="auto">{vault.name}</b><small>{vault.note}</small></span></>;
  // Without anything to choose, it only tells which vault is in view.
  if (!items.length) return <div className="vaultsw" data-tip={vault.path}>{inner}</div>;
  return <button type="button" className="vaultsw" aria-haspopup="menu" aria-label={`Vault: ${vault.name}. ${vault.note}. Switch or manage vaults`}
    onClick={(event) => openMenu(event.currentTarget, getVaultSlot().menu(vault), { label: "Vaults" })}>{inner}<Icon name="chevD" size={12} /></button>;
}

export function LeftSidebar() {
  const side = useLayout((l) => l.left);
  const panels = useRegistry(leftPanels), sections = useRegistry(sidebarSections), fresh = useRegistry(newItems);
  const handle = useHandle((x) => shell.setSide("left", { w: x - 44 }), (step) => shell.setSide("left", { w: side.w + step * 16 }));
  if (!side.open) return <aside id="left" className="side left closed" aria-label="Left sidebar" hidden />;
  const panel = panels.find((item) => item.id === side.panel) ?? panels[0];
  const Body = panel?.component;
  return <aside id="left" className="side left" aria-label="Left sidebar">
    <div className="side-tabs" role="toolbar" aria-label="Sidebar panels">
      {panels.map((item) => <IconButton key={item.id} icon={item.icon} label={item.label} pressed={item === panel} onClick={() => shell.setSide("left", { panel: item.id })} />)}
      <span className="sp" />
      {fresh.length > 0 && <IconButton icon="plus" label="New" aria-haspopup="menu" onClick={(event) => openMenu(event.currentTarget,
        fresh.map((item) => ({ label: item.label, icon: item.icon, run: item.run })), { right: true, label: "New" })} />}
    </div>
    <div className="side-body" key={panel?.id}>{panel && (Body ? <Boundary title="This panel could not be shown"><Body /></Boundary>
      : sections.filter((section) => section.panel === panel.id).map((section) => <Section key={section.id} section={section} />))}</div>
    <VaultSwitcher />
    <div className="rz" tabIndex={0} role="separator" aria-orientation="vertical" aria-label="Resize left sidebar" aria-valuenow={side.w}
      aria-valuemin={LIMITS.left[0]} aria-valuemax={LIMITS.left[1]} {...handle} />
  </aside>;
}

/** `slot` receives the element pages draw into; `panel` is the tab that is open. */
export function RightSidebar({ slot }: { slot: (el: HTMLElement | null) => void }) {
  const side = useLayout((l) => l.right);
  const panels = useRegistry(rightPanels);
  const handle = useHandle((x) => shell.setSide("right", { w: window.innerWidth - x }), (step) => shell.setSide("right", { w: side.w - step * 16 }));
  if (!side.open || !panels.length) return <aside id="right" className="side right closed" aria-label="Right sidebar" hidden />;
  const panel = panels.find((item) => item.id === side.panel) ?? panels[0]!;
  return <aside id="right" className="side right" aria-label="Right sidebar">
    <div className="side-tabs" role="toolbar" aria-label="Details panels">
      {panels.map((item) => <IconButton key={item.id} icon={item.icon} label={item.label} pressed={item === panel} onClick={() => shell.setSide("right", { panel: item.id })} />)}</div>
    {/* The page's content comes first; the note shows only while the page gave nothing. */}
    <div className="side-body rp" key={panel.id}><div className="rp-slot" ref={slot} /><div className="empty-s rp-empty">{panel.empty}</div></div>
    <div className="rz" tabIndex={0} role="separator" aria-orientation="vertical" aria-label="Resize right sidebar" aria-valuenow={side.w}
      aria-valuemin={LIMITS.right[0]} aria-valuemax={LIMITS.right[1]} {...handle} />
  </aside>;
}

import { useEffect, useState } from "react";
import { registerCommand } from "../../../shell/index";
import { plugins, errorText, listen, type Contribution, type Place, type RunInput } from "../../../api/index";
import { Button, ICONS, IconButton, openMenu, toast, type IconName, type MenuItem } from "../../../ui/index";
import { PluginPreviewFrame } from "./Preview";
import "./places.css";

export { PluginPreviewFrame };
export type RunPlugin = (command: Contribution, input: RunInput) => void;
export const pluginIcon = (icon: string): IconName => icon === "file-pdf" ? "pdf" :
  Object.hasOwn(ICONS, icon) ? icon as IconName : "puzzle";
export const reportError = (e: unknown) => toast(errorText(e), { bad: true });

export function useContributions(vaultId: string) {
  const [data, setData] = useState<{id:string; places:Record<Place,Contribution[]>}>();
  useEffect(() => {
    let active = true, version = 0;
    function load() {
      const current = ++version;
      plugins.contributions({ vaultId }).then(places => {
        if (active && current === version) setData({id:vaultId, places});
      }, () => { if (active && current === version) setData(undefined); });
    }
    const changes = listen("plugins-changed", load);
    const session = listen("session-changed", s => {
      ++version;
      setData(undefined);
      if (s.state === "open" && s.vault?.id === vaultId) load();
    });
    load();
    return () => { active = false; for (const sub of [changes,session]) void sub.then(off => off()); };
  }, [vaultId]);
  return data?.id === vaultId ? data.places : undefined;
}

export function pin(c: Contribution) {
  const {place, pluginId, command, pinned} = c;
  return plugins.contributionPin({place, pluginId, command, pinned:!pinned}).catch(reportError);
}

export function pluginMenu(items: Contribution[] = [], input: RunInput, run: RunPlugin): MenuItem[] {
  return items.length ? ["-", {head:"From plugins"}, ...items.map(c => ({
    label:c.title + " · " + c.pluginName, icon:pluginIcon(c.icon), run:() => run(c,input)
  }))] : [];
}

type Props = { items?: Contribution[]; input: RunInput; run: RunPlugin };
export function PluginToolbar({items = [], input, run}: Props) {
  if (!items.length) return null;
  return <>{items.filter(c => c.pinned).map(c => <IconButton key={c.pluginId+"."+c.command}
    label={c.title} icon={pluginIcon(c.icon)} onClick={() => run(c,input)} />)}
    <IconButton label="More plugin commands" icon="puzzle" aria-haspopup="menu" onClick={e =>
      openMenu(e.currentTarget, [...pluginMenu(items,input,run).slice(1), "-", {head:"Pin to toolbar"},
        ...items.map(c => ({label:c.title, checked:c.pinned, run:() => void pin(c)}))])} /></>;
}

/** Mount only on the active page. The editor owns commands that change the draft. */
export function PluginPalette({items = [], input, run}: Props) {
  useEffect(() => {
    const remove = items.filter(c => c.output !== "edit" && (c.input === input.kind || c.input === "none"))
      .map(c => registerCommand({
        id:"plugins."+c.pluginId+"."+c.command, title:c.title, group:c.pluginName,
        run:()=>run(c,c.input==="none"?{kind:"none"}:input)
      }));
    return () => remove.forEach(off=>off());
  }, [items, input, run]);
  return null;
}

export function PluginPanels({vaultId, items = [], input, run}: Props & {vaultId:string}) {
  return <>{items.filter(c => c.input === input.kind || c.input === "none").map(c => {
    const value: RunInput = c.input === "none" ? {kind:"none"} : input;
    return <section key={c.pluginId+"."+c.key}>
      {c.ready && c.preview ? <PluginPreviewFrame vaultId={vaultId} name={c.pluginName} pluginId={c.pluginId}
        previewId={c.preview} input={value} options={{}} /> :
        <Button icon={pluginIcon(c.icon)} onClick={() => run(c,value)}>{c.title}</Button>}
    </section>;
  })}</>;
}

export function PluginStatus({name, stop}: {name:string; stop:()=>void}) {
  return <span role="status">Running <bdi>{name}</bdi>… <Button size="sm" onClick={stop}>Stop</Button></span>;
}
export { usePluginRunner } from "./Runner";

import { useEffect, useState } from "react";
import { folders, type Field, type FieldValues, type PermissionSet, type PluginDetail, type PluginAllow } from "../../api/index";
import { Banner, Labeled, Switch } from "../../ui/index";
import { reportError } from "./places";
import "./forms.css";

export function permission(p: PluginDetail, vaultId:string, keep:PluginAllow["keep"], update = false): PluginAllow {
  const more = update ? p.pendingUpdate : null;
  return {vaultId, pluginId:p.id, keep,
    capabilities:[...new Set([...p.permissions.can, ...more?.more ?? []].map(m => m.capability))],
    hosts:more ? more.newHosts ?? [] : p.permissions.hosts ?? []};
}

export function Permissions({value:p}: {value:PermissionSet}) {
  return <div className="pp-rights">
    <strong>It can</strong>
    {p.can.map(m => <div key={m.capability} dir="auto">{m.text}</div>)}
    {p.hosts && <div>Websites · {p.hosts.length ? p.hosts.map(h => <bdi key={h}>{h} </bdi>) : "Any website"}</div>}
    {p.canSendOut && <Banner title="It can send what it reads over the internet." />}
    {!!p.cannot.length && <strong>It cannot</strong>}
    {p.cannot.map(s => <div key={s} dir="auto">{s}</div>)}
  </div>;
}

export function initial(fields:Field[], saved:FieldValues) {
  return Object.fromEntries(fields.filter(f => f.type !== "info").map(f => [f.key,
    Object.hasOwn(saved,f.key) ? saved[f.key]! : f.default ?? (f.type === "toggle" ? false : f.type === "colour" ? "#000000" : "")]));
}

function visible(f:Field, values:FieldValues) {
  return Object.entries(f.showWhen ?? {}).every(([key,v]) => values[key] === v);
}

export function submitted(fields:Field[], values:FieldValues, remember = false) {
  return Object.fromEntries(fields.filter(f => f.type !== "info" && visible(f,values) && (!remember || f.remember))
    .map(f => [f.key,values[f.key]!]));
}

function Folder({vaultId, value, change}:{vaultId:string; value:string; change:(path:string)=>void}) {
  const [paths,setPaths] = useState<string[]>([]);
  useEffect(() => {
    let alive = true;
    folders.foldersTree({vaultId}).then(tree => {
      if (alive) setPaths(tree.folders.map(f => f.path));
    },reportError);
    return () => { alive = false; };
  },[vaultId]);
  return <select className="input" dir="auto" value={value} onChange={e => change(e.target.value)}>
    <option value="">Vault root</option>
    {value && !paths.includes(value) && <option value={value}>{value}</option>}
    {paths.map(path => <option key={path} dir="auto">{path}</option>)}
  </select>;
}

export function Fields({fields, values, set, vaultId}: {
  fields:Field[]; values:FieldValues; set:(next:FieldValues)=>void; vaultId:string;
}) {
  return <div className="pp-fields">{fields.filter(f => visible(f,values)).map(f => {
    const change = (v:string | boolean | number) => set({...values,[f.key]:v});
    const value = String(values[f.key] ?? "");
    const hint = [f.help, f.scope === "app" ? "All vaults" : f.scope === "vault" ? "This vault" : ""].filter(Boolean).join(" · ");
    if (f.type === "info") return <p key={f.key} dir="auto">{f.label} {hint}</p>;
    if (f.type === "toggle") return <Switch key={f.key} label={f.label} on={values[f.key] === true} onChange={change} hint={hint}>{f.label}</Switch>;
    return <Labeled key={f.key} label={f.label} hint={hint}>
      {f.type === "folder" ? <Folder vaultId={vaultId} value={value} change={change} /> :
       f.type === "choice" ? <select className="input" required dir="auto" value={value} onChange={e => change(e.target.value)}>
         {!value && <option value="">Choose…</option>}
         {f.choices?.map(c => <option dir="auto" key={c.value} value={c.value}>{c.label}</option>)}
       </select> :
       f.type === "longText" ? <textarea className="input" dir="auto" rows={4} maxLength={f.maxLength} value={value} onChange={e => change(e.target.value)} /> :
       f.type === "number" ? <input className="input" required type="number" min={f.min} max={f.max} step={f.step ?? "any"}
         value={value} onChange={e => change(e.target.value === "" ? "" : e.target.valueAsNumber)} /> :
       <input className="input" dir="auto" type={f.type === "colour" ? "color" : "text"} autoComplete="off"
         maxLength={f.maxLength} value={value} onChange={e => change(e.target.value)} />}
    </Labeled>;
  })}</div>;
}

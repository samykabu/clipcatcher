import { useEffect, useState } from "react";
import { app, catalog, errorText, plugins, vaults, type CatalogDetail, type CatalogEntry, type PluginDetail, type PluginSummary, type RunInput } from "../../api/index";
import { Banner, Button, Chip, ErrorState, Icon, LoadingRows, Switch, confirm, toast } from "../../ui/index";
import { Markdown } from "../Markdown";
import { Fields, initial, permission, Permissions, submitted } from "./Fields";
import { PluginPreviewFrame, pin, pluginIcon, reportError } from "./places";
import { formatSize } from "../../format";

/** Turns a plugin on or off. The hub turns one on only after the open vault has allowed it, so that is asked first. */
export function Enabled({p}:{p:PluginSummary}) {
  const [busy,setBusy]=useState(false);
  async function change(enabled:boolean) {
    setBusy(true);
    try {
      if(enabled && !p.allowedHere) {
        const session=await vaults.sessionGet();
        const vaultId=session.state==="open"?session.vault?.id:undefined;
        if(vaultId) {
          const d=await plugins.pluginGet({vaultId,pluginId:p.id});
          if(!d.allowedHere) {
            if(!await confirm({title:"Allow "+p.name+" in this vault?",icon:"puzzle",action:"Allow and turn on",
              body:<><p>A plugin is turned on after the vault allows what it may touch. This applies only to <bdi>{session.vault!.name}</bdi>; take it back any time on the plugin’s page.</p><Permissions value={d.permissions}/></>})) return;
            await plugins.pluginAllow(permission(d,vaultId,"always"));
          }
        }
      }
      await plugins.pluginSetEnabled({pluginId:p.id,enabled});
      toast(enabled?"Plugin turned on.":"Plugin turned off.");
    } catch(e) { reportError(e); } finally { setBusy(false); }
  }
  return <Switch label={"Turn "+p.name+(p.enabled?" off":" on")} on={p.enabled} disabled={busy || p.state==="revoked"} onChange={enabled=>void change(enabled)}/>;
}

export function Review({p}:{p:PluginSummary|CatalogEntry}) {
  return p.review?.level==="checked" ? <Chip icon="check" on>Version {p.review.version} checked by us</Chip> :
    <Chip>{p.review ? "Automated checks only" : "Not checked"}</Chip>;
}

const places = {editorToolbar:"Editor toolbar",slashMenu:"Slash menu",clipToolbar:"Clip toolbar",folderMenu:"Folder menu",
  commandPalette:"Command palette",sidebarPanel:"Side panel",export:"Export",codeBlocks:"Code blocks"};

function Forms({p,vaultId}:{p:PluginDetail;vaultId:string}) {
  const [settings,setSettings]=useState(()=>initial(p.settings,p.settingValues ?? {}));
  const [values,setValues]=useState(()=>initial(p.options,p.rememberedOptions));
  const [sample,setSample]=useState("");
  const [preview,setPreview]=useState(p.previews[0]?.id);
  const saveOptions=(forget=false)=>plugins.pluginOptionsRemember({vaultId,pluginId:p.id,
    values:forget ? null : submitted(p.options,values,true)}).then(()=>{
      if(forget)setValues(initial(p.options,{}));
      toast(forget?"Options forgotten.":"Options remembered.");
    },reportError);
  const input:RunInput={kind:"selection",text:sample,direction:/^[\u0600-\u06FF]/.test(sample)?"rtl":"ltr",block:"paragraph"};
  return <>
    <section><h3>Options</h3>
      {!p.options.length ? <p>This plugin asks nothing when it runs.</p> :
        <form onSubmit={e=>{e.preventDefault();void saveOptions();}}>
          <Fields vaultId={vaultId} fields={p.options} values={values} set={setValues}/>
          {p.options.some(f=>f.remember) && <div className="pp-line">
            <Button submit>Use these next time</Button><Button kind="quiet" onClick={()=>void saveOptions(true)}>Forget saved options</Button>
          </div>}
        </form>}
    </section>
    <section><h3>Settings</h3>
      {!!p.settingsReset.length && <Banner title="Settings reset">{p.settingsReset.join(", ")}</Banner>}
      {!p.settings.length ? <p>This plugin keeps no settings.</p> : !p.settingValues ? <p>Unlock this vault to edit settings.</p> :
        <form onSubmit={e=>{e.preventDefault();plugins.pluginSettingsSet({vaultId,pluginId:p.id,values:submitted(p.settings,settings)})
          .then(saved=>{setSettings(initial(p.settings,saved));toast("Settings saved.");},reportError);}}>
          <Fields vaultId={vaultId} fields={p.settings} values={settings} set={setSettings}/>
          <Button submit kind="primary">Save settings</Button>
        </form>}
    </section>
    <section><h3>Preview</h3>
      {!preview ? <p>This plugin has no preview.</p> : !p.enabled || !p.allowedHere ? <p>Turn on and allow this plugin first.</p> :
       p.commands.some(c=>c.output==="pdf") ? <p>Choose Save as PDF on a clip or folder to preview its pages.</p> : <>
        {p.previews.length>1 && <select aria-label="Preview" className="input" value={preview} onChange={e=>setPreview(e.target.value)}>
          {p.previews.map(x=><option key={x.id}>{x.id}</option>)}</select>}
        <textarea dir="auto" aria-label="Preview text" placeholder="Type some sample text" value={sample} onChange={e=>setSample(e.target.value)}/>
        <PluginPreviewFrame key={JSON.stringify(p.settingValues)} name={p.name} vaultId={vaultId} pluginId={p.id} previewId={preview} input={input} options={submitted(p.options,values)}/>
      </>}
    </section>
    <section><h3>Where it appears</h3>
      {Object.values(p.places).flat().map(c=><div className="pp-line" key={c.place+c.command+c.key}>
        <span className="grow">{places[c.place]} · <bdi>{c.title}</bdi></span>
        {(c.place==="clipToolbar" || c.place==="editorToolbar") && <Button icon="pin" size="sm" onClick={()=>void pin(c)}>{c.pinned?"Unpin":"Pin"}</Button>}
      </div>)}
    </section>
  </>;
}

function Update({p,vaultId}:{p:PluginDetail;vaultId:string}) {
  const u=p.pendingUpdate;
  const [later,setLater]=useState(false);
  if(!u)return null;
  const more=u.more.length>0 || !!u.newHosts?.length;
  if(later)return <Button onClick={()=>setLater(false)}>Review version {u.version}</Button>;
  return <div className="pp-update">
    <strong>{more?"Update needs your permission":"Update available"}</strong>
    <p>Version {p.version} stays installed until you choose version {u.version}.</p>
    <details><summary>What changed</summary>{u.changes.map(s=><div key={s} dir="auto">{s}</div>)}</details>
    {u.more.map(m=><div key={m.capability} dir="auto"><b>{m.text}</b></div>)}
    {u.newHosts?.filter(h=>!u.more.some(m=>m.text.includes(h))).map(h=><div key={h}>New website · <bdi>{h}</bdi></div>)}
    {u.canSendOut && <p>It could send what it reads over the internet.</p>}
    {more && <p>New access applies to <bdi>{p.allowances.find(a=>a.vaultId===vaultId)?.vaultName}</bdi> only.</p>}
    <div className="pp-line"><Button size="sm" kind="primary" onClick={()=>plugins.pluginUpdate({vaultId,pluginId:p.id,
      allowMore:more?permission(p,vaultId,"always",true):undefined}).then(()=>toast("Plugin updated."),reportError)}>
      {more?"Allow and update":"Update"}</Button>
      <Button size="sm" onClick={()=>setLater(true)}>Keep version {p.version}</Button></div>
  </div>;
}

export function Detail({vaultId,id,installed,revision,back,install,busy,offline,titled}:{
  /** The window around this page already shows the plugin's name as its title. */ titled?:boolean;
  vaultId:string;id:string;installed:boolean;revision:number;back:()=>void;install:(p:CatalogEntry)=>void;busy:boolean;offline:boolean;
}) {
  const [p,set]=useState<PluginDetail | CatalogDetail>();
  const [error,setError]=useState("");
  const [retry,again]=useState(0);
  useEffect(()=>{
    let live=true;
    setError("");
    const task=installed ? plugins.pluginGet({pluginId:id,vaultId}) : catalog.catalogEntry({pluginId:id});
    task.then(x=>{if(live)set(x);},e=>{if(live)setError(errorText(e));});
    return ()=>{live=false;};
  },[vaultId,id,installed,revision,retry]);
  if(error)return <ErrorState message={error} onRetry={()=>again(retry+1)}/>;
  if(!p)return <LoadingRows/>;
  const openUrl=(url:string)=>{if(/^https?:\/\//i.test(url))void app.appOpenAddress({url}).catch(reportError);};
  const url="homepage" in p?p.homepage:p.sourceUrl;
  const target={vaultId,pluginId:id};
  async function remove(){
    if(!await confirm({title:"Remove "+p!.name+"?",body:"This removes the plugin and its settings from the app.",action:"Remove",danger:true}))return;
    try {
      const {undo}=await plugins.pluginDelete({pluginId:id});
      back();
      toast("Plugin removed.", {undo:undo?()=>{void plugins.pluginDeleteUndo({token:undo.token}).catch(reportError);}:undefined});
    }catch(e){reportError(e);}
  }
  return <div className="pp-detail">
    <div className="pp-line"><span className="pp-icon"><Icon name={"icon" in p?pluginIcon(p.icon):"puzzle"} size={23}/></span>
      <div className="grow">{!titled && <h2 dir="auto">{p.name}</h2>}<div className="pp-line"><bdi>{p.publisher}</bdi> · {p.category} <Review p={p}/></div></div>
      {"enabled" in p ? <>{p.enabled?"On":"Off"}<Enabled p={p}/></> :
        <Button kind="primary" disabled={offline || busy || p.installing} onClick={()=>install(p)}>{busy || p.installing?"Installing…":"Install"}</Button>}
    </div>
    {"enabled" in p && <>
      {p.state==="revoked" && <Banner title="This plugin was withdrawn and cannot run."/>}
      {p.problem && <Banner title="This plugin could not start.">{p.problem.replaceAll("_"," ")}</Banner>}
      <Update p={p} vaultId={vaultId}/>
    </>}
    <section><h3>Overview</h3><Markdown source={p.writeUp} actions={{openUrl,openNote:()=>false,openAttachment:()=>toast("Attachments aren’t available here.")}}/>
      {url && /^https?:\/\//i.test(url) && <Button size="sm" onClick={()=>openUrl(url)}>Publisher’s website</Button>}</section>
    <section><h3>What it may touch</h3><Permissions value={p.permissions}/>
      {"enabled" in p && <>
        <h4>Allowed one vault at a time</h4>
        {p.allowances.map(a=><div className="pp-line" key={a.vaultId}>
          <bdi className="grow">{a.vaultName}</bdi>
          {a.locked?"Locked":a.vaultId!==vaultId?(a.allowedAt===null?"Not allowed":"Allowed")+" · Switch vault to change":
            p.allowedHere?<Button size="sm" onClick={()=>plugins.pluginTakeBack(target).catch(reportError)}>Take back</Button>:
            p.state!=="revoked" && <><Button size="sm" onClick={()=>plugins.pluginAllow(permission(p,vaultId,"once")).catch(reportError)}>Allow this time</Button>
              <Button kind="primary" size="sm" onClick={()=>plugins.pluginAllow(permission(p,vaultId,"always")).catch(reportError)}>Always allow in this vault</Button></>}
        </div>)}
        <p>“This time” lasts until you close the vault.</p>
      </>}
    </section>
    {"enabled" in p && <Forms key={p.version} p={p} vaultId={vaultId}/>}
    <section><h3>Versions</h3><p>Version {p.version} · {formatSize(p.sizeBytes)} · {p.licence}</p>
      {"changes" in p && p.changes.map(s=><div key={s} dir="auto">{s}</div>)}
      {"enabled" in p && <div className="pp-line">
        {p.source==="catalog" && <Button icon="refresh" onClick={()=>plugins.pluginUpdateCheck({pluginId:id}).then(rows=>toast(rows.length?"Update available.":"Up to date."),reportError)}>Check for updates</Button>}
        {!p.bundled && <Button kind="danger" onClick={remove}>Remove plugin</Button>}
      </div>}
    </section>
  </div>;
}

import { useEffect, useRef, useState } from "react";
import { app, catalog, errorText, listen, plugins, vaults, type CatalogEntry, type CatalogPage, type CatalogStatus, type PluginSummary } from "../../api/index";
import { Banner, Button, Chip, EmptyState, ErrorState, Field, Icon, IconButton, InfiniteList, LoadingRows, confirm, openMenu, plural, toast, usePaging } from "../../ui/index";
import { Detail, Enabled, Review } from "./Detail";
import { Permissions } from "./Fields";
import { pluginIcon, reportError } from "./places";
import "./pages.css";
import { formatSize } from "../../format";

const filters:Record<string,(p:PluginSummary)=>boolean>={
  All:()=>true,On:p=>p.enabled,Off:p=>!p.enabled,"Needs attention":p=>["problem","revoked","needs_permission","update_needs_permission"].includes(p.state),
  "Update available":p=>!!p.update
};

function Row({p,index,open,action}:{p:PluginSummary|CatalogEntry;index:number;open:()=>void;action:React.ReactNode}) {
  return <div className="pp-row" data-idx={index} data-plugin={p.id}>
    <button type="button" className="pp-open" aria-label={p.name+", details"} onClick={open}>
      <span className="pp-icon"><Icon name={"icon" in p?pluginIcon(p.icon):"puzzle"} size={20}/></span>
      <span className="grow">
        <span className="pp-line"><strong><bdi>{p.name}</bdi></strong><bdi>{p.publisher}</bdi>
          {"enabled" in p && <span>{p.category}, version {p.version}</span>}</span>
        <span dir="auto">{p.summary}</span>
        {"enabled" in p ? <>
          {p.state==="problem" && <span className="pp-alert">It couldn’t start the last time you turned it on.</span>}
          {p.state==="revoked" && <span className="pp-alert">Withdrawn by the publisher</span>}
          {p.state==="needs_permission" && <span className="pp-alert">It will ask before running in this vault.</span>}
          {p.update && <span className="pp-alert">{p.update.wantsMore?"Update needs your permission.":"Update available."} Version {p.version} stays installed.</span>}
        </> : <span className="pp-line">{p.category} · Version {p.version} · {formatSize(p.sizeBytes)} · Updated {new Date(p.updatedAt*1000).toLocaleDateString("en-GB")}
          <Review p={p}/></span>}
      </span>
    </button>{action}{"enabled" in p && <Icon name="chevR" size={14}/> }
  </div>;
}

function Installed({list,open,store,add,vaultId}:{list:PluginSummary[];open:(id:string)=>void;store:()=>void;add:()=>void;vaultId:string}) {
  const [text,search]=useState("");
  const [category,choose]=useState("");
  const [filter,show]=useState("All");
  const categories=[...new Set(list.map(p=>p.category))];
  const rows=list.filter(p=>filters[filter]!(p) && (!category || category===p.category) &&
    [p.name,p.publisher,p.summary,p.category].join(" ").toLowerCase().includes(text.trim().toLowerCase()));
  const key=JSON.stringify([vaultId,category,filter,text]);
  const {shown,more}=usePaging(rows.length,30,key);
  return <>
    <p>Plugins add commands, panels and exports in a few named places. Each one says what it may touch, and is allowed one vault at a time.</p>
    <div className="pp-line">
      <Field icon="search" label="Search installed plugins" placeholder="Search installed plugins" value={text} onChange={e=>search(e.target.value)}/>
      <Button icon="filter" aria-haspopup="menu" onClick={e=>openMenu(e.currentTarget,["",...categories].map(c=>({label:c||"All categories",checked:c===category,run:()=>choose(c)})))}>{category||"Category"}</Button>
      <Button icon="plus" kind="primary" onClick={store}>Add from the catalog</Button>
      <Button icon="folder" onClick={add}>Add from a folder</Button>
    </div>
    <div className="pp-line">{Object.entries(filters).map(([name,test])=><Chip key={name} on={filter===name} onClick={()=>show(name)}>{name} {list.filter(test).length}</Chip>)}</div>
    {!rows.length ? <EmptyState icon="puzzle" title={list.length?"No plugin matches":"No plugins installed"} actions={
      <Button onClick={()=>{search("");choose("");show("All");}}>Clear search and filters</Button>}/> :
      <InfiniteList keepKey={key} noun="plugins" shown={shown} total={rows.length} onMore={more}>
        {rows.slice(0,shown).map((p,i)=><Row key={p.id} index={i} p={p} open={()=>open(p.id)} action={<Enabled p={p}/>}/>)}
      </InfiniteList>}
  </>;
}

function Catalog({status,refresh,open,add,install,list,pending}:{
  status:CatalogStatus;refresh:()=>void;open:(id:string,name:string)=>void;add:()=>void;install:(p:CatalogEntry)=>void;list:PluginSummary[];pending:string;
}) {
  const [text,search]=useState("");
  const [category,choose]=useState("");
  const [page,set]=useState<CatalogPage>();
  const [error,problem]=useState("");
  const [retry,again]=useState(0);
  const [busy,setBusy]=useState(false);
  const version=useRef(0);
  const offline=status.state!=="fresh";
  const key=JSON.stringify(["catalog",text,category]);
  async function load(n:number,prior?:CatalogPage) {
    setBusy(true);problem("");
    try{
      const p=await catalog.catalogPage({text,category:category||undefined,cursor:prior?.nextCursor,limit:20});
      if(version.current===n)set({...p,items:[...prior?.items ?? [],...p.items]});
    }catch(e){if(version.current===n)problem(errorText(e));}
    finally{if(version.current===n)setBusy(false);}
  }
  useEffect(()=>{
    const n=++version.current;
    set(undefined);problem("");
    if(status.state==="not_configured" || status.state==="never_loaded")return;
    const t=setTimeout(()=>void load(n),150);
    return ()=>{clearTimeout(t);version.current++;};
  },[key,status,retry]);
  if(status.state==="not_configured")return <EmptyState icon="puzzle" title="The catalog is not available yet" actions={<Button onClick={add}>Add from a folder</Button>}/>;
  return <>
    <p>Plugins other people have made. Installing one copies it to this computer. It starts turned off and asks before it first runs in a vault.</p>
    {offline && <Banner title={status.state==="expired"?"The catalog is out of date.":"The catalog cannot be reached."}>
      Refresh when online to install plugins.</Banner>}
    <div className="pp-line"><Field icon="search" label="Search the catalog" placeholder="Search the catalog by name, maker or what it does" value={text} onChange={e=>search(e.target.value)}/>
      <IconButton icon="refresh" label="Load the catalog again" onClick={refresh}/></div>
    <div className="pp-line"><Chip on={!category} onClick={()=>choose("")}>All</Chip>
      {status.categories.map(c=><Chip key={c.id} on={category===c.id} onClick={()=>choose(c.id)}>{c.name}</Chip>)}
      <span className="sp"/>{page && <span role="status">{plural(page.total,"plugins")}</span>}</div>
    {status.state==="never_loaded" ? <Button onClick={refresh}>Try again</Button> : !page ? error ?
      <ErrorState message={error} onRetry={()=>again(retry+1)}/> : <LoadingRows label="Loading the catalog"/> :
      !page.total ? <EmptyState title="Nothing in the catalog matches" actions={<Button onClick={()=>{search("");choose("");}}>Clear the search</Button>}/> :
      <InfiniteList keepKey={key} noun="plugins" total={page.total} shown={page.items.length} busy={busy} problem={error} onMore={()=>load(version.current,page)}>
        {page.items.map((p,i)=><Row key={p.id} p={p} index={i} open={()=>open(p.id,p.name)} action={
          list.some(x=>x.id===p.id)?<Chip icon="check" on>Installed</Chip>:
          <Button kind="primary" size="sm" disabled={offline || !!pending} onClick={()=>install(p)}>{pending===p.id?"Installing…":"Install"}</Button>}/>)}
      </InfiniteList>}
  </>;
}

export function PluginsPanel({vaultId,onTitle,initialId,catalog:startInCatalog}:{vaultId?:string;initialId?:string;onTitle?:(s:string)=>void;/** Start on the catalog page. */catalog?:boolean}) {
  const [open,setOpen]=useState<string>();
  const [disabled,setDisabled]=useState(false);
  const [error,setError]=useState("");
  useEffect(()=>{
    let live=true,changed=false;
    const sub=listen("session-changed",s=>{changed=true;if(live)setOpen(s.state==="open"?s.vault?.id:"");});
    Promise.all([vaults.sessionGet(),app.appInfo()]).then(([s,info])=>{
      if(live&&!changed){
        setDisabled(s.vault?.encryption!=="none" && !info.features.pluginsInEncryptedVaults);
        setOpen(s.state==="open"?s.vault?.id:"");
      }
    },e=>setError(errorText(e)));
    return ()=>{live=false;void sub.then(off=>off());};
  },[]);
  if(error)return <ErrorState message={error}/>;
  if(open===undefined)return <LoadingRows/>;
  if(!open || (vaultId && vaultId!==open))return <EmptyState title="Unlock the vault to manage plugins"/>;
  if(disabled)return <EmptyState title="Plugins aren’t available in encrypted vaults in this build."/>;
  return <Panel key={open} initialId={initialId} vaultId={open} onTitle={onTitle} startInCatalog={startInCatalog}/>;
}

function Panel({vaultId,onTitle,initialId,startInCatalog}:{vaultId:string;initialId?:string;onTitle?:(s:string)=>void;startInCatalog?:boolean}) {
  const [list,setList]=useState<PluginSummary[]>();
  const [revision,reload]=useState(0);
  const [store,browse]=useState(false);
  const [status,setStatus]=useState<CatalogStatus>();
  const [id,open]=useState(initialId ?? "");
  const [error,setError]=useState("");
  const [pending,setPending]=useState("");
  const jobId=useRef("");
  const container=useRef<HTMLDivElement>(null);
  function back(){
    selected.current="";
    open("");
    requestAnimationFrame(()=>{
      const rows=container.current?.querySelectorAll<HTMLElement>(".pp-list:not([hidden]) [data-plugin]");
      const row=Array.from(rows ?? []).find(el=>el.dataset.plugin===id);
      (row?.querySelector<HTMLElement>(".pp-open") ?? container.current?.querySelector<HTMLElement>(".pp-list:not([hidden]) input"))?.focus({preventScroll:true});
    });
  }
  const installed=list?.find(p=>p.id===id);
  const selected=useRef("");
  const title=installed?.name || selected.current || (store?"Plugin catalog":"Plugins");
  useEffect(()=>{onTitle?.(title);},[onTitle,title]);
  useEffect(()=>{
    const changes=listen("plugins-changed",()=>reload(n=>n+1));
    const catalogs=listen("catalog-changed",e=>setStatus(e.status));
    const jobs=listen("job-changed",({job})=>{
      if(job.id!==jobId.current)return;
      if(["done","failed","cancelled"].includes(job.phase)){
        setPending("");jobId.current="";
        if(job.phase==="done"){toast("Plugin installed. Turn it on when ready.");reload(n=>n+1);}
        else toast(job.error?.message ?? "Installation stopped.",{bad:true});
      }
    });
    return ()=>{for(const sub of [changes,catalogs,jobs])void sub.then(off=>off());};
  },[]);
  useEffect(()=>{
    let live=true;
    setError("");
    plugins.pluginsList({vaultId}).then(rows=>{if(live)setList(rows);},e=>{if(live)setError(errorText(e));});
    return ()=>{live=false;};
  },[vaultId,revision]);
  async function loadStore(refresh=false){
    browse(true);setError("");
    try {
      const s=refresh?await catalog.catalogRefresh():await catalog.catalogStatus();
      setStatus(s);
      if(s.state==="never_loaded" && !refresh)await catalog.catalogRefresh().then(setStatus,reportError);
    }catch(e){if(status || refresh)reportError(e);else setError(errorText(e));}
  }
  useEffect(()=>{if(startInCatalog)void loadStore();},[]);
  async function install(p:CatalogEntry){
    if(pending)return;
    setPending(p.id);
    try {
      const detail=await catalog.catalogEntry({pluginId:p.id});
      if(!await confirm({title:"Install "+detail.name+"?",body:<><Permissions value={detail.permissions}/>
        It starts turned off. You decide which vaults it can use.</>,action:"Install"}))return;
      const job=await catalog.catalogInstall({pluginId:p.id,version:detail.version});
      if(job.phase==="failed")throw job.error;
      if(job.phase==="done" || job.phase==="cancelled")reload(n=>n+1);
      else jobId.current=job.id;
    }catch(e){reportError(e);}
    finally{if(!jobId.current)setPending("");}
  }
  async function add(){
    try{
      const {path}=await app.appPickFolder({title:"Choose a plugin folder"});
      if(!path || !await confirm({title:"Add from a folder?",body:"Nobody has checked this plugin. It starts turned off.",action:"Add plugin"}))return;
      const p=await plugins.pluginAddFolder({folder:path});
      browse(false);open(p.id);reload(n=>n+1);
    }catch(e){reportError(e);}
  }
  return <div ref={container} className="pp-pages" onKeyDown={e=>{
    if(!["ArrowUp","ArrowDown"].includes(e.key))return;
    const row=(e.target as HTMLElement).closest(".pp-row");
    if(!row)return;
    e.preventDefault();
    (e.key==="ArrowDown"?row.nextElementSibling:row.previousElementSibling)?.querySelector<HTMLElement>(".pp-open")?.focus();
  }}>
    {!onTitle && (store || id) && <h2 dir="auto">{title}</h2>}
    {(store || id) && <Button key={id} autoFocus size="sm" kind="quiet" icon="back" onClick={()=>{selected.current="";if(id)back();else{setError("");browse(false);}}}>
      {store && id?"Plugin catalog":"Installed plugins"}</Button>}
    {error?<ErrorState message={error} onRetry={()=>store?void loadStore():reload(revision+1)}/> : !list?<LoadingRows/>:<>
      <div className="pp-list" hidden={!!id || store}><Installed list={list} open={open} store={()=>void loadStore()} add={add} vaultId={vaultId}/></div>
      {store && <div className="pp-list" hidden={!!id}>{status?<Catalog status={status} refresh={()=>void loadStore(true)} add={add}
        open={(key,name)=>{selected.current=name;open(key);}} install={install} pending={pending} list={list}/> : <LoadingRows/>}</div>}
      {id && <div className="pp-scroll"><Detail key={id} id={id} vaultId={vaultId} installed={!!installed || !store} revision={revision} back={back}
        install={install} busy={!!pending} offline={status?.state!=="fresh"} titled={!!onTitle}/></div>}
    </>}
  </div>;
}
export default PluginsPanel;
